//! Reading and analyzing the folder, on threads that have the stack both need.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use architecture::{Diagram, Problem, SourceFile};

// `dugong::layout` recurses over the depth of the graph, and GPUI background threads have small
// stacks.
const STACK_BYTES: usize = 8 * 1024 * 1024;

pub(crate) struct Analyzed {
    pub(crate) diagrams: Vec<Diagram>,
    pub(crate) has_sources: bool,
    pub(crate) unreadable: Vec<PathBuf>,
}

pub(crate) type Loader = Box<dyn FnOnce(&Path) -> Analyzed + Send>;

pub(crate) fn analyze_folder(folder: &Path) -> Analyzed {
    let mut unreadable = BTreeSet::new();
    let mut texts = Vec::new();
    for path in project::list_files(folder) {
        if !architecture::is_source(&path) {
            continue;
        }
        match std::fs::read_to_string(folder.join(&path)) {
            Ok(text) => texts.push((path, text)),
            Err(error) => {
                log::warn!("failed to read {}: {error}", path.display());
                unreadable.insert(path);
            }
        }
    }
    let has_sources = !texts.is_empty() || !unreadable.is_empty();
    let files: Vec<SourceFile> = texts
        .iter()
        .map(|(path, text)| SourceFile { path, text })
        .collect();
    let architecture = architecture::analyze(&files);
    unreadable.extend(
        architecture
            .problems
            .into_iter()
            .filter_map(|problem| match problem {
                Problem::Syntax { location, .. } => Some(location.path),
                _ => None,
            }),
    );
    Analyzed {
        diagrams: architecture.diagrams,
        has_sources,
        unreadable: unreadable.into_iter().collect(),
    }
}

/// Runs `work` on a new thread. The channel closes without a value when `work` panics or the
/// thread cannot be started.
pub(crate) fn on_thread<T: Send + 'static>(
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> async_channel::Receiver<T> {
    let (sender, receiver) = async_channel::bounded(1);
    let spawned = std::thread::Builder::new()
        .name(name.to_string())
        .stack_size(STACK_BYTES)
        .spawn(move || {
            sender.send_blocking(work()).ok();
        });
    if let Err(error) = spawned {
        log::error!("failed to start the thread {name}: {error}");
    }
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    // Summary: Sources that cannot be parsed or are not UTF-8 are listed, and other files are
    // left out.
    #[test]
    fn unreadable_sources_are_listed() {
        // Arrange: A good file, a broken one, one that is not UTF-8, and a file of another kind.
        let folder = tempfile::tempdir().unwrap();
        let write = |name: &str, bytes: &[u8]| {
            std::fs::write(folder.path().join(name), bytes).unwrap();
        };
        write("good.tf", b"resource \"aws_sqs_queue\" \"jobs\" {}\n");
        write("broken.tf", b"resource {{{\n");
        write("latin.tf", b"# caf\xe9\n");
        write("notes.txt", b"\xff");

        // Act: Analyze the folder.
        let analyzed = analyze_folder(folder.path());

        // Assert: The two bad sources are listed.
        assert_eq!(
            analyzed.unreadable,
            [PathBuf::from("broken.tf"), PathBuf::from("latin.tf")]
        );
        assert!(analyzed.has_sources);
    }

    // Summary: A folder without Terraform or task definition files has no sources.
    #[test]
    fn a_folder_of_other_files_has_no_sources() {
        // Arrange: A folder with one text file.
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("notes.txt"), "hello").unwrap();

        // Act: Analyze the folder.
        let analyzed = analyze_folder(folder.path());

        // Assert: There are no sources and nothing unreadable.
        assert!(!analyzed.has_sources);
        assert!(analyzed.unreadable.is_empty());
    }

    // Summary: The channel of a thread closes without a value when the work panics.
    #[test]
    fn a_panic_closes_the_channel() {
        // Act: Run work that panics.
        let receiver = on_thread::<()>("panicking", || panic!("expected by the test"));

        // Assert: Receiving fails.
        assert!(receiver.recv_blocking().is_err());
    }
}
