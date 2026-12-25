//! Patterns that do not fit the value they are matched with.
//!
//! **Each of these passed `khora check`.** Some then panicked the compiler in
//! `khora build`, some were refused there about something else, and some built
//! and dropped what they did not name. `match_oracle` asks the same of
//! generated patterns; these say what a reader is told.

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};
use khora_types::diagnostics;

const TYPES: &str = "\
type Option<A> = | Some(v: A) | None;
type Pair = | Two(a: Int, b: Bool) | Zero;
type Sole = | Only;
type Point = { x: Int, y: Bool };
type Id = Int;
type E = | A | B(n: Int) | C(n: Int);
fn sole() -> Sole { Sole::Only }
fn fails(n: Int) -> Int raises E { if n == 0 { raise E::A } else { raise E::B(n) } }
";

fn errors(function: &str) -> Vec<String> {
    let db = KhoraDatabase::new();
    let file = SourceFile::new(&db, "a.kh".into(), format!("module m;\n{TYPES}{function}\n"));
    diagnostics(&db, file).iter().map(|e| e.message.clone()).collect()
}

/// `1` over a `String` panicked the code generator, and `true` over an `Int`
/// made a module LLVM refuses.
#[test]
fn a_literal_of_another_type_is_refused() {
    for (value, literal, own) in [
        ("String", "1", "Int"),
        ("Int", "\"a\"", "String"),
        ("Int", "true", "Bool"),
        ("Int", "'a'", "Char"),
        ("Int", "1.5", "Float"),
        ("Bool", "0", "Int"),
        ("Id", "1", "Int"),
        ("Point", "1", "Int"),
    ] {
        assert_eq!(
            errors(&format!("fn f(x: {value}) -> Int {{ match x {{ {literal} => 1, _ => 2 }} }}")),
            [format!("this pattern is a literal `{own}`, and the value here is a `{value}`")],
        );
    }
    assert_eq!(
        errors("fn f(x: Float) -> Int { match x { 1 => 1, _ => 2 } }"),
        ["this pattern is a literal `Int`, and the value here is a `Float`. Write `1.0`"],
    );
    // Inside another pattern, and where the type is learned from a later call.
    for function in [
        "fn f(x: Option<String>) -> Int { match x { Option::Some(1) => 1, _ => 2 } }",
        "fn f() -> Int { let g = fn s => match s { 1 => 1, _ => 2 }; g(\"a\") }",
    ] {
        let found = errors(function);
        assert!(found.iter().any(|e| e.contains("is a literal `Int`")), "{function}: {found:?}");
    }
    for right in [
        "fn f(x: Float) -> Int { match x { 1.5 => 1, _ => 2 } }",
        "fn f(x: U8) -> Int { match x { 7 => 1, _ => 2 } }",
        "fn f() -> Int { let g = fn s => match s { \"a\" => 1, _ => 2 }; g(\"a\") }",
    ] {
        assert_eq!(errors(right), Vec::<String>::new(), "{right}");
    }
}

/// Too many was refused by the build alone, over the type of the extra
/// binding. Too few, and none at all, built and dropped the rest.
#[test]
fn a_case_is_matched_with_all_it_holds() {
    let two = |names: &str| {
        format!(
            "`Pair::Two` holds 2 values, and this pattern names {names}. Write `Pair::Two(_, _)` \
             to match it whatever it holds"
        )
    };
    for (arms, said) in [
        ("Pair::Two(_) => 1, Pair::Zero => 2", two("1")),
        ("Pair::Two(_, _, _) => 1, Pair::Zero => 2", two("3")),
        ("Pair::Two => 1, Pair::Zero => 2", two("none")),
        (
            "Pair::Two(_, _) => 1, Pair::Zero(_) => 2",
            "`Pair::Zero` holds nothing, and this pattern names 1 in it. Write `Pair::Zero`".into(),
        ),
    ] {
        assert_eq!(errors(&format!("fn f(x: Pair) -> Int {{ match x {{ {arms} }} }}")), [said]);
    }
    assert_eq!(
        errors("fn f() -> Int { fails(1)! catch { E::B => 1, _ => 2 } }"),
        ["`E::B` holds 1 value, and this pattern names none. Write `E::B(_)` to match it whatever \
          it holds"],
    );
}

