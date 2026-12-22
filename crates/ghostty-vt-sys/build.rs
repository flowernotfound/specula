use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const LOCK_FILE: &str = "libghostty-vt.lock";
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

    let prefix = out_dir.join("libghostty-vt");
    let zig_cache_dir = env::var_os(ZIG_CACHE_ENV)
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| out_dir.join("zig-cache"));
    run_zig_build(&source_dir, &deps_dir, &prefix, &zig_cache_dir);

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
        version: value_of("version"),
        source_sha256: value_of("source_sha256"),
        deps_sha256: value_of("deps_sha256"),
    }
}

fn run_zig_build(source_dir: &Path, deps_dir: &Path, prefix: &Path, cache_dir: &Path) {
    // By default, zig keeps adding to the cache in the source's .zig-cache and never cleans it up
    // itself. The cache is content-addressed, so builds that share a directory (the dev and test
    // profiles, or CI runs that restore it) reuse each other's work. Without
    // SPECULA_ZIG_CACHE_DIR it sits under OUT_DIR, where cargo clean removes it.
    let status = Command::new("zig")
        .current_dir(source_dir)
        .arg("build")
        .arg("--system")
        .arg(deps_dir)
        .arg("--cache-dir")
        .arg(cache_dir)
        .arg("-Doptimize=ReleaseFast")
        .arg("--prefix")
        .arg(prefix)
        .status();
    match status {
        Ok(status) if status.success() => {}
        Ok(status) => fail(&format!(
            "the zig build of libghostty-vt failed ({status}); check the zig output above and run `mise run vendor` again"
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => fail(
            "`zig` is not on PATH; run inside the mise environment (`mise exec -- cargo build` or `mise run ...`)",
        ),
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
