//! The screens of the sidebar (file tree, file finder, folder search).

pub mod file_finder;
pub mod file_tree;
pub mod search_panel;
mod texts;

#[cfg(any(test, feature = "test-support"))]
pub use git::test_support as git_test_support;
