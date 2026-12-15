//! What an import brings with it.
//!
//! A `TypeMap` is per file, and what one file knows about another's
//! declarations is exactly what `import_types` copies across. Getting that set
//! wrong does not fail loudly — it produces a program that type checks in the
//! module that declared something and not in the module that uses it, under a
//! diagnostic about the wrong thing entirely. Both of these were found that
//! way.

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

/// The diagnostics of `main`, with `library` alongside it in the same program.
fn errors_in_user(library: &str, user: &str) -> Vec<String> {
    let db = KhoraDatabase::new();
    let library = SourceFile::new(&db, "library.kh".into(), library.to_string());
    let user = SourceFile::new(&db, "user.kh".into(), user.to_string());
    SourceRoot::new(&db, vec![library, user]);
    khora_types::diagnostics(&db, user).iter().map(|e| e.message.clone()).collect()
}

const LIBRARY: &str = "module library;\n\
                       pub trait Eq { fn eq(self, other: Self) -> Bool; }\n\
                       pub type Point = { pub x: Int };\n\
                       impl Eq for Point { fn eq(self, other: Point) -> Bool { self.x == other.x } }\n";

/// An impl written beside its type is visible wherever that type is.
///
/// It used to arrive only with its *trait*, so `impl Eq for Point` written in
/// the module declaring `Point` was invisible to a file importing `Point` —
/// even with `Eq` already in scope there, which is the ordinary shape of a
/// program. It made a derived impl useless outside the module it came from.
#[test]
fn an_impl_travels_with_its_type() {
    let found = errors_in_user(
        LIBRARY,
        "module user;\n\
         import library::{Point};\n\
         pub fn same(a: Point, b: Point) -> Bool { Point::eq(a, b) }\n",
    );
    assert!(found.is_empty(), "the type was imported and its impl was not: {found:?}");
}

/// It still travels with its trait, which is how it always arrived.
#[test]
fn an_impl_travels_with_its_trait() {
    let found = errors_in_user(
        LIBRARY,
        "module user;\n\
         import library::{Eq};\n\
         pub fn same<T: Eq>(a: T, b: T) -> Bool { a.eq(b) }\n",
    );
    assert!(found.is_empty(), "the trait was imported and its impls were not: {found:?}");
}

/// Arriving from both sides at once is still one impl.
///
/// Each side copied one in, and the coherence check then reported that the
/// trait was already implemented for the type — by itself.
#[test]
fn an_impl_imported_from_both_sides_is_not_a_duplicate() {
    let found = errors_in_user(
        LIBRARY,
        "module user;\n\
         import library::{Eq, Point};\n\
         pub fn same(a: Point, b: Point) -> Bool { Point::eq(a, b) }\n",
    );
    assert!(found.is_empty(), "one impl reached here twice and was called two: {found:?}");
}

/// A type name is written into a signature whether or not the file imported
/// it, because reading the syntax does not check that anything answers to the
/// name. Its *fields* arrive only with the import — so the annotation was
/// accepted and the field read then reported that the type has no such field,
/// which is a sentence about the wrong thing.
#[test]
fn a_field_of_an_unimported_type_says_the_type_is_missing() {
    let found = errors_in_user(
        LIBRARY,
        "module user;\n\
         pub fn get(p: Point) -> Int { p.x }\n",
    );
    assert!(
        found.iter().any(|e| e.contains("`Point` is not in scope here")),
        "expected the message to name the real problem, got {found:?}"
    );
}

/// And with the import, the same read is fine.
#[test]
fn a_field_of_an_imported_type_reads() {
    let found = errors_in_user(
        LIBRARY,
        "module user;\n\
         import library::{Point};\n\
         pub fn get(p: Point) -> Int { p.x }\n",
    );
    assert!(found.is_empty(), "expected no errors, got {found:?}");
}

// --- shareability is a fact about a type, not about the importer -------------

/// Three modules, because two are not enough to show the bug: `deep` declares
/// the type, `middle` holds one in a field, and `user` asks whether `middle`'s
/// type may cross into a fiber.
fn errors_in_three(deep: &str, middle: &str, user: &str) -> Vec<String> {
    let db = KhoraDatabase::new();
    let deep = SourceFile::new(&db, "deep.kh".into(), deep.to_string());
    let middle = SourceFile::new(&db, "middle.kh".into(), middle.to_string());
    let user = SourceFile::new(&db, "user.kh".into(), user.to_string());
    SourceRoot::new(&db, vec![deep, middle, user]);
    khora_types::diagnostics(&db, user).iter().map(|e| e.message.clone()).collect()
}

