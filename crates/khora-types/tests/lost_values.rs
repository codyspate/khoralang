//! A value dropped by a `;`, or by an `if` with no `else`, where one was
//! wanted.
//!
//! **Both used to blame the block.** "this function returns `Int`, but its
//! body has type `()`", under all of `{ n * 2; }`, leaves a reader looking at
//! an `Int` and being told there is none. These pin that the message names
//! the `;` or the `else`, underlines the place, and comes once.

use khora_db::{KhoraDatabase, SourceFile};
use khora_types::diagnostics;

/// Each error with the source it underlines.
fn said(function: &str) -> Vec<(String, String)> {
    let text = format!("module m;\nfn show(n: Int);\n{function}\n");
    let db = KhoraDatabase::new();
    let file = SourceFile::new(&db, "a.kh".into(), text.clone());
    diagnostics(&db, file)
        .iter()
        .map(|e| {
            let at = usize::from(e.range.start())..usize::from(e.range.end());
            (e.message.clone(), text[at].to_string())
        })
        .collect()
}

const SEMICOLON: &str = "The `;` after this drops its value; remove the `;` to keep it";
const NO_ELSE: &str = "This `if` has no `else`, so it gives nothing when its condition is false";
const ADD_ELSE: &str = "Add an `else` that gives a value too, or end the branch with `;`";

fn blames(function: &str, advice: &str, at: &str) {
    let found = said(function);
    assert_eq!(found.len(), 1, "one mistake, one error: {function}\n{found:#?}");
    assert_eq!(found[0].0.matches(advice).count(), 1, "{function}\n{found:#?}");
    assert_eq!(found[0].1, at, "{function}\n{found:#?}");
}

#[test]
fn a_semicolon_that_drops_the_value_wanted_is_named() {
    for (function, at) in [
        ("fn f(n: Int) -> Int { n * 2; }", "n * 2"),
        ("fn f(n: Int) -> Int { show(n); n * 2; }", "n * 2"),
        ("fn f(n: Int) -> Int { let x: Int = { n + 1; }; x }", "n + 1"),
        ("fn f(n: Int) -> Int { if n > 1 { n; } else { n + 4; } }", "n"),
        ("fn f(n: Int) -> Int { if n > 1 { n + 3; } else { 4 } }", "n + 3"),
        ("fn f(n: Int) -> Int { if n > 1 { 4 } else { n + 3; } }", "n + 3"),
        ("fn f(n: Int) -> Int { match n { 1 => { n + 3; }, _ => 3 } }", "n + 3"),
        ("fn f(n: Int) -> Int { match n { 1 => { n + 3; }, 2 => { n; }, _ => 3 } }", "n + 3"),
        ("fn f(n: Int) -> Int { match n { 1 => 3, _ => { n + 3; } } }", "n + 3"),
    ] {
        blames(function, SEMICOLON, at);
    }
}

#[test]
fn an_if_with_no_else_is_one_error_that_says_so() {
    for (function, at) in [
        ("fn f(n: Int) -> Int { if n > 1 { 3 } }", "if n > 1 { 3 }"),
        ("fn f(n: Int) -> Int { let x: Int = if n > 1 { 3 }; x }", "if n > 1 { 3 }"),
        ("fn f(n: Int) -> Int { if n > 1 { 3 } else if n > 0 { 4 } }", "if n > 0 { 4 }"),
        ("fn f(n: Int) { if n > 1 { 3 } }", "if n > 1 { 3 }"),
    ] {
        blames(function, ADD_ELSE, at);
    }
    blames("fn f(n: Int) -> Int { if n > 1 { show(n) } }", NO_ELSE, "if n > 1 { show(n) }");
}

/// **Taking the `;` away has to mend it.** After a statement of some other
/// type, or with no statement at all, the message stays the plain one.
#[test]
fn a_semicolon_after_something_else_is_not_blamed() {
    for function in [
        "fn f(n: Int) -> Int { show(n); }",
        "fn f(n: Int) -> Int { let x = n; }",
        "fn f(n: Int) -> Int { }",
        "fn f(n: Int) -> String { n; }",
        "fn f(n: Int) -> Int { while n > 3 { } }",
    ] {
        let found = said(function);
        assert_eq!(found.len(), 1, "{function}\n{found:#?}");
        assert!(found[0].0.ends_with("but its body has type `()`"), "{function}\n{found:#?}");
    }
}
