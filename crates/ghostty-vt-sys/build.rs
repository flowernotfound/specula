use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const LOCK_FILE: &str = "libghostty-vt.lock";
const OPTIMIZE_FLAG: &str = "-Doptimize=ReleaseFast";
const ZIG_CACHE_ENV: &str = "SPECULA_ZIG_CACHE_DIR";

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let lock_path = manifest_dir.join(LOCK_FILE);
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .unwrap_or_else(|| fail("cannot find the directory two levels above crates/ghostty-vt-sys; check the repository layout"));

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed={ZIG_CACHE_ENV}");
    println!("cargo:rerun-if-changed={}", lock_path.display());

    let lock = read_lock(&lock_path);
    let version = &lock.version;
    let vendor_dir = repo_root.join("vendor");
    let source_dir = vendor_dir.join(format!("libghostty-vt-{version}"));
    let deps_dir = vendor_dir.join(format!("libghostty-vt-{version}-deps"));
    let marker = vendor_dir.join(format!("libghostty-vt-{version}.ok"));
    println!("cargo:rerun-if-changed={}", marker.display());
    let expected_marker = format!("{}\n{}\n", lock.source_sha256, lock.deps_sha256);
    let marker_matches =
        fs::read_to_string(&marker).is_ok_and(|content| content == expected_marker);
    if !marker_matches || !source_dir.is_dir() || !deps_dir.is_dir() {
        fail(&format!(
            "libghostty-vt {version} is not extracted at {} with the same sha256 as the lock; run `mise run vendor`",
            vendor_dir.display()
        ));
    }

    let cache_dir = env::var_os(ZIG_CACHE_ENV)
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| out_dir.join("zig-cache"));
    // Zig runs inside the source directory, so a relative path would point somewhere else there.
    let cache_dir = std::path::absolute(&cache_dir)
        .unwrap_or_else(|error| fail(&format!("cannot resolve {} ({error})", cache_dir.display())));
    let cached_prefix = ensure_prefix(&source_dir, &deps_dir, &cache_dir, &lock);
    // Rebuild when the cached prefix is replaced or missing, as it is outside cargo's target directory.
    println!(
        "cargo:rerun-if-changed={}",
        cached_prefix.join("stamp").display()
    );
    // The prefix also holds libghostty-vt.dylib, and the linker prefers it over the static
    // library, so the unit test binary of this crate loads it at run time. Cargo sets
    // DYLD_FALLBACK_LIBRARY_PATH only from link search paths inside the target directory, and the
    // cache directory can be elsewhere, so link through a symlink in OUT_DIR.
    let prefix = out_dir.join("libghostty-vt");
    link_prefix(&cached_prefix, &prefix);

    println!(
        "cargo:rustc-link-search=native={}",
        prefix.join("lib").display()
    );
    println!("cargo:rustc-link-lib=static=ghostty-vt");

    generate_bindings(&prefix.join("include"), &out_dir.join("bindings.rs"));
}

fn fail(message: &str) -> ! {
    eprintln!("error: {message}");
    std::process::exit(1)
}

struct Lock {
    content: String,
    version: String,
    source_sha256: String,
    deps_sha256: String,
}

fn read_lock(lock_path: &Path) -> Lock {
    let content = fs::read_to_string(lock_path).unwrap_or_else(|error| {
        fail(&format!(
            "cannot read {} ({error}); clone the repository again or restore the file",
            lock_path.display()
        ))
    });
    let value_of = |wanted: &str| -> String {
        for line in content.lines() {
            if let Some((key, value)) = line.split_once('=')
                && key.trim() == wanted
            {
                return value.trim().trim_matches('"').to_string();
            }
        }
        fail(&format!(
            "{} has no `{wanted} = \"...\"` line; add the line",
            lock_path.display()
        ))
    };
    Lock {
        content: content.clone(),
        version: value_of("version"),
        source_sha256: value_of("source_sha256"),
        deps_sha256: value_of("deps_sha256"),
    }
}