const DEEP: &str = "module deep;\n\
                    pub type Amount = { units: Int };\n";

const MIDDLE: &str = "module middle;\n\
                      import deep::{Amount};\n\
                      pub type Cell = | Nothing | Money(Amount);\n\
                      pub type Holder = { cells: List<Cell> };\n\
                      pub type List<A> = | Nil | Cons(head: A, tail: List<A>);\n";

/// **The bug this exists for.** Whether two fibers may hold a `Cell` is a fact
/// about `Cell`. It was answered by looking inside, and the looking stopped at
/// the edge of what the *importing* file happened to name — so a file that
/// imported `Cell` without also importing `Amount` was told `Cell` could not
/// be shared, and one that imported both was told it could. Same type, same
/// question, two answers, decided by an unrelated line at the top of the file.
///
/// Found by `packages/postgres`: `std::db`'s `Cell` holds a `Decimal`, and a
/// `Channel<Cell>` was refused in every file that did not also import
/// `std::decimal`.
#[test]
fn a_types_shareability_does_not_depend_on_what_the_importer_imported() {
    let user = "module user;\n\
                pub trait Share {}\n\
                import middle::{Cell};\n\
                fn takes<A: Share>(value: A) -> () { }\n\
                fn use_it(c: Cell) -> () { takes(c) }\n";
    let found = errors_in_three(DEEP, MIDDLE, user);
    assert!(found.is_empty(), "a `Cell` is shareable whoever is asking: {found:?}");
}

/// The same, one level deeper and through a generic: `Holder` holds a
/// `List<Cell>`, so answering needs `List`'s *parameter names* as well as its
/// body — without them the substitution was empty, `A` stayed a type the
/// caller chooses, and a list of anything was unshareable.
#[test]
fn shareability_reaches_through_a_generic_the_importer_never_named() {
    let user = "module user;\n\
                pub trait Share {}\n\
                import middle::{Holder};\n\
                fn takes<A: Share>(value: A) -> () { }\n\
                fn use_it(h: Holder) -> () { takes(h) }\n";
    let found = errors_in_three(DEEP, MIDDLE, user);
    assert!(found.is_empty(), "a `Holder` is shareable whoever is asking: {found:?}");
}

/// The widening must not make an unshareable type shareable. A `mut` field is
/// still a race however far away it is written.
#[test]
fn a_mutable_field_two_modules_away_still_refuses() {
    let deep = "module deep;\n\
                pub type Counter = { mut n: Int };\n";
    let middle = "module middle;\n\
                  import deep::{Counter};\n\
                  pub type Wrapper = { inner: Counter };\n";
    let user = "module user;\n\
                pub trait Share {}\n\
                import middle::{Wrapper};\n\
                fn takes<A: Share>(value: A) -> () { }\n\
                fn use_it(w: Wrapper) -> () { takes(w) }\n";
    let found = errors_in_three(deep, middle, user);
    assert!(
        found.iter().any(|e| e.contains("does not implement `Share`")),
        "a `mut` field two modules away is still a race: {found:?}"
    );
}

/// And the names that came along for the ride are **not in scope**. Carrying
/// bodies for the shareability walk must not quietly widen what a file can
/// name, or a record literal could infer as a type the file cannot write.
#[test]
fn a_reachable_type_is_visible_to_the_checker_and_not_to_the_program() {
    let user = "module user;\n\
                pub trait Share {}\n\
                import middle::{Cell};\n\
                fn make() -> Amount { { units: 1 } }\n";
    let found = errors_in_three(DEEP, MIDDLE, user);
    assert!(
        !found.is_empty(),
        "`Amount` was never imported, so naming it should still fail: {found:?}"
    );
}

/// Four modules, because three only reach one hop. `far` declares the type,
/// `deep` holds one, `middle` holds one of *those*, and `user` asks.
fn errors_in_four(far: &str, deep: &str, middle: &str, user: &str) -> Vec<String> {
    let db = KhoraDatabase::new();
    let far = SourceFile::new(&db, "far.kh".into(), far.to_string());
    let deep = SourceFile::new(&db, "deep.kh".into(), deep.to_string());
    let middle = SourceFile::new(&db, "middle.kh".into(), middle.to_string());
    let user = SourceFile::new(&db, "user.kh".into(), user.to_string());
    SourceRoot::new(&db, vec![far, deep, middle, user]);
    khora_types::diagnostics(&db, user).iter().map(|e| e.message.clone()).collect()
}

