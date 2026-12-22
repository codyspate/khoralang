//! A type nothing decides is refused where the program wrote it, and only
//! where a build needs it.
//!
//! **`khora check` said "no errors" and `khora build` refused**, about a local
//! of `List::length`'s in a `std` file the program never opened. The other
//! half is as important: most undecided types are harmless, and refusing one
//! of those is a program that built and stops.

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

#[path = "undetermined/cases.rs"]
mod cases;

use cases::{BUILDS, HEAD, LIB, REFUSED};

/// Every diagnostic for the program, as `(message, the source it underlines)`.
fn said(program: &str) -> Vec<(String, String)> {
    let db = KhoraDatabase::new();
    let text = format!("{HEAD}{program}\n");
    let lib = SourceFile::new(&db, "lib.kh".into(), LIB.to_string());
    let main = SourceFile::new(&db, "main.kh".into(), text.clone());
    SourceRoot::new(&db, vec![lib, main]);
    let in_lib = khora_types::diagnostics(&db, lib);
    assert!(in_lib.is_empty(), "nothing is the library's fault: {in_lib:?}");
    khora_types::diagnostics(&db, main)
        .iter()
        .map(|e| (e.message.clone(), text[std::ops::Range::<usize>::from(e.range)].to_string()))
        .collect()
}

#[test]
fn a_type_a_build_needs_is_refused_where_it_is_written() {
    for (name, program, underlined, says) in REFUSED {
        let found = said(program);
        assert_eq!(found.len(), 1, "{name}: one mistake, one error: {found:#?}");
        assert_eq!(found[0].1, *underlined, "{name}: {found:#?}");
        assert!(found[0].0.contains(says), "{name}: {found:#?}");
    }
}

#[test]
fn a_type_nothing_needs_is_not_refused() {
    for (name, program) in BUILDS {
        let found = said(program);
        assert!(found.is_empty(), "{name}: {found:#?}");
    }
}

/// One list used three times is one missing annotation.
#[test]
fn one_undecided_binding_is_one_error() {
    let found =
        said("fn main() -> Int { let xs = List::Nil; length(xs) + forwards(xs) + length(xs) }");
    assert_eq!(found.len(), 1, "{found:#?}");
}

/// An argument to a function that does not exist is undecided because of
/// that, and the name is the mistake.
#[test]
fn a_name_that_did_not_resolve_is_the_only_error() {
    let found = said("fn main() -> Int { let xs = List::Nil; length(xs); lenght(xs) }");
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].0.contains("cannot find `lenght`"), "{found:#?}");
}
