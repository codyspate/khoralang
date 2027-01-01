//! A bound is a question about the type, whatever the file has imported.
//!
//! An impl reaches a file with its trait or with its type. A call to
//! `json_text(at)` asks whether `at`'s type is `Encode`, and the answer used to
//! be whichever of those two the file had named: with neither, nothing was
//! asked, and a type with no codec at all passed `khora check` and failed the
//! build inside `std`; with the trait alone, a type whose module derives
//! `Encode` was refused as not implementing it, so importing one more name
//! broke a program that worked.
//!
//! One impl of a trait for a type is the rule across a whole program, so there
//! is one answer, and these pin that the import list does not change it.

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

/// Every diagnostic in the last of `modules`, compiled with the others.
fn said(modules: &[&str]) -> Vec<String> {
    let db = KhoraDatabase::new();
    let files: Vec<SourceFile> = modules
        .iter()
        .enumerate()
        .map(|(i, text)| SourceFile::new(&db, format!("m{i}.kh").into(), text.to_string()))
        .collect();
    let last = *files.last().expect("a module");
    SourceRoot::new(&db, files);
    khora_types::diagnostics(&db, last).iter().map(|e| e.message.clone()).collect()
}

/// The trait, its impl for a box, and what asks for it.
const CODEC: &str = "module codec;
pub trait Encode { fn encode(self) -> Int; }
pub type Box<A> = { pub held: A };
impl<A: Encode> Encode for Box<A> { fn encode(self) -> Int { Encode::encode(self.held) } }
pub fn text<A: Encode>(a: A) -> Int { Encode::encode(a) }
pub fn boxed<A>(a: A) -> Box<A> { { held: a } }
";

/// `Point` has a codec and `Bare` has none.
const SHAPES: &str = "module shapes;
import codec::{Encode};
pub type Point = { pub x: Int };
impl Encode for Point { fn encode(self) -> Int { self.x } }
pub type Bare = { pub x: Int };
pub fn point() -> Point { { x: 1 } }
pub fn bare() -> Bare { { x: 1 } }
";

/// `f` calls `call` with these names of `codec`'s imported, and neither type.
fn calling(names: &str, call: &str) -> Vec<String> {
    let main = format!(
        "module main;
import codec::{{{names}}};
import shapes::{{bare, point}};
fn keep() -> () {{ let _p = point(); let _b = bare(); }}
fn f() -> Int {{ {call} }}
"
    );
    said(&[CODEC, SHAPES, &main])
}

/// The reported program, and the same one before the import was added.
#[test]
fn importing_the_trait_does_not_break_a_call_that_needs_it() {
    for names in ["text", "Encode, text"] {
        let found = calling(names, "text(point())");
        assert!(found.is_empty(), "`Point` has a codec, with {names} imported: {found:#?}");
    }
    let found = calling("Encode", "Encode::encode(point())");
    assert!(found.is_empty(), "the same bound, on the trait's own function: {found:#?}");
}

/// **The other half**: with the trait not imported, nothing was asked, and the
/// build said that `Encode::encode` has no body.
#[test]
fn a_type_without_the_impl_is_refused_whatever_is_imported() {
    for names in ["text", "Encode, text"] {
        let found = calling(names, "text(bare())");
        assert_eq!(
            found,
            ["`Bare` does not implement `Encode`, which `text` requires"],
            "with {names} imported"
        );
    }
}

/// An impl's own bounds are asked the same way.
#[test]
fn a_type_inside_a_generic_is_asked_about_too() {
    for names in ["boxed, text", "Encode, boxed, text"] {
        let found = calling(names, "text(boxed(point()))");
        assert!(found.is_empty(), "with {names} imported: {found:#?}");
        let found = calling(names, "text(boxed(bare()))");
        assert_eq!(
            found,
            ["`Box<Bare>` does not implement `Encode`, which `text` requires"],
            "with {names} imported"
        );
    }
}

/// A type parameter has the traits its bounds promise, and one of them may
/// require the wanted trait without this file having imported either.
#[test]
fn a_type_parameter_answers_with_its_bounds() {
    let wire = "module wire;
import codec::{Encode};
pub trait Mid: Encode { fn mid(self) -> Int; }
pub trait Wire: Mid { fn wire(self) -> Int; }
";
    let with = |bound: &str| {
        let main = format!(
            "module main;
import codec::{{text}};
import wire::{{Wire}};
fn f<A{bound}>(a: A) -> Int {{ text(a) }}
"
        );
        said(&[CODEC, wire, &main])
    };
    assert!(with(": Wire").is_empty(), "`Wire` requires `Mid`, which requires `Encode`: {:#?}", with(": Wire"));
    assert_eq!(with(""), ["`A` does not implement `Encode`, which `text` requires"]);
}