/// **The pattern shown keeps the names that were written.** For `Pair::Two(a)
/// => a` it was `Pair::Two(_, _)`, which leaves the arm's `a` unbound.
#[test]
fn a_short_pattern_is_completed_and_not_replaced() {
    let zero = "Pair::Zero => 2";
    for (arm, wanted) in [
        ("Pair::Two(a) => a", "Write `Pair::Two(a, _)`, where `_` takes a value and gives it no name"),
        ("Pair::Two(7) => 1, Pair::Two(_, _) => 3", "Write `Pair::Two(7, _)`, where"),
        ("Pair::Two(a, b, _) => a + b", "Write `Pair::Two(a, b)`"),
        // Nothing worth keeping, or not simply said again.
        ("Pair::Two(_) => 1", "Write `Pair::Two(_, _)` to match it whatever it holds"),
        ("Pair::Two => 1", "Write `Pair::Two(_, _)` to match it whatever it holds"),
    ] {
        let found = errors(&format!("fn f(x: Pair) -> Int {{ match x {{ {arm}, {zero} }} }}"));
        assert!(found.iter().any(|e| e.contains(wanted)), "{arm}: {found:?}");
    }
}

/// Coverage reads one pattern per field, so the first arm counted as taking
/// every `true`, and the program stopped on one.
#[test]
fn a_field_named_twice_in_a_pattern_is_refused() {
    assert_eq!(
        errors(
            "fn f(p: Point) -> Int { match p { Point { y: true, y: false } => 1, \
             Point { y: false } => 2 } }"
        ),
        ["this pattern names the field `y` twice"],
    );
}

/// The arms before a `_` were not looked at, and the second of these never
/// ran.
#[test]
fn a_repeated_catch_arm_is_unreachable_beside_a_catch_all() {
    let caught = |arms: &str| errors(&format!("fn f() -> Int {{ fails(0)! catch {{ {arms} }} }}"));
    for arms in [
        "E::A => 1, E::A => 2, _ => 3",
        "E::B(_) => 1, E::B(3) => 2, _ => 3",
        "E::A => 1, E::A => 2, e => 3",
    ] {
        assert_eq!(caught(arms), ["this arm is unreachable"], "{arms}");
    }
    // Reported once, by the rule about catch-alls.
    let after = caught("E::A => 1, _ => 2, E::A => 3");
    assert_eq!(after.len(), 1, "{after:?}");
    for arms in ["E::A => 1, _ => 3", "E::B(3) => 1, E::B(_) => 2, _ => 3", "E::A if 1 == 2 => 1, E::A => 2, _ => 3"] {
        assert_eq!(caught(arms), Vec::<String>::new(), "{arms}");
    }
}

/// The missing patterns are spelled to be copied: a case with its type, all
/// the way in, and a record by its fields. `Some(None)` binds a `None`.
#[test]
fn a_missing_pattern_is_named_as_it_is_written() {
    for (ty, arms, missing) in [
        ("Option<Option<Int>>", "Option::None => 1, Option::Some(Option::Some(_)) => 2", "Option::Some(Option::None)"),
        ("Point", "Point { y: true } => 1", "Point { y: false }"),
        ("(Sole, Pair)", "(Sole::Only, Pair::Zero) => 1", "(Sole::Only, Pair::Two(_, _))"),
        ("Id", "Id(3) => 1", "Id(_)"),
    ] {
        assert_eq!(
            errors(&format!("fn f(x: {ty}) -> Int {{ match x {{ {arms} }} }}")),
            [format!("this `match` is not exhaustive: pattern `{missing}` not covered")],
        );
        let written = format!("fn f(x: {ty}) -> Int {{ match x {{ {arms}, {missing} => 9 }} }}");
        assert_eq!(errors(&written), Vec::<String>::new(), "{written}");
    }
}

