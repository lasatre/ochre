//! Scratch homes and runtimes for unit tests: unique, and gone when the test's thread ends.

use std::path::PathBuf;

pub(crate) use ochre_testdir::keep;

/// A new empty directory that lives as long as the calling test thread.
pub(crate) fn new(label: &str) -> PathBuf {
    ochre_testdir::labelled(&format!("ochre-{label}-test-"))
        .expect("scratch home")
        .path()
        .to_owned()
}
