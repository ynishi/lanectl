//! A `HoldReceipt` says that a hold was written to the store, so it is made in
//! one place only: the branch of `take_hold_for_removal` that stores the hold,
//! after the write has returned. An `AllHoldReceipt` says it of the holds of a
//! sweep, and is made in one place too: the branch of `take_all_hold` that
//! stores them. The types keep their constructors out of every other crate
//! (`pub(crate)`) and out of every other type (a private field); what the
//! compiler cannot say is that no other code of this crate calls them, so this
//! counts the calls in the source.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::fs;
use std::path::{Path, PathBuf};

/// What a call of the constructor of the receipt of one hold looks like in code.
const CALL: &str = "HoldReceipt::stored(";

/// What a call of the constructor of the receipt of the holds of a sweep looks
/// like in code.
const ALL_CALL: &str = "AllHoldReceipt::stored(";

/// The one file that may call them.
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

/// How many times `call` is written in `line`, not counting the ones that are
/// part of a longer name (`HoldReceipt::stored(` is not `AllHoldReceipt::stored(`).
fn calls_in(line: &str, call: &str) -> usize {
    line.match_indices(call)
        .filter(|(at, _)| {
            !line[..*at]
                .chars()
                .next_back()
                .is_some_and(|before| before.is_alphanumeric() || before == '_')
        })
        .count()
}

/// The files that call `call`, with how many times, as they are named under
/// `src`.
fn files_calling(call: &str) -> Vec<(String, usize)> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources_below(&src, &mut files);
    assert!(!files.is_empty(), "no source was found under {src:?}");

    let mut calls: Vec<(String, usize)> = Vec::new();
    for file in &files {
        let text = fs::read_to_string(file).unwrap();
        let count = code_lines(&text)
            .map(|line| calls_in(line, call))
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
    calls
}

#[test]
fn the_receipt_of_a_stored_hold_is_made_in_one_place_and_only_there() {
    assert_eq!(
        files_calling(CALL),
        [(THE_PLACE.to_owned(), 1)],
        "`{CALL}` is called once, where the store has written the hold"
    );
}

#[test]
fn the_receipt_of_the_stored_holds_of_a_sweep_is_made_in_one_place_and_only_there() {
    assert_eq!(
        files_calling(ALL_CALL),
        [(THE_PLACE.to_owned(), 1)],
        "`{ALL_CALL}` is called once, where the store has written the holds"
    );
}