/// **The first fix was one hop deep.** Carrying a type's reachable bodies
/// across an import is only transitive if the search also looks at what the
/// *exporter* merely reached, rather than only at what it declared or imported
/// by name.
///
/// Found by `postgres::pool`: it imports `Request` from `postgres::db`, whose
/// `Reply` holds a `Row`, whose cells hold a `Decimal`. `Decimal` is one module
/// away from `db` and two from `pool`, so it sits in `db`'s reachable list and
/// not in its own declarations -- and the walk stopped there.
#[test]
fn shareability_reaches_further_than_one_module() {
    let far = "module far;\n\
               pub type Atom = { n: Int };\n";
    let deep = "module deep;\n\
                import far::{Atom};\n\
                pub type Inner = { atom: Atom };\n";
    let middle = "module middle;\n\
                  import deep::{Inner};\n\
                  pub type Outer = { inner: Inner };\n";
    let user = "module user;\n\
                pub trait Share {}\n\
                import middle::{Outer};\n\
                fn takes<A: Share>(value: A) -> () { }\n\
                fn use_it(o: Outer) -> () { takes(o) }\n";
    let found = errors_in_four(far, deep, middle, user);
    assert!(found.is_empty(), "three modules deep is still a fact about the type: {found:?}");
}

/// And still not shareable when it genuinely is not, three modules away.
#[test]
fn a_mutable_field_three_modules_away_still_refuses() {
    let far = "module far;\n\
               pub type Atom = { mut n: Int };\n";
    let deep = "module deep;\n\
                import far::{Atom};\n\
                pub type Inner = { atom: Atom };\n";
    let middle = "module middle;\n\
                  import deep::{Inner};\n\
                  pub type Outer = { inner: Inner };\n";
    let user = "module user;\n\
                pub trait Share {}\n\
                import middle::{Outer};\n\
                fn takes<A: Share>(value: A) -> () { }\n\
                fn use_it(o: Outer) -> () { takes(o) }\n";
    let found = errors_in_four(far, deep, middle, user);
    assert!(
        found.iter().any(|e| e.contains("does not implement `Share`")),
        "a `mut` field three modules away is still a race: {found:?}"
    );
}

/// **An opaque type's whole answer is its impl, and the impl has to travel.**
///
/// `Channel` is `pub type Channel<A>;` with `impl Share for Channel<A>`
/// beside it: there is no body to look inside, so the assertion *is* the
/// shareability. Reaching through a field found the bodies of everything
/// mentioned and stopped there, which left the opaque ones behind — a `Pool`
/// holding a channel was refused in a file that imported `Pool` but not
/// `Channel`, and accepted in one that imported both. The same "same type,
/// same question, two answers" this file already refuses, one shape further
/// along.
///
/// `Share` alone, and only for names actually reached: every other trait is
/// about resolving something the program wrote, and importing those would put
/// methods within reach of a file that cannot name the type they are on.
#[test]
fn an_opaque_types_share_impl_travels_with_a_type_that_holds_one() {
    let deep = "module deep;\n\
                pub trait Share {}\n\
                pub type Pipe<A>;\n\
                impl<A> Share for Pipe<A> {}\n";
    let middle = "module middle;\n\
                  import deep::{Pipe};\n\
                  pub type Plumbing = { pipe: Pipe<Int> };\n";
    let user = "module user;\n\
                pub trait Share {}\n\
                import middle::{Plumbing};\n\
                fn takes<A: Share>(value: A) -> () { }\n\
                fn use_it(p: Plumbing) -> () { takes(p) }\n";
    let found = errors_in_three(deep, middle, user);
    assert!(
        found.is_empty(),
        "`Plumbing` holds a `Pipe`, which says it is shareable: {found:?}"
    );
}

