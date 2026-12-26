//! Words from other languages, in the position they would hold there.
//!
//! **`struct Point { .. }` is not a typo.** It is somebody writing the
//! language they already know, in a file they have just created, and
//! *expected a declaration* is true, unhelpful, and gives them nothing to
//! search for. The first thing a person does with an unfamiliar compiler is
//! type what they know and read what comes back; that message tells them the
//! line is wrong and not one thing about what would be right.
//!
//! `decls.rs` already had this shape for `export`, which was Khora's own older
//! spelling of `pub`. These are the same idea pointed outward.
//!
//! # What the message has to do
//!
//! Name the Khora word, and say enough that the reader stops looking for the
//! foreign one. `struct` and `enum` both answer `type`, and a reader told only
//! "write `type`" will reasonably assume there is a separate word for variants
//! somewhere — so both messages say that one word declares every shape.

use khora_syntax::parse;

fn errors(source: &str) -> Vec<String> {
    parse(source).errors().iter().map(|e| e.message.clone()).collect()
}

fn declaring(word: &str) -> Vec<String> {
    errors(&format!("module m;\n\n{word} Point {{ x: Int }}\n"))
}

#[test]
fn struct_is_answered_with_type() {
    let found = declaring("struct");
    assert!(found.iter().any(|e| e.contains("no `struct`") && e.contains("`type")), "{found:?}");
}

/// `class` and `record` reach the same answer, because they are the same
/// question.
#[test]
fn class_and_record_are_answered_the_same_way() {
    for word in ["class", "record"] {
        let found = declaring(word);
        assert!(found.iter().any(|e| e.contains("declares every shape")), "{word}: {found:?}");
    }
}

/// **A variant type gets the variant spelling**, not just the word `type`. A
/// reader told only "write `type`" would look for a separate word for cases.
#[test]
fn enum_is_shown_the_variant_spelling() {
    let found = declaring("enum");
    assert!(
        found.iter().any(|e| e.contains("| Red | Green")),
        "the shape is the useful half: {found:?}"
    );
}

#[test]
fn interface_is_answered_with_trait() {
    let found = declaring("interface");
    assert!(found.iter().any(|e| e.contains("`trait`")), "{found:?}");
}

#[test]
fn the_words_for_a_function_are_answered_with_fn() {
    for word in ["func", "function", "def", "fun"] {
        let found = declaring(word);
        assert!(found.iter().any(|e| e.contains("`fn`")), "{word}: {found:?}");
    }
}

/// `var` needs both halves, because Khora's answer depends on where you are.
#[test]
fn var_is_told_about_let_and_const() {
    let found = declaring("var");
    assert!(
        found.iter().any(|e| e.contains("`let`") && e.contains("`const`")),
        "the answer differs by position: {found:?}"
    );
}

/// **`async` has no Khora spelling at all**, and saying "write `fn`" would
/// suggest it is a rename. What a reader needs is that the distinction does
/// not exist here — no marked functions, and no second color of caller.
#[test]
fn async_is_told_the_distinction_does_not_exist() {
    let found = declaring("async");
    assert!(
        found.iter().any(|e| e.contains("nothing to mark")),
        "not a rename: {found:?}"
    );
}

/// **The guard.** These are only declaration keywords in declaration position.
/// A binding called `class` is an ordinary identifier, and flagging it would
/// make the hint worse than the message it replaced.
#[test]
fn a_binding_named_like_a_foreign_keyword_is_left_alone() {
    for word in ["class", "struct", "var", "async", "record", "union"] {
        let source =
            format!("module m;\n\nfn go() -> Int {{\n  let {word} = 1;\n  {word}\n}}\n");
        assert!(errors(&source).is_empty(), "`{word}` as a binding: {:?}", errors(&source));
    }
}

/// And as a field name, which is the other place these words turn up
/// innocently.
#[test]
fn a_field_named_like_a_foreign_keyword_is_left_alone() {
    let source = "module m;\n\npub type Row = { class: Int, package: Int };\n";
    assert!(errors(source).is_empty(), "{:?}", errors(source));
}

// --- the same, inside a function ---------------------------------------------

fn in_a_body(body: &str) -> Vec<String> {
    errors(&format!("module m;\n\nfn go(xs: List<Int>, n: Int) -> Int {{ {body} }}\n"))
}

/// The whole list each time: `xs[0]` as an argument was "expected `)`", "this
/// `{` is never closed" and "expected a declaration", none of them true.
#[test]
fn indexing_is_answered_with_the_method_and_nothing_else() {
    let read = "Khora has no `xs[0]`. An element is read with a method: `xs.nth(0)` on a `List`, and `xs.get(0)` on \
                an `Array`, a `Vector` or a `Map`";
    for body in ["xs[0]", "let a = xs[0]; a", "go(xs[0], n)", "go(xs, n)[n + 1]", "xs[0][1]", "xs[0] + 1"] {
        let found = in_a_body(body);
        assert!(!found.is_empty() && found.iter().all(|e| e == read), "{body}: {found:?}");
    }
    let write = "Khora has no `xs[0] = x`. An element is written with a method: `xs.set(0, x)` on an `Array` or a \
                 `Vector`, and `xs.insert(key, x)` on a `Map`";
    assert_eq!(in_a_body("xs[0] = 3; 1"), [write]);
}

/// A `[` that does not touch what is before it begins a list, and there the
/// `;` is what is missing.
#[test]
fn a_list_on_the_next_line_is_not_indexing() {
    assert_eq!(in_a_body("let a = xs\n  [1, 2]"), ["expected `;`"]);
    assert!(in_a_body("if n < 1 { () }[1]").is_empty());
}

#[test]
fn a_third_equals_sign_is_answered_with_two() {
    assert_eq!(in_a_body("if n === 3 { 1 } else { 2 }"), [
        "Khora has no `===`: write `==`, which compares two values"
    ]);
    assert_eq!(in_a_body("if n !== 3 { 1 } else { 2 }"), [
        "Khora has no `!==`: write `!=`, which compares two values"
    ]);
    // Not three signs, so not that habit.
    assert_eq!(in_a_body("if n == = 3 { 1 } else { 2 }"), ["expected an expression after the operator"]);
}

#[test]
fn var_in_a_function_is_answered_with_let() {
    let var = "Khora has no `var`: write `let mut a`, or `let a` if it is never assigned again";
    assert_eq!(in_a_body("var a = 0; a"), [var]);
    assert_eq!(in_a_body("let b = 1; var a: Int = 0; a"), [var]);
    assert_eq!(in_a_body("val a = 0; a"), ["Khora has no `val`: write `let a`"]);
    // A binding that is called `var` is read and assigned like any other.
    assert!(in_a_body("let mut var = 0; var = 1; var").is_empty());
}
