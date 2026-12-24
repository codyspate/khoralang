//! `khora std search` from the outside.
//!
//! **The index this reads was machine-only until now.** `khora mcp` exposed a
//! searchable, accurate view of the standard library to coding agents, and a
//! person had no equivalent — no subcommand, and a website describing a
//! different revision. Four independent evaluators, given the published pages
//! and a released toolchain, each concluded the compiler was broken; the one
//! who recovered did it by reaching for the agent's tool.
//!
//! So the thing worth testing from out here is not the search algorithm, which
//! `khora-mcp` already covers. It is that the command exists, reads the real
//! `std`, and answers a miss in a way that does not read like a bug.

use std::process::Command;

fn search(args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("std")
        .arg("search")
        .args(args)
        .output()
        .expect("could not run `khora`");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text.replace("\r\n", "\n"))
}

/// **Derived from the source, not from a list.** The signature comes out of the
/// declaration's own range and the description out of the `///` above it, so
/// this passing means the command reached the real `std` rather than something
/// checked in beside it.
#[test]
fn a_name_in_std_is_found_with_its_signature_and_its_documentation() {
    let (ok, said) = search(&["Nursery", "--limit", "3"]);
    assert!(ok, "{said}");
    assert!(said.contains("std::core::Nursery"), "the module it lives in: {said}");
    assert!(said.contains("(effect)"), "what kind of thing it is: {said}");
    assert!(said.contains("Where a spawned fiber goes"), "its own doc comment: {said}");
}

/// Documentation is searched as well as names, which is what makes the command
/// useful to somebody who knows what they want and not what it is called.
#[test]
fn a_phrase_from_a_doc_comment_finds_the_item() {
    let (ok, said) = search(&["spawned fiber", "--limit", "5"]);
    assert!(ok, "{said}");
    assert!(said.contains("std::core::"), "{said}");
}

/// **Several words need no quotes, and all of them have to be there.** `khora
/// std search read line` was refused as an unexpected argument, and quoted it
/// looked for the two words side by side and found nothing.
#[test]
fn several_words_are_all_looked_for() {
    let (ok, said) = search(&["fold", "file", "lines", "--limit", "100"]);
    assert!(ok, "{said}");
    assert!(said.starts_with("--- std::fs::fold_lines (function)"), "in the name or beside it, and first: {said}");
    let (_, quoted) = search(&["fold file lines", "--limit", "100"]);
    assert_eq!(said, quoted, "quoted or not");
    for entry in said.split("--- ").skip(1) {
        let entry = entry.to_lowercase();
        assert!(["fold", "file", "lines"].iter().all(|word| entry.contains(word)), "every word: {entry}");
    }
    let (ok, said) = search(&["fold", "unwrap_or_default"]);
    assert!(ok, "a miss is an answer, not a failure: {said}");
    assert!(said.contains("Nothing in `std` matches `fold unwrap_or_default`"), "{said}");
}

/// **A miss says the library is small, rather than nothing.** The failure this
/// guards against is a reader assuming an absent function exists because every
/// other language has it — which is exactly what four evaluators did, at
/// length, against a documentation set that promised one.
#[test]
fn a_miss_says_so_and_says_why() {
    let (ok, said) = search(&["unwrap_or_default"]);
    assert!(ok, "a miss is an answer, not a failure: {said}");
    assert!(said.contains("Nothing in `std` matches"), "{said}");
    assert!(said.contains("may not exist"), "{said}");
}

/// The limit is honored and the remainder is counted, so a broad query says
/// how much it did not show rather than silently truncating.
#[test]
fn a_broad_query_is_capped_and_says_how_many_more() {
    let (ok, said) = search(&["a", "--limit", "2"]);
    assert!(ok, "{said}");
    assert_eq!(said.matches("\n--- ").count() + usize::from(said.starts_with("--- ")), 2, "{said}");
    assert!(said.contains("and"), "it should account for the rest: {said}");
    assert!(said.contains("more"), "{said}");
}

/// **A method is what somebody searches for, and it was not in the index.**
/// `Int::of_string` is the function a reader wants when they type `parse`, and
/// every member of an `impl` block was absent — `khora std search of_string`
/// answered with three types whose prose happens to mention it, and nothing
/// that is actually named that. The index was built from `ItemMap::items`,
/// which deliberately excludes `impl` members because an impl has no name of
/// its own; `ItemMap::methods` is where they are.
#[test]
fn a_method_is_findable_by_its_own_name() {
    let (ok, said) = search(&["of_string", "--limit", "20"]);
    assert!(ok, "{said}");
    assert!(said.contains("Int::of_string"), "{said}");
}

/// The word a newcomer types is `parse`, not `of_string`. The doc comment is
/// what has to carry it, so this is a search over documentation as much as
/// over names — and it fails if either the method is absent from the index or
/// its prose never uses the word.
#[test]
fn the_word_a_newcomer_searches_for_reaches_the_integer_reader() {
    let (ok, said) = search(&["parse", "--limit", "25"]);
    assert!(ok, "{said}");
    assert!(said.contains("Int::of_string"), "{said}");
}

/// A method's own `///` travels with it, not the `impl` block's or the type's.
#[test]
fn a_method_carries_its_own_documentation() {
    let (ok, said) = search(&["of_string", "--limit", "20"]);
    assert!(ok, "{said}");
    assert!(said.contains("The number a string spells"), "{said}");
}

/// Private items are left out on purpose: an agent or a person who learns about
/// one writes code that does not compile, and `not exported` is a worse teacher
/// than never having seen it.
#[test]
fn nothing_private_is_offered() {
    let (ok, said) = search(&["allow_read", "--limit", "20"]);
    assert!(ok, "{said}");
    assert!(
        !said.contains("--- std::fs::allow_read"),
        "`allow_read` is a private helper in `std::fs`: {said}"
    );
}

/// **`with` and `raises` are what a Khora signature is for.** The declaration
/// was cut at its first `{`, which for much of `std` opens the `with` row and
/// not the body, so `retry` ended at a bare `with`.
#[test]
fn a_signature_keeps_what_it_needs_and_how_it_fails() {
    let (ok, said) = search(&["retry", "--limit", "40"]);
    assert!(ok, "{said}");
    let retry = said.split("--- std::resilience::retry (").nth(1).expect("`retry` is listed");
    let retry = retry.split("\n--- ").next().expect("its entry");
    assert!(retry.contains("clock: Clock, random: Random }"), "the row: {retry}");
    assert!(retry.trim_end().ends_with("raises 'er"), "and the failure, and nothing of the body: {retry}");
}

/// A method with no `pub` is as private as a function with none: `tail_byte`
/// is `String`'s own helper. One a trait gives has no `pub` to write and is
/// callable, so it stays.
#[test]
fn a_private_method_is_not_offered() {
    let (ok, said) = search(&["tail_byte", "--limit", "50"]);
    assert!(ok, "{said}");
    assert!(!said.contains("::tail_byte"), "{said}");
    let (ok, said) = search(&["Int::show", "--limit", "50"]);
    assert!(ok, "{said}");
    assert!(said.contains("Int::show (method, from Show)"), "{said}");
}
