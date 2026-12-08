//! A `HoldReceipt` says that a hold was written to the store, so it is made in
//! one place only: the branch of `take_hold_for_removal` that stores the hold,
//! after the write has returned. The type keeps its constructor out of every
//! other crate (`pub(crate)`) and out of every other type (a private field);
//! what the compiler cannot say is that no other code of this crate calls it, so
//! this counts the calls in the source.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::path::{Path, PathBuf};

/// What a call of the constructor looks like in code.
const CALL: &str = "HoldReceipt::stored(";

/// The one file that may call it.
const THE_PLACE: &str = "app/hold.rs";

/// Every `.rs` file below `dir`.
fn sources_below(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            sources_below(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

/// The lines of `text` that are code or a test and not a comment.
fn code_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
}

#[test]
fn the_receipt_of_a_stored_hold_is_made_in_one_place_and_only_there() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources_below(&src, &mut files);
    assert!(!files.is_empty(), "no source was found under {src:?}");

    let mut calls: Vec<(String, usize)> = Vec::new();
    for file in &files {
        let text = fs::read_to_string(file).unwrap();
        let count = code_lines(&text)
            .map(|line| line.matches(CALL).count())
            .sum::<usize>();
        if count > 0 {
            let shown = file
                .strip_prefix(&src)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            calls.push((shown, count));
        }
    }

    assert_eq!(
        calls,
        [(THE_PLACE.to_owned(), 1)],
        "`{CALL}` is called once, where the store has written the hold"
    );
}
