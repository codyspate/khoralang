//! A missing `;` is reported as one, after the expression that lacks it.
//!
//! **It was reported as a brace that is closed.** `print("one")` followed by
//! another line was read as the block's value, so the block ended there: "this
//! `{` is never closed", about the function's own brace, and "expected a
//! declaration" about a line with nothing wrong on it.

use khora_syntax::parse;

/// Each error in the body of `fn f() { .. }`, as `(message, what comes before
/// it on its line)`.
fn found(body: &str) -> Vec<(String, String)> {
    let source = format!("module m;\n\nfn f() -> Int {{\n{body}\n}}\n");
    let parsed = parse(&source);
    assert_eq!(parsed.syntax().text().to_string(), source, "lost source text");
    parsed
        .errors()
        .iter()
        .map(|e| {
            let before = &source[..usize::from(e.range.start())];
            (e.message.clone(), before.rsplit('\n').next().unwrap_or_default().trim().to_string())
        })
        .collect()
}

fn missing_after(lines: &[&str]) -> Vec<(String, String)> {
    lines.iter().map(|l| ("expected `;`".to_string(), l.to_string())).collect()
}

#[test]
fn a_call_followed_by_another_statement() {
    assert_eq!(found("  g(1)\n  g(2);\n  0"), missing_after(&["g(1)"]));
}

#[test]
fn a_let_followed_by_another_statement() {
    assert_eq!(found("  let x = 1\n  let y = 2;\n  x + y"), missing_after(&["let x = 1"]));
    assert_eq!(found("  let x = 1\n  x"), missing_after(&["let x = 1"]));
    assert_eq!(found("  let x = 1"), missing_after(&["let x = 1"]));
}

/// Each statement starts afresh, so one does not hide the next.
#[test]
fn every_line_that_lacks_one() {
    assert_eq!(found("  g(1)\n  x = 2\n  g(3)\n  0"), missing_after(&["g(1)", "x = 2", "g(3)"]));
}

#[test]
fn before_a_statement_that_starts_with_a_keyword() {
    for next in ["if a { g(1) }", "for x in xs { g(x) }", "return 1;", "let y = 2;", "match a { _ => 1 };"] {
        assert_eq!(found(&format!("  g(1)\n  {next}\n  0")), missing_after(&["g(1)"]), "{next}");
    }
}

/// `row`, `test` and the rest are names wherever a declaration of theirs is
/// not what follows.
#[test]
fn before_a_name_that_is_a_keyword_elsewhere() {
    for name in ["row", "test", "context", "derive", "bench"] {
        assert_eq!(found(&format!("  g(1)\n  {name}.go()")), missing_after(&["g(1)"]), "{name}");
    }
}

/// What needs no `;`: the block's value, and a statement ending in a block.
#[test]
fn where_none_is_missing() {
    for body in ["  g(1);\n  g(2)", "  g(1)", "  if a { g(1) }\n  g(2)", "  while a { g(1) }\n  g(2);\n  0"] {
        assert_eq!(found(body), Vec::new(), "{body}");
    }
}

/// **A missing `}` is still a missing `}`.** What follows is a declaration,
/// and a `;` before it would not help.
#[test]
fn a_brace_that_is_never_closed_still_says_so() {
    for next in ["pub fn h() -> Int { 0 }", "fn h() -> Int { 0 }", "type T = Int;", "test \"t\" { }", "row R = { a: A };"] {
        let source = format!("module m;\n\nfn f() -> Int {{\n  g(1)\n\n{next}\n");
        let messages: Vec<String> = parse(&source).errors().iter().map(|e| e.message.clone()).collect();
        assert_eq!(messages, ["this `{` is never closed"], "{next}");
    }
}

/// **And after a statement that has its `;`.** The next `test "b" { .. }` was
/// read as three statements that each lacked one, and so was every test after
/// it, with nothing said about the brace.
#[test]
fn a_brace_that_is_never_closed_after_a_whole_statement() {
    for next in ["test \"b\" { g(2); }", "bench \"b\" { g(2); }", "row R = { a: A };", "context C { a: b }"] {
        let source = format!("module m;\n\ntest \"a\" {{\n  g(1);\n\n{next}\n\ntest \"c\" {{ g(3); }}\n");
        let messages: Vec<String> = parse(&source).errors().iter().map(|e| e.message.clone()).collect();
        assert_eq!(messages, ["this `{` is never closed"], "{next}");
    }
}

/// `derive` is a name wherever a type does not follow, so a call to one is a
/// statement like another.
#[test]
fn a_call_to_a_function_called_derive_is_a_statement() {
    assert_eq!(found("  g(1);\n  derive(2);\n  0"), Vec::new());
}

/// **A missing `,` is not a missing `;` as well.** The parser stops at the
/// same word for both, and one of them has been reported there already.
#[test]
fn a_missing_comma_is_not_a_missing_semicolon() {
    for body in ["  g(a b)", "  { a: 1 b: 2 }", "  [a b]"] {
        let messages: Vec<String> = found(body).into_iter().map(|(message, _)| message).collect();
        assert!(!messages.is_empty(), "{body}");
        assert!(!messages.iter().any(|m| m == "expected `;`"), "{body}: {messages:?}");
    }
}