/// A projection answers with what its trait declares for it, inside another
/// type as it does alone. With nothing imported this call was let through, and
/// built, before the whole program was asked.
#[test]
fn an_associated_type_inside_a_generic_answers_with_its_bounds() {
    let walk = |bound: &str| {
        format!(
            "module walk;
import codec::{{Encode}};
pub trait Wire: Encode {{ fn wire(self) -> Int; }}
pub trait Walk {{ type Item{bound}; fn step(self) -> Self::Item; }}
"
        )
    };
    let asked = |bound: &str, names: &str| {
        let main = format!(
            "module main;
import codec::{{{names}}};
import walk::{{Walk}};
fn f<I: Walk>(i: I) -> Int {{ text(boxed(Walk::step(i))) }}
"
        );
        said(&[CODEC, &walk(bound), &main])
    };
    for names in ["boxed, text", "Box, boxed, text", "Encode, boxed, text"] {
        for bound in [": Encode", ": Wire"] {
            let found = asked(bound, names);
            assert!(found.is_empty(), "`Item{bound}`, with {names} imported: {found:#?}");
        }
        assert_eq!(
            asked("", names),
            ["`Box<I::Item>` does not implement `Encode`, which `text` requires"],
            "with {names} imported"
        );
    }
}

/// **A signature that uses what the impl says a type is needs the import**:
/// `I::Item` is read off the impls this file holds. Saying so is the message;
/// that the type does not implement the trait was false.
#[test]
fn an_associated_type_in_the_signature_names_the_import() {
    let walk = "module walk;
pub trait Walk { type Item; fn step(self) -> Self::Item; }
pub fn first<I: Walk>(i: I) -> I::Item { Walk::step(i) }
pub fn count<I: Walk>(i: I) -> Int { 1 }
";
    let deck = "module deck;
import walk::{Walk};
pub type Deck = { pub top: Int };
impl Walk for Deck { type Item = Int; fn step(self) -> Int { self.top } }
pub fn deck() -> Deck { { top: 1 } }
";
    let main = |call: &str| {
        format!("module main;\nimport walk::{{Walk, count, first}};\nimport deck::{{deck}};\nfn f() -> Int {{ {call} }}\n")
    };
    let found = said(&[walk, deck, &main("count(deck())")]);
    assert!(found.is_empty(), "nothing here needs to know what `Item` is: {found:#?}");
    let found = said(&[walk, deck, &main("first(deck())")]);
    assert!(
        found.iter().any(|m| m.contains("`Deck` is not in scope here") && m.contains("import deck::{Deck};")),
        "{found:#?}"
    );
    assert!(!found.iter().any(|m| m.contains("does not implement")), "it does implement it: {found:#?}");
}

/// **A type of the file's own by the same name is another type.** Reading a
/// field of the imported function's `Health` was judged against the file's
/// own, and said that `Health` has no such field.
#[test]
fn a_field_of_an_unimported_namesake_says_whose_type_it_is() {
    let pool = "module pool;
pub type Health = { pub live: Int };
pub fn health() -> Health { { live: 1 } }
";
    let found = said(&[
        pool,
        "module main;
import pool::{health};
type Health = { pub dead: Int };
fn mine() -> Health { { dead: 1 } }
fn f() -> Int { health().live + mine().dead }
",
    ]);
    assert_eq!(
        found,
        ["`pool::Health` is not in scope here, so nothing is known about its fields: `Health` here is another \
          type. Import it under a second name, as `import pool::{Health as PoolHealth};`"]
    );
    // And under that second name, it reads.
    let found = said(&[
        pool,
        "module main;
import pool::{Health as PoolHealth, health};
type Health = { pub dead: Int };
fn mine() -> Health { { dead: 1 } }
fn f() -> Int { health().live + mine().dead }
",
    ]);
    assert!(found.is_empty(), "{found:#?}");
}

/// The same advice wherever a type has to be imported and its name is taken:
/// a `${..}` hole, `==` and a method of a trait. "Add it to an `import`" is
/// refused there, as two types under one name.
#[test]
fn an_unimported_namesake_is_imported_under_a_second_name_everywhere() {
    let pool = "module pool;
import std::core::{Eq, Show};
pub type Health = { pub live: Int };
impl Show for Health { fn show(self) -> String { \"up\" } }
impl Eq for Health { fn eq(self, other: Health) -> Bool { true } }
pub fn health() -> Health { { live: 1 } }
";
    let core = "module std::core;
pub trait Show { fn show(self) -> String; }
pub trait Eq { fn eq(self, other: Self) -> Bool; }
";
    for (answer, body) in [
        ("String", "\"${health()}\""),
        ("Bool", "health() == health()"),
        ("String", "health().show()"),
    ] {
        let main = format!(
            "module main;
import std::core::{{Eq, Show}};
import pool::{{health}};
pub type Health = {{ pub dead: Int }};
fn f() -> {answer} {{ {body} }}
"
        );
        let found = said(&[core, pool, &main]);
        assert_eq!(found.len(), 1, "{body}: {found:#?}");
        assert!(
            found[0].contains("`pool::Health` is not in scope here")
                && found[0].ends_with("as `import pool::{Health as PoolHealth};`"),
            "{body}: {found:#?}"
        );
    }
}
