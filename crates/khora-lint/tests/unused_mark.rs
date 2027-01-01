//! `unused-mark`: a `!` on something that cannot raise.
//!
//! **What went wrong.** `let _p = Schema::decode_or_stop(..)!;` compiled,
//! checked nothing and let bad input through, and the documentation taught it.
//! The rule has two halves, and the second is what keeps the first usable: a
//! callee that is declared to raise nothing is reported, and one whose row is a
//! variable never is, whatever the variable came to at this call.

use khora_db::{KhoraDatabase, SourceFile};
use khora_lint::{findings, DISCARDED_RESULT, UNUSED_MARK};

const TOP: &str = "module m;
pub type Result<A, E> = | Ok(A) | Err(E);
pub type Bad = | Low;
pub type Option<A> = | None | Some(A);
pub type Port = pub Int;
fn pure() -> Int { 1 }
fn risky() -> Int raises Bad { raise Bad::Low }
fn check(n: Int) -> Result<Int, Bad> { Result::Ok(n) }
fn text(n: Int) -> Result<Int, String> { Result::Ok(n) }
fn both(n: Int) -> Result<Int, Bad> raises Bad { Result::Ok(risky()!) }
fn call<A, 'er>(f: () -> A raises 'er) -> A raises 'er { f()! }
fn each<'er>(f: () -> Int raises 'er, b: (() -> Int raises 'er) -> Int raises 'er) -> Int raises 'er { b(f)! }
fn each_last<'er>(b: (() -> Int raises 'er) -> Int raises 'er, f: () -> Int raises 'er) -> Int raises 'er { b(f)! }
pub effect Clock { now: () -> Int, read: () -> Int raises Bad }
pub type Layer<'er> = { run: () -> Int raises 'er, name: () -> Int };
";

/// Each finding in `rest`, as the lint and the text it points at.
fn fired(rest: &str) -> Vec<(&'static str, String)> {
    let source = format!("{TOP}{rest}\n");
    let db = KhoraDatabase::new();
    let file = SourceFile::new(&db, "a.kh".into(), source.clone());
    let wrong = khora_types::diagnostics(&db, file);
    assert!(wrong.is_empty(), "the program has to check: {rest}\n{wrong:#?}");
    findings(&db, file)
        .iter()
        .filter(|f| f.lint == UNUSED_MARK || f.lint == DISCARDED_RESULT)
        .map(|f| (f.lint, source[f.range].to_string()))
        .collect()
}

fn marks(rest: &str) -> Vec<String> {
    fired(rest).into_iter().map(|(_, at)| at).collect()
}

fn message(rest: &str) -> String {
    let db = KhoraDatabase::new();
    let file = SourceFile::new(&db, "a.kh".into(), format!("{TOP}{rest}\n"));
    let found: Vec<_> = findings(&db, file).iter().filter(|f| f.lint == UNUSED_MARK).collect();
    assert_eq!(found.len(), 1, "{rest}: {found:#?}");
    found[0].message.clone()
}

/// The reported lines.
#[test]
fn a_mark_with_nothing_under_it_is_reported() {
    for (body, at) in [
        ("let _p = check(1)!; 0", "check(1)!"),
        ("(1 + 1)!", "(1 + 1)!"),
        ("pure()!", "pure()!"),
        ("let n = 1; n!", "n!"),
        ("(risky()!)!", "(risky()!)!"),
        ("let _o = Option::Some(1)!; 0", "Option::Some(1)!"),
        ("let _p = Port(1)!; 0", "Port(1)!"),
    ] {
        assert_eq!(marks(&format!("fn f() -> Int raises Bad {{ {body} }}")), [at], "{body}");
    }
    assert_eq!(marks("fn f(n: Int) -> Int { n |> pass()! }\nfn pass(n: Int) -> Int { n }"), ["n |> pass()!"]);
    // A parameter and an operation declare their rows too.
    assert_eq!(marks("fn f(g: () -> Int) -> Int { g()! }"), ["g()!"]);
    assert_eq!(marks("fn f() -> Int with { clock: Clock } { clock.now()! }"), ["clock.now()!"]);
}

