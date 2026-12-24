//! What a `match`, a `catch` and a `let` leave uncovered, a case per mistake.
//!
//! `match_oracle.rs` holds the algorithm to brute force; these are the
//! mistakes it was making, by name, and the ones its generator does not reach:
//! `catch` arms, `let`, and a hole an earlier error left.

use khora_db::{KhoraDatabase, SourceFile};
use khora_types::diagnostics;

const TYPES: &str = "module m;\n\
    type Maybe<A> = | Some(v: A) | None;\n\
    type Point = { x: Int, y: Int };\n\
    type Gx<A> = | X(v: A) | Y(n: Int);\n";

fn errors(text: &str) -> Vec<String> {
    let db = KhoraDatabase::new();
    let file = SourceFile::new(&db, "a.kh".into(), format!("{TYPES}{text}"));
    diagnostics(&db, file).iter().map(|e| e.message.clone()).collect()
}

fn not_covered(pattern: &str) -> Vec<String> {
    vec![format!("this `match` is not exhaustive: pattern {pattern} not covered")]
}

/// **The reported program.** Two deep was accepted and three was refused, as
/// "`Some(Some(_))` not covered": the payload's own arguments were dropped on
/// the way down, so the third `Maybe` held an `A` and an `A` has no cases.
#[test]
fn a_match_is_complete_at_any_depth() {
    let mut ty = "Int".to_string();
    let mut arms = String::new();
    let mut pattern = "@".to_string();
    for depth in 1..=6 {
        ty = format!("Maybe<{ty}>");
        arms.push_str(&format!("{} => {depth}, ", pattern.replace('@', "Maybe::None")));
        pattern = pattern.replace('@', "Maybe::Some(@)");
        let whole = format!("{arms}{} => 0", pattern.replace('@', "_"));
        let found = errors(&format!("fn f(x: {ty}) -> Int {{ match x {{ {whole} }} }}\n"));
        assert!(found.is_empty(), "{depth} deep: {found:?}\n{whole}");
    }
    // And with the innermost `None` left out, that is the one named.
    let short = arms.rsplit_once("Maybe::Some(Maybe::Some(").expect("a deep arm").0;
    let short = &short[..short.rfind("=>").expect("an arm before it") + 6];
    let found = errors(&format!("fn f(x: {ty}) -> Int {{ match x {{ {short} }} }}\n"));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("not exhaustive"), "{found:?}");
}

/// **A `match` on a tuple was never checked**: this built, and stopped the
/// program on `(true, false)`.
#[test]
fn a_tuple_is_checked_for_what_its_arms_leave() {
    assert_eq!(
        errors("fn f(a: Bool, b: Bool) -> Int { match (a, b) { (true, true) => 1, (false, _) => 2 } }\n"),
        not_covered("`(true, false)`")
    );
    let whole = "(true, true) => 1, (false, _) => 2, (true, false) => 3";
    assert!(errors(&format!("fn f(p: (Bool, Bool)) -> Int {{ match p {{ {whole} }} }}\n")).is_empty());
    assert_eq!(
        errors(&format!("fn f(p: (Bool, Bool)) -> Int {{ match p {{ {whole}, _ => 4 }} }}\n")),
        ["this arm is unreachable"]
    );
}

/// The other way about: inside a type with cases, a tuple's elements had no
/// types, so naming all of them was refused.
#[test]
fn a_tuple_inside_a_case_can_be_covered() {
    let found = errors(
        "fn f(x: Maybe<(Bool, Bool)>) -> Int {\n  match x {\n    Maybe::None => 0,\n    \
         Maybe::Some((true, _)) => 1,\n    Maybe::Some((false, true)) => 2,\n    \
         Maybe::Some((false, false)) => 3,\n  }\n}\n",
    );
    assert!(found.is_empty(), "{found:?}");
}

/// **A guarded arm after one that takes everything never runs**, and was not
/// reported: guarded arms were left out of the question altogether. A guard
/// before it hides nothing, since it may be false.
#[test]
fn a_guarded_arm_can_be_unreachable() {
    assert_eq!(
        errors("fn f(n: Int) -> Int { match n { _ => 0, k if k > 3 => 1 } }\n"),
        ["this arm is unreachable"]
    );
    assert!(errors("fn f(n: Int) -> Int { match n { k if k > 3 => 1, k if k > 3 => 2, _ => 0 } }\n").is_empty());
}

/// A payload nothing looked into is `_` in the message. Naming its cases put
/// one missing arm over a tuple of large types into every combination.
#[test]
fn only_what_the_arms_looked_at_is_spelled_out() {
    assert_eq!(
        errors(
            "fn f(p: (Maybe<Int>, Maybe<Bool>, Maybe<Bool>)) -> Int { \
             match p { (Maybe::Some(_), _, _) => 1 } }\n"
        ),
        not_covered("`(Maybe::None, _, _)`")
    );
    // With no arm at all there is nothing but the cases to say.
    assert_eq!(
        errors("fn f(p: Maybe<Bool>) -> Int { match p { Maybe::None if false => 1 } }\n"),
        not_covered("`Maybe::Some(_)`, `Maybe::None`")
    );
}