/// And an opaque type that says nothing is still refused, however it is
/// reached. The widening carries an assertion; it does not invent one.
#[test]
fn an_opaque_type_without_an_impl_is_still_refused_through_a_field() {
    let deep = "module deep;\n\
                pub trait Share {}\n\
                pub type Pipe<A>;\n";
    let middle = "module middle;\n\
                  import deep::{Pipe};\n\
                  pub type Plumbing = { pipe: Pipe<Int> };\n";
    let user = "module user;\n\
                pub trait Share {}\n\
                import middle::{Plumbing};\n\
                fn takes<A: Share>(value: A) -> () { }\n\
                fn use_it(p: Plumbing) -> () { takes(p) }\n";
    let found = errors_in_three(deep, middle, user);
    assert!(
        found.iter().any(|e| e.contains("does not implement `Share`")),
        "a type with no body and no assertion cannot be shared: {found:?}"
    );
}
/// A mismatch between two same-named types says which is which.
///
/// **`expected `Entry`, found `Entry`` is worse than saying nothing**: it tells
/// a reader the two are identical when being different is the whole problem.
/// `Type::qualified` existed for exactly this, with that sentence in its own
/// doc comment, and nothing called it — the same shape as errata 62, where an
/// impl was found by a bare head name.
///
/// Only when the short spelling collides. `expected `std::core::Option<Int>`,
/// found `std::core::Option<String>`` is noise in the ordinary case, where the
/// names already differ and the module is not what went wrong.
#[test]
fn a_mismatch_between_two_same_named_types_qualifies_both() {
    let found = errors_in_user(
        // `pub key`: building a `library::Entry` here is allowed only with
        // every field public, and the mismatch is what this test is about.
        "module library;\n\
         pub type Entry = { pub key: String };\n",
        "module user;\n\
         import library::{Entry as Theirs};\n\
         pub type Entry = { key: String };\n\
         fn take(entry: Entry) -> String { entry.key }\n\
         pub fn compare() -> String { let mine: Theirs = { key: \"a\" }; take(mine) }\n",
    );
    assert_eq!(found.len(), 1, "one mismatch: {found:?}");
    assert!(
        found[0].contains("expected `user::Entry`, found `library::Entry`"),
        "both sides named apart, with `::` and not `ModulePath`'s dots: {found:?}"
    );
}

/// **A record literal of an aliased type is checked against that type's
/// fields, private ones included.** With a namesake of its own beside the
/// alias, the literal was matched against the module's own `Entry`, so a
/// `library::Entry` whose field is private to `library` was built from
/// `user` with nothing said.
#[test]
fn a_literal_of_an_aliased_type_beside_a_namesake_is_checked_against_its_own_fields() {
    let found = errors_in_user(
        "module library;\n\
         pub type Entry = { key: String };\n",
        "module user;\n\
         import library::{Entry as Theirs};\n\
         pub type Entry = { key: String };\n\
         pub fn make() -> Theirs { let made: Theirs = { key: \"a\" }; made }\n",
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("cannot build `Entry` here: `key` is private to `library`"), "{found:?}");
}

/// And an ordinary mismatch is left alone.
#[test]
fn an_ordinary_mismatch_is_not_qualified() {
    let found = errors_in_user(
        "module library;\npub type Point = { pub x: Int };\n",
        "module user;\n\
         import library::{Point};\n\
         fn take(n: Int) -> Int { n }\n\
         pub fn main() -> Int { let p: Point = { x: 1 }; take(p) }\n",
    );
    assert_eq!(found.len(), 1, "one mismatch: {found:?}");
    assert!(
        found[0].contains("expected `Int`, found `Point`"),
        "the short names already differ, so they are what is shown: {found:?}"
    );
}

