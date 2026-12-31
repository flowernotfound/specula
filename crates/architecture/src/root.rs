use std::path::{Component, Path, PathBuf};

const ENVIRONMENT_WORDS: [&str; 15] = [
    "dev",
    "develop",
    "development",
    "stg",
    "stage",
    "staging",
    "prod",
    "prd",
    "production",
    "test",
    "qa",
    "uat",
    "sandbox",
    "preview",
    "pullrequest",
];
const ENVIRONMENT_PARENTS: [&str; 3] = ["envs", "env", "environments"];

pub(crate) fn environment(root: &Path) -> Option<String> {
    let mut under_parent = false;
    for part in root.components() {
        let part = part.as_os_str().to_string_lossy();
        let lower = part.to_lowercase();
        if let Some(word) = environment_word(&lower) {
            return Some(word.to_string());
        }
        if under_parent {
            return Some(part.into_owned());
        }
        under_parent = ENVIRONMENT_PARENTS.contains(&lower.as_str());
    }
    None
}

/// The environment in the directory names of `path`, or else in the words of its file name.
pub(crate) fn environment_of_file(path: &Path) -> Option<String> {
    path.parent().and_then(environment).or_else(|| {
        let name = path.file_name()?.to_string_lossy().to_lowercase();
        environment_word(&name).map(str::to_string)
    })
}

/// One spelling for the words that name the same environment.
pub(crate) fn canonical(environment: &str) -> &str {
    match environment {
        "stage" | "staging" => "stg",
        "prd" | "production" => "prod",
        "develop" | "development" => "dev",
        other => other,
    }
}

fn environment_word(name: &str) -> Option<&str> {
    name.split(['-', '_', '.'])
        .find(|word| ENVIRONMENT_WORDS.contains(word))
}

pub(crate) fn is_local_source(source: &str) -> bool {
    source == "." || source == ".." || source.starts_with("./") || source.starts_with("../")
}

/// The directory a local module `source` points to, or `None` when it leaves the repository.
pub(crate) fn join(directory: &Path, source: &str) -> Option<PathBuf> {
    let mut joined = directory.to_path_buf();
    for part in Path::new(source).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if !joined.pop() {
                    return None;
                }
            }
            Component::Normal(name) => joined.push(name),
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(joined)
}