/// **A `catch` over a generic error is asked at the error it catches.** It was
/// asked about the bare `Gx`, whose payload is a parameter, so an arm for
/// every case was refused.
#[test]
fn a_catch_is_checked_at_the_errors_own_arguments() {
    let raises = "fn r() -> Int raises Gx<Maybe<Bool>> { raise Gx::Y(1) }\n";
    let arms = "Gx::X(Maybe::Some(true)) => 1, Gx::X(Maybe::None) => 2, Gx::Y(n) => n";
    let whole = format!("{arms}, Gx::X(Maybe::Some(false)) => 4");
    let found = errors(&format!("{raises}fn f() -> Int {{ r()! catch {{ {whole} }} }}\n"));
    assert!(found.is_empty(), "{found:?}");
    assert_eq!(
        errors(&format!("{raises}fn f() -> Int {{ r()! catch {{ {arms} }} }}\n")),
        ["this `catch` is not exhaustive: pattern `Gx::X(Maybe::Some(false))` not covered"]
    );
}

/// **A `let` that can fail is refused inside a tuple too.** `khora check`
/// passed this one and `khora build` did not.
#[test]
fn a_let_through_a_tuple_can_fail() {
    let found = errors("fn f(p: (Maybe<Int>, Int)) -> Int { let (Maybe::Some(x), y) = p; x + y }\n");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("needs a `match` rather than a `let`"), "{found:?}");
    assert!(found[0].ends_with("Not covered: `(Maybe::None, _)`"), "{found:?}");
}

/// And one that cannot is not, though what it takes apart is only worked out
/// further down.
#[test]
fn a_let_is_asked_about_after_its_type_is_known() {
    let found = errors(
        "fn f() -> Int {\n  let g = fn (p) => { let (Point { x, y }, n) = (p, 3); x + y + n };\n  \
         g({ x: 1, y: 2 })\n}\n",
    );
    assert!(found.is_empty(), "{found:?}");
}

/// **One mistake, one error**: a component that is an error already is not
/// also a hole in the coverage.
#[test]
fn a_component_that_did_not_resolve_is_not_reported_twice() {
    let found = errors(
        "fn f(b: Bool) -> Int { match (lod(), b) { (Maybe::Some(_), _) => 1, (Maybe::None, true) => 2 } }\n",
    );
    assert_eq!(found, ["cannot find `lod` in this scope"]);
}

/// **A type with no cases to name still has values.** A guard on the only arm
/// over a function, a type parameter or `()` was accepted, and the program
/// stopped when the guard was false.
#[test]
fn a_value_of_a_type_without_cases_needs_an_arm_too() {
    for ty in ["A", "(Int) -> Int", "()"] {
        let with = |arms: &str| errors(&format!("fn f<A>(x: {ty}, on: Bool) -> Int {{ match x {{ {arms} }} }}\n"));
        assert_eq!(with("_ if on => 1"), not_covered("`_`"), "{ty}");
        assert_eq!(with("_ => 1, _ if on => 2"), ["this arm is unreachable"], "{ty}");
        let whole = with("_ if on => 1, _ => 2");
        assert!(whole.is_empty(), "{ty}: {whole:?}");
    }
}

/// **What is missing multiplies.** Thirty arms over six ten-case types leave
/// hundreds of thousands of patterns, and all of them were one 38 MB error.
#[test]
fn a_message_names_some_of_a_great_many_missing_patterns() {
    let cases: Vec<String> = (0..10).map(|k| format!("| C{k}")).collect();
    let arms: Vec<String> = (0..30)
        .map(|n| {
            let (first, k) = (n / 10, n % 10);
            let cells: Vec<String> = (0..6)
                .map(|at| match at {
                    _ if at == first => format!("Ten::C{k}"),
                    _ if at == first + 3 => format!("Ten::C{}", (k + 1) % 10),
                    _ => "_".to_string(),
                })
                .collect();
            format!("({}) => {n}", cells.join(", "))
        })
        .collect();
    let ty = ["Ten"; 6].join(", ");
    let found = errors(&format!(
        "type Ten = {};\nfn f(x: ({ty})) -> Int {{ match x {{ {} }} }}\n",
        cases.join(" "),
        arms.join(", ")
    ));
    assert_eq!(found.len(), 1, "{} errors", found.len());
    assert!(found[0].ends_with("` not covered, and there are more"), "{}", found[0]);
    assert_eq!(found[0].matches("`, `").count(), 99);
}

/// Nor is the arm after a misspelled case unreachable because of it.
#[test]
fn a_misspelled_case_does_not_hide_the_arms_after_it() {
    let found = errors("fn f(x: Maybe<Int>) -> Int { match x { Maybe::Sone(_) => 1, Maybe::None => 2 } }\n");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("Sone"), "{found:?}");
}