/// Returns the directory holding the built libghostty-vt, building it only when the stamp there
/// does not match. The prefix lives in the cache directory, not in OUT_DIR, so every cargo profile
/// shares it, and a CI cache can restore it. Zig's own cache is no help across checkouts: its
/// manifests compare inode and mtime of the C and C++ sources, which differ after a restore.
fn ensure_prefix(source_dir: &Path, deps_dir: &Path, cache_dir: &Path, lock: &Lock) -> PathBuf {
    let prefix = cache_dir.join("prefix");
    let stamp = format!(
        "{}\nzig {}\ntarget {}\nflags {OPTIMIZE_FLAG}\n",
        lock.content,
        zig_version(),
        env::var("TARGET").unwrap_or_default(),
    );
    let stamp_path = prefix.join("stamp");

    fs::create_dir_all(cache_dir)
        .unwrap_or_else(|error| fail(&format!("cannot create {} ({error})", cache_dir.display())));
    // Cargo may run this script for several profiles at once, so one process builds while the
    // others wait for the lock and then find the finished prefix.
    let lock_file = fs::File::create(cache_dir.join("prefix.lock")).unwrap_or_else(|error| {
        fail(&format!(
            "cannot create the lock file in {} ({error})",
            cache_dir.display()
        ))
    });
    lock_file
        .lock()
        .unwrap_or_else(|error| fail(&format!("cannot lock the build of libghostty-vt ({error})")));

    let is_current = fs::read_to_string(&stamp_path).is_ok_and(|content| content == stamp)
        && prefix.join("lib").join("libghostty-vt.a").is_file()
        && prefix
            .join("include")
            .join("ghostty")
            .join("vt.h")
            .is_file();
    if !is_current {
        // Build in a sibling directory and rename it, with the stamp written last, so that an
        // interrupted build never leaves a prefix that looks finished.
        let building = cache_dir.join(format!("prefix.building-{}", std::process::id()));
        let _ = fs::remove_dir_all(&building);
        let building_args = zig_build_args(deps_dir, &cache_dir.join("zig"), &building);
        run_zig_build(source_dir, &building_args);
        fs::write(building.join("stamp"), &stamp)
            .unwrap_or_else(|error| fail(&format!("cannot write the stamp ({error})")));
        // Move the old prefix aside first so that the gap without a prefix is one rename long.
        let old = cache_dir.join(format!("prefix.old-{}", std::process::id()));
        let _ = fs::remove_dir_all(&old);
        let _ = fs::rename(&prefix, &old);
        fs::rename(&building, &prefix).unwrap_or_else(|error| {
            fail(&format!(
                "cannot move the built libghostty-vt to {} ({error})",
                prefix.display()
            ))
        });
        let _ = fs::remove_dir_all(&old);
    }
    // The lock is released when lock_file is dropped, after the prefix is complete.
    drop(lock_file);
    prefix
}

fn link_prefix(cached_prefix: &Path, link: &Path) {
    let _ = fs::remove_file(link);
    let _ = fs::remove_dir_all(link);
    std::os::unix::fs::symlink(cached_prefix, link).unwrap_or_else(|error| {
        fail(&format!(
            "cannot link {} to {} ({error})",
            link.display(),
            cached_prefix.display()
        ))
    });
}

fn zig_build_args(deps_dir: &Path, zig_cache_dir: &Path, prefix: &Path) -> Vec<String> {
    vec![
        "build".to_string(),
        "--system".to_string(),
        deps_dir.display().to_string(),
        "--cache-dir".to_string(),
        zig_cache_dir.display().to_string(),
        OPTIMIZE_FLAG.to_string(),
        "--prefix".to_string(),
        prefix.display().to_string(),
    ]
}

fn zig_version() -> String {
    match Command::new("zig").arg("version").output() {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        }
        Ok(output) => fail(&format!("`zig version` failed ({})", output.status)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => fail(
            "`zig` is not on PATH; run inside the mise environment (`mise exec -- cargo build` or `mise run ...`)",
        ),
        Err(error) => fail(&format!("cannot start `zig` ({error})")),
    }
}

fn run_zig_build(source_dir: &Path, args: &[String]) {
    let status = Command::new("zig")
        .current_dir(source_dir)
        .args(args)
        .status();
    match status {
        Ok(status) if status.success() => {}
        Ok(status) => fail(&format!(
            "the zig build of libghostty-vt failed ({status}); check the zig output above and run `mise run vendor` again"
        )),
        Err(error) => fail(&format!("cannot start `zig` ({error})")),
    }
}

fn generate_bindings(include_dir: &Path, out_path: &Path) {
    let header = include_dir.join("ghostty").join("vt.h");
    let bindings = bindgen::Builder::default()
        .header(header.to_string_lossy())
        .clang_arg(format!("-I{}", include_dir.display()))
        .clang_arg("-DGHOSTTY_STATIC")
        .generate_comments(false)
        .allowlist_function("ghostty_.*")
        .allowlist_type("Ghostty.*")
        .allowlist_var("GHOSTTY_.*")
        .parse_callbacks(Box::new(bindgen::CargoCallbacks::new().rerun_on_header_files(false)))
        .generate()
        .unwrap_or_else(|error| {
            fail(&format!(
                "bindgen cannot generate the FFI from {} ({error}); check that libclang is installed (on macOS, `xcode-select --install`; the location can be set with LIBCLANG_PATH)",
                header.display()
            ))
        });
    bindings
        .write_to_file(out_path)
        .unwrap_or_else(|error| fail(&format!("cannot write to {} ({error})", out_path.display())));
}