/// A `${..}` hole on a type the file never imported says the type is missing,
/// not that the type has no `Show`.
///
/// The old message was ``Decimal` has no `Show`, so it cannot go in a `${..}`
/// hole. Write `derive(Show)` on it, or `impl Show for Decimal`` — for a
/// `std::decimal` that writes `impl Show for Decimal` on the page. Both halves
/// were wrong: the property is false, and the remedy does not compile, because
/// the `impl` names a type that is not in scope either. The real fix,
/// `import std::decimal::{Decimal}`, went unmentioned.
///
/// This is the same split `why_no_field` has described for a field read since
/// its own version of the bug: the *name* arrives with `one`'s signature, the
/// *impls* arrive only with the import, and every question asked in between
/// gets a "no" that reads as a fact about the type.
#[test]
fn a_show_hole_on_an_unimported_type_names_the_import() {
    const SHOWABLE: &str = "module library;\n\
                            pub trait Show { fn show(self) -> String; }\n\
                            pub type Money = { cents: Int };\n\
                            impl Show for Money { fn show(self) -> String { \"m\" } }\n\
                            pub fn one() -> Money { { cents: 1 } }\n";

    let found = errors_in_user(
        SHOWABLE,
        "module user;\n\
         import library::{one};\n\
         pub fn f() -> String { \"${one()}\" }\n",
    );
    assert!(
        found.iter().any(|e| e.contains("`Money` is not in scope here")
            && e.contains("add it to an `import`")),
        "expected the import to be named, got {found:?}"
    );
    assert!(
        !found.iter().any(|e| e.contains("has no `Show`")),
        "still claiming the type has no `Show`: {found:?}"
    );

    // With the import it compiles, which is what makes the advice good.
    let imported = errors_in_user(
        SHOWABLE,
        "module user;\n\
         import library::{one, Money};\n\
         pub fn f() -> String { \"${one()}\" }\n",
    );
    assert!(imported.is_empty(), "expected no errors once imported, got {imported:?}");

    // And a type that really is in scope and really has no `Show` still gets
    // the message about `Show`, since that one is true.
    let genuine = errors_in_user(
        "module library;\npub type Money = { cents: Int };\npub fn one() -> Money { { cents: 1 } }\n",
        "module user;\n\
         import library::{one, Money};\n\
         pub fn f() -> String { \"${one()}\" }\n",
    );
    assert!(
        genuine.iter().any(|e| e.contains("`Money` has no `Show`")),
        "expected the `Show` message where it is true, got {genuine:?}"
    );
}

/// An impl reaches a file with its *type*, and the message says so instead of
/// denying the impl exists.
///
/// With `Iterator` and `Step` imported but the iterator type itself not,
/// `for item in numbers.iter()` reported ``TreeIter<Int>` does not implement
/// `Iterator`` about a type whose own module writes `impl Iterator for
/// TreeIter` on the page. The rule is real -- a type must be imported where
/// its impls are reached, exactly as it must be where its fields are -- and
/// the reader can act on it; the flat denial only sends them into the wrong
/// module.
///
/// Three modules, because two are not enough to reach it: an impl travels
/// with its trait as well as with its type, so the trait has to live
/// somewhere other than the impl -- which is the shape of the real case,
/// where `Iterator` is `std::core`'s and the impl is the package's.
#[test]
fn an_impl_on_an_unimported_type_names_the_import() {
    let db = KhoraDatabase::new();
    let traits = SourceFile::new(
        &db,
        "traits.kh".into(),
        "module traits;
pub trait Tick { fn tick(self) -> Int; }
".to_string(),
    );
    let library = SourceFile::new(
        &db,
        "library.kh".into(),
        "module library;
         import traits::{Tick};
         pub type Counter = { n: Int };
         impl Tick for Counter { fn tick(self) -> Int { self.n } }
         pub fn one() -> Counter { { n: 1 } }
"
            .to_string(),
    );
    let user = SourceFile::new(
        &db,
        "user.kh".into(),
        "module user;
         import traits::{Tick};
         import library::{one};
         pub fn go() -> Int { one().tick() }
"
            .to_string(),
    );
    SourceRoot::new(&db, vec![traits, library, user]);
    let found: Vec<String> =
        khora_types::diagnostics(&db, user).iter().map(|e| e.message.clone()).collect();

    assert_eq!(found.len(), 1, "one thing is wrong here: {found:?}");
    assert!(
        found[0].contains("`Counter` is not in scope here")
            && found[0].contains("nothing is known about its impls")
            && found[0].contains("import library::{Counter};"),
        "the import is the fix and the message should carry it: {found:?}"
    );
    assert!(
        !found[0].contains("does not implement `Tick`"),
        "it does implement it, and saying otherwise is false: {found:?}"
    );
}

/// A type that *is* in scope and genuinely lacks the impl keeps the plain
/// message -- that one is true, and it is the common case.
#[test]
fn a_type_in_scope_without_the_impl_is_still_told_so() {
    let found = errors_in_user(
        "module library;
         pub trait Tick { fn tick(self) -> Int; }
         pub type Counter = { n: Int };
         pub fn one() -> Counter { { n: 1 } }
",
        "module user;
         import library::{Tick, Counter, one};
         pub fn go() -> Int { one().tick() }
",
    );

    assert!(
        found.iter().any(|e| e.contains("`Counter` does not implement `Tick`")),
        "{found:?}"
    );
}