/// What a `Result` is told is what to write instead, and `raise e` only where
/// the error is a type that can be raised.
#[test]
fn a_result_is_told_what_opens_one() {
    assert_eq!(
        message("fn f() -> Int { let _p = check(1)!; 0 }"),
        "`!` does not open a `Result`: it passes on what a call raises, and this raises nothing, so an `Err` here \
         is a value like any other. Delete it and `match` the `Result` -- in a function that raises the error type, \
         `Result::Err(e) => raise e` passes the failure on"
    );
    assert_eq!(
        message("fn f() -> Int { let _p = text(1)!; 0 }"),
        "`!` does not open a `Result`: it passes on what a call raises, and this raises nothing, so an `Err` here \
         is a value like any other. Delete it and `match` the `Result`"
    );
    // Said of the operand and not of what is inside it: the call in the block
    // can raise, and has its own mark.
    for body in ["let _n = pure()!; risky()!", "({ risky()! })!"] {
        assert_eq!(
            message(&format!("fn f() -> Int raises Bad {{ {body} }}")),
            "`!` passes on what a call raises, and this is not a call that can raise. Delete it",
            "{body}"
        );
    }
}

/// The advice, taken.
#[test]
fn what_the_message_says_to_write_is_quiet() {
    assert!(fired(
        "fn f() -> Int raises Bad { match check(1) { Result::Ok(n) => n, Result::Err(e) => raise e } }"
    )
    .is_empty());
    assert_eq!(marks("fn f() -> Int { let _p = check(1)!; 0 }").len(), 1, "what it replaces");
}

/// Beside one that is reported, so that quiet means looked at.
#[test]
fn a_mark_on_what_can_raise_is_quiet() {
    for body in ["risky()!", "let _r = both(1)!; 0", "risky()! catch { Bad::Low => 0 }", "clock.read()!"] {
        let found = fired(&format!("fn f() -> Int with {{ clock: Clock }} raises Bad {{ let _n = pure()!; {body} }}"));
        assert_eq!(found, [(UNUSED_MARK, "pure()!".to_string())], "{body}");
    }
}

/// **A row variable that happens to be empty stays fine.** The function is
/// called with a `!`, and this caller's closure is what cannot fail.
#[test]
fn a_row_variable_is_never_reported() {
    for program in [
        "fn f() -> Int { call(fn () => 1)! }",
        "fn f() -> Int { call(pure)! }",
        "fn f<'er>(g: () -> Int raises 'er) -> Int raises 'er { g()! }",
        "fn f(l: Layer<{}>) -> Int { (l.run)()! }",
        "fn f() -> Int { let g = fn () => 1; g()! }",
        // Under another name, and by either order of the arguments: the row is
        // settled before the call is read, and is still not one anybody wrote.
        "fn f(l: Layer<{}>) -> Int { let g = l.run; g()! }",
        "fn f() -> Int { each(pure, fn s => s()!)! }",
        "fn f() -> Int { each_last(fn s => s()!, pure)! }",
    ] {
        let found = fired(program);
        assert!(found.is_empty(), "{program}: {found:?}");
    }
    // The field beside it, declared to raise nothing whatever the row is.
    assert_eq!(marks("fn f(l: Layer<{}>) -> Int { (l.name)()! }"), ["(l.name)()!"]);
}

/// One mistake, one voice: `discarded-result` already says what the `!` on a
/// dropped `Result` did not do.
#[test]
fn a_dropped_result_is_reported_once() {
    assert_eq!(fired("fn f() -> Int { check(1)!; 0 }"), [(DISCARDED_RESULT, "check(1)!".to_string())]);
    // And a dropped answer that is no `Result` is this lint's alone.
    assert_eq!(fired("fn f() -> Int { pure()!; 0 }"), [(UNUSED_MARK, "pure()!".to_string())]);
}

/// A constant is lowered again wherever it is named, and is written once.
#[test]
fn a_constant_is_reported_once() {
    assert_eq!(marks("const N: Int = pure()!;\nfn f() -> Int { N + N }\nfn g() -> Int { N }"), ["pure()!"]);
}

#[test]
fn a_pragma_keeps_one() {
    assert!(fired("fn f() -> Int {\n  // @klint allow unused-mark\n  pure()!\n}").is_empty());
    assert_eq!(marks("fn f() -> Int {\n  pure()!\n}"), ["pure()!"]);
}
