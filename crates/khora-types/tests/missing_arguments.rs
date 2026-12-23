//! A call with an argument left out names the one that is missing.
//!
//! **What this guards: the argument that is right being called wrong.**
//! Arguments were matched to parameters in order whatever their number, so
//! leaving out the second of three reported the third as the wrong type.

use khora_db::{KhoraDatabase, SourceFile};
use khora_types::diagnostics;

const CALLEES: &str = "module m;\n\
    type Bad = | Port(n: Int);\n\
    fn listen(server: Bool, address: String, port: Int) -> Int raises Bad { raise Bad::Port(port) }\n\
    fn add(a: Int, b: Int) -> Int { a + b }\n\
    fn times(name: String, count: Int, each: (Int) -> Int) -> Int { each(count) }\n\
    fn fold<A, B, 'er>(xs: A, start: B, step: (B, A) -> B raises 'er) -> B raises 'er { step(start, xs)! }\n";

fn errors(body: &str) -> Vec<String> {
    let db = KhoraDatabase::new();
    let text = format!("{CALLEES}fn f() -> Int raises Bad {{ {body} }}\n");
    let file = SourceFile::new(&db, "a.kh".into(), text);
    diagnostics(&db, file).iter().map(|e| e.message.clone()).collect()
}

#[test]
fn the_missing_argument_is_named_and_the_others_are_not_blamed() {
    for (body, says) in [
        (
            "listen(true, 80)!",
            "`listen` was not given `address: String`; it takes `server`, `address`, `port`, in \
             that order",
        ),
        (
            "listen(80)!",
            "`listen` was not given `server: Bool` or `address: String`; it takes `server`, \
             `address`, `port`, in that order",
        ),
        // The closure fits only the last, and is typed from it.
        (
            "times(\"a\", fn x => x + 1)",
            "`times` was not given `count: Int`; it takes `name`, `count`, `each`, in that order",
        ),
        // Nothing is said about a `!` for the errors of a function not written.
        (
            "fold(\"a\", 0)",
            "`fold` was not given `step`; it takes `xs`, `start`, `step`, in that order",
        ),
    ] {
        assert_eq!(errors(body), [says], "{body}");
    }
}

/// **Either `Int` could be the one left out**, so neither is named; and where
/// nothing fits, the count is the one thing known.
#[test]
fn an_argument_that_could_be_either_is_only_counted() {
    assert_eq!(errors("add(3)"), ["this call takes 2 argument(s), but 1 were given"]);
    assert_eq!(errors("listen('a', 80)!"), ["this call takes 3 argument(s), but 2 were given"]);
}

/// A mistake inside an argument is still its own error, in a closure too, and
/// whether or not there is a place to put the argument.
#[test]
fn an_error_inside_an_argument_is_kept() {
    for body in ["listen(true, nope)!", "times(\"a\", fn x => nope + x)", "listen(fn () => nope, 80)!"] {
        let found = errors(body);
        assert!(found.iter().any(|e| e.contains("cannot find `nope`")), "{body}: {found:?}");
    }
}