/// A case named as its type is and holding nothing is written in full: `Stop`
/// alone is a name that binds, so naming it so in a message sent the reader
/// to the next error.
#[test]
fn a_case_named_as_its_type_is_spelled_so_it_matches() {
    let with = |arms: &str| {
        errors(&format!("type Stop = | Stop | Go(n: Int);\nfn f(s: Stop) -> Int {{ match s {{ {arms} }} }}"))
    };
    assert_eq!(
        with("Stop::Go(_) => 1"),
        ["this `match` is not exhaustive: pattern `Stop::Stop` not covered"],
    );
    assert_eq!(with("Stop::Go(_) => 1, Stop::Stop => 2"), Vec::<String>::new());
    let bare = with("Stop::Go(_) => 1, Stop => 2");
    assert!(bare.iter().any(|e| e.contains("Write `Stop::Stop`")), "{bare:?}");
    let alone = "type Token = | Token;\nfn f(t: Token) -> Int { let Token::Token = t; 1 }";
    assert_eq!(errors(alone), Vec::<String>::new());
}

/// Errors in `main`, which imports from the other two.
fn errors_across(main: &str) -> Vec<String> {
    let db = KhoraDatabase::new();
    let file = |name: &str, text: &str| SourceFile::new(&db, name.into(), text.to_string());
    let paint = file(
        "paint.kh",
        "module app::paint;\npub type Shade = | Dark | Light(n: Int);\npub type Uid = pub Int;\n\
         pub type Spot = { pub x: Int };\npub type Tin<A> = | Full(a: A) | Empty;\n\
         pub fn mix() -> Shade { Shade::Dark }\n",
    );
    let wall = file("wall.kh", "module app::wall;\npub type Shade = | Dark(s: String) | Pale;\n");
    let main = file("main.kh", &format!("module app::main;\n{main}\n"));
    SourceRoot::new(&db, vec![paint, wall, main]);
    diagnostics(&db, main).iter().map(|e| e.message.clone()).collect()
}

/// `Tone::Dark` was "`Tone` is not in scope here", in a pattern and in an
/// expression, so a type imported `as` something could not be used.
#[test]
fn the_cases_of_an_aliased_type_are_named_through_the_alias() {
    assert_eq!(
        errors_across(
            "import app::paint::{Shade as Tone, Uid as Key, Spot as Dot, Tin as Can, mix};
             import app::wall::{Shade};
             fn a(t: Tone) -> Int { match t { Tone::Dark => 1, Tone::Light(n) => n } }
             fn b(s: Shade) -> Int { match s { Shade::Dark(_) => 1, Shade::Pale => 2 } }
             fn c(k: Key) -> Int { match k { Key(n) => n } }
             fn d(d: Dot) -> Int { let Dot { x } = d; x }
             fn e(t: Can<Tone>) -> Int { match t { Can::Full(Tone::Dark) => 1, Can::Full(Tone::Light(n)) => n, Can::Empty => 0 } }
             fn f() -> Int { a(Tone::Light(3)) + a(mix()) + b(Shade::Pale) + c(Key(4)) + e(Can::Full(Tone::Dark)) }"
        ),
        Vec::<String>::new(),
    );
}

/// A message about an aliased type says what this file can write.
#[test]
fn a_message_about_an_aliased_type_uses_the_alias() {
    let with = |body: &str| {
        errors_across(&format!("import app::paint::{{Shade as Tone}};\nfn f(t: Tone) -> Int {{ {body} }}"))
    };
    assert_eq!(
        with("match t { Tone::Light(_) => 1 }"),
        ["this `match` is not exhaustive: pattern `Tone::Dark` not covered"],
    );
    let bare = with("match t { Dark => 1 }");
    assert!(bare.iter().any(|e| e.contains("Write `Tone::Dark`")), "{bare:?}");
    let declared = with("match t { Shade::Dark => 1, _ => 2 }");
    assert!(declared.iter().any(|e| e.contains("`Shade` is not in scope here")), "{declared:?}");
}
