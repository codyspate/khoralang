//! An impl keeps what its trait promises, and `check` says so before a build
//! can find out.
//!
//! **What these guard: a caller through a trait that is told nothing.** A call
//! is checked against the trait's signature, and the impl's body is what runs.
//! An impl that raised more passed `check` and `build`, and the program ended
//! with exit code 130 and nothing printed. One that asked more of a type
//! parameter, or left out a supertrait, passed `check` and failed the build
//! with a sentence about `std`.
//!
//! Each refusal is compared whole: it has to name the method, the trait and
//! what was not promised, and give the ways out. Each is beside the program
//! that has to go on compiling.

use std::path::{Path, PathBuf};

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("the std directory should exist").flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "kh")
            && khora_db::selected_for_target(&path, khora_db::host_target())
        {
            out.push(path);
        }
    }
}

/// Every message for `files`, compiled together with `std`.
fn said_of(files: &[(&str, &str)]) -> Vec<String> {
    let mut paths = Vec::new();
    sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("std"), &mut paths);
    paths.sort();
    let db = KhoraDatabase::new();
    let mut all: Vec<SourceFile> = paths
        .iter()
        .map(|p| SourceFile::new(&db, p.clone(), std::fs::read_to_string(p).expect("std should be readable")))
        .collect();
    let mine: Vec<SourceFile> =
        files.iter().map(|(path, text)| SourceFile::new(&db, PathBuf::from(path), (*text).to_string())).collect();
    all.extend(mine.iter().copied());
    SourceRoot::new(&db, all);
    mine.iter()
        .flat_map(|f| khora_types::diagnostics(&db, *f).iter().map(|e| e.message.clone()).collect::<Vec<_>>())
        .collect()
}

const SHARED: &str = "module m;
import std::core::{Eq, Iterator, Option, Share, Show, Step, print};

type Bad = | Bad;
type Worse = | Worse;
type Desk = { n: Int };
type Mute = { n: Int };
type Box<A> = { v: A };
effect Mail { post: Int -> Int }
effect Users { count: () -> Int }
";

/// `body`, after what every program here shares, says exactly `expected`.
#[track_caller]
fn says(body: &str, expected: &[&str]) {
    let found = said_of(&[("program.kh", &format!("{SHARED}{body}\n"))]);
    assert_eq!(found, expected, "{body}");
}

#[track_caller]
fn clean(body: &str) {
    says(body, &[]);
}

// --- what a method raises ----------------------------------------------------

/// **The program that ended with exit code 130 and nothing printed.**
#[test]
fn an_impl_raises_no_more_than_its_trait_declares() {
    says(
        "trait Say { fn say(self) -> String; }\n\
         impl Say for Desk { fn say(self) -> String raises Bad { raise Bad::Bad } }\n\
         fn through<T: Say>(x: T) -> String { x.say() }",
        &["`say` raises `Bad` here, but `Say` does not declare it, so a caller of `say` would not be told. Put it in \
           the `raises` of `say` in the trait, or handle it in this impl with `catch { .. }`"],
    );
}

/// Every failure the trait leaves out is named, and one it declares is not.
#[test]
fn each_failure_the_trait_leaves_out_is_named() {
    for of_impl in ["Worse", "Bad + Worse"] {
        says(
            &format!(
                "trait Say {{ fn say(self) -> String raises Bad; }}\n\
                 impl Say for Desk {{ fn say(self) -> String raises {of_impl} {{ raise Worse::Worse }} }}"
            ),
            &["`say` raises `Worse` here, but `Say` does not declare it, so a caller of `say` would not be told. Put \
               it in the `raises` of `say` in the trait, or handle it in this impl with `catch { .. }`"],
        );
    }
}

/// A trait of `std` is nobody's to change, so only one remedy is given. In an
/// interpolation, an operator and a loop, none of which writes a call.
#[test]
fn a_trait_of_std_is_answered_in_the_impl() {
    for (of, method, body) in [
        ("Show", "show", "impl Show for Desk { fn show(self) -> String raises Bad { raise Bad::Bad } }\nfn f(d: Desk) -> String { \"${d}\" }"),
        ("Eq", "eq", "impl Eq for Desk { fn eq(self, other: Desk) -> Bool raises Bad { raise Bad::Bad } }\nfn f(d: Desk) -> Bool { d == d }"),
        ("Iterator", "next", "impl Iterator for Desk { type Item = Int; type Effects = {}; fn next(self) -> Step<Desk, Int> raises Bad { raise Bad::Bad } }\nfn f(d: Desk) { for x in d { print(\"${x}\"); } }"),
    ] {
        says(
            body,
            &[&format!(
                "`{method}` raises `Bad` here, but `{of}` does not declare it, so a caller of `{method}` would not be \
                 told. `std::core` declares `{of}`, so handle it in this impl with `catch {{ .. }}`"
            )],
        );
    }
}

/// A derived impl calls the field's, and is not a second error about it.
#[test]
fn a_derived_impl_over_one_that_raises_is_one_error() {
    says(
        "impl Show for Desk { fn show(self) -> String raises Bad { raise Bad::Bad } }\n\
         derive(Show)\ntype Office = { desk: Desk };",
        &["`show` raises `Bad` here, but `Show` does not declare it, so a caller of `show` would not be told. \
           `std::core` declares `Show`, so handle it in this impl with `catch { .. }`"],
    );
}

/// A default body replaced by one that raises, and a function with no `self`.
#[test]
fn a_replaced_default_and_a_constructor_are_held_to_it_too() {
    for (method, body) in [
        ("say", "trait Say { fn say(self) -> Int { 1 } }\nimpl Say for Desk { fn say(self) -> Int raises Bad { raise Bad::Bad } }"),
        ("make", "trait Say { fn make() -> Self; }\nimpl Say for Desk { fn make() -> Desk raises Bad { raise Bad::Bad } }"),
    ] {
        says(
            body,
            &[&format!(
                "`{method}` raises `Bad` here, but `Say` does not declare it, so a caller of `{method}` would not be \
                 told. Put it in the `raises` of `{method}` in the trait, or handle it in this impl with `catch {{ .. }}`"
            )],
        );
    }
}

/// `Of<String>` is not the `Of<Int>` a caller's arms are for.
#[test]
fn a_failure_is_the_one_declared_type_arguments_included() {
    says(
        "type Of<A> = | Of(A);\n\
         trait Say { fn say(self) -> Int raises Of<Int>; }\n\
         impl Say for Desk { fn say(self) -> Int raises Of<String> { raise Of::Of(\"x\") } }",
        &["`say` raises `Of<String>` here, but `Say` does not declare it, so a caller of `say` would not be told. Put \
           it in the `raises` of `say` in the trait, or handle it in this impl with `catch { .. }`"],
    );
}

/// Two modules' `Bad` are two failures, and the message says which.
#[test]
fn a_failure_of_the_same_name_is_named_with_its_module() {
    let found = said_of(&[
        ("a.kh", "module a;\npub type Bad = | Bad;\npub trait Say { fn say(self) -> Int raises Bad; }\n"),
        ("m.kh", "module m;\nimport a::{Say};\ntype Bad = | Bad;\nimpl Say for Int { fn say(self) -> Int raises Bad { raise Bad::Bad } }\n"),
    ]);
    assert_eq!(
        found,
        ["`say` raises `m::Bad` here, but `Say` does not declare it, so a caller of `say` would not be told. Put it in \
          the `raises` of `say` in the trait, or handle it in this impl with `catch { .. }`"]
    );
}

/// Raising less, or nothing, keeps the promise. So does a failure the trait
/// leaves to the impl, by a parameter, an associated type or a row variable.
#[test]
fn an_impl_may_raise_less_and_what_the_trait_leaves_to_it() {
    clean(
        "trait Say { fn say(self) -> String raises Bad + Worse; }\n\
         impl Say for Desk { fn say(self) -> String { \"fine\" } }\n\
         impl Say for Int { fn say(self) -> String raises Worse { raise Worse::Worse } }\n\
         impl Say for Bool { fn say(self) -> String raises Worse + Bad { raise Bad::Bad } }",
    );
    clean(
        "trait By<E> { fn by(self, e: E) -> Int raises E; }\n\
         impl By<Bad> for Int { fn by(self, e: Bad) -> Int raises Bad { raise e } }\n\
         impl<E> By<E> for Desk { fn by(self, e: E) -> Int raises E { raise e } }\n\
         trait Own { type Err; fn own(self) -> Int raises Self::Err; }\n\
         impl Own for Int { type Err = Bad; fn own(self) -> Int raises Bad { raise Bad::Bad } }\n\
         impl Own for Bool { type Err = Bad; fn own(self) -> Int raises Self::Err { raise Bad::Bad } }\n\
         impl Own for Desk { type Err = { Bad: Bad }; fn own(self) -> Int raises Bad { raise Bad::Bad } }\n\
         trait Run { fn run<'er>(self, k: () -> Int raises 'er) -> Int raises 'er + Bad; }\n\
         impl Run for Int { fn run<'e>(self, k: () -> Int raises 'e) -> Int raises 'e { k()! } }\n\
         impl Run for Bool { fn run<'e>(self, k: () -> Int raises 'e) -> Int raises Bad + 'e { raise Bad::Bad } }",
    );
}

/// **A row variable is not any row variable.** The trait passes on what `k`
/// raises and needs; an impl that passes on `j`'s was taken for it.
#[test]
fn an_impl_passes_on_the_row_its_trait_does() {
    says(
        "trait Two { fn two<'a, 'b>(self, k: () -> Int raises 'a, j: () -> Int raises 'b) -> Int raises 'a; }\n\
         impl Two for Int { fn two<'a, 'b>(self, k: () -> Int raises 'a, j: () -> Int raises 'b) -> Int raises 'b { j()! } }",
        &["`two` raises `'b` here, but `Two` does not declare it, so a caller of `two` would not be told. Put it in \
           the `raises` of `two` in the trait, or handle it in this impl with `catch { .. }`"],
    );
    says(
        "trait Two { fn two<'a, 'b>(self, k: () -> Int with 'a, j: () -> Int with 'b) -> Int with 'a; }\n\
         impl Two for Int { fn two<'a, 'b>(self, k: () -> Int with 'a, j: () -> Int with 'b) -> Int with 'b { j() } }",
        &["`two` needs `'b` here, but `Two` does not declare it, so a caller of `two` would not be told. Put it in the \
           `with` row of `two` in the trait, or keep the capability in the value the method is called on"],
    );
}

// --- what a method asks of its type parameters -------------------------------

#[test]
fn an_impl_asks_no_more_of_a_type_parameter() {
    says(
        "trait Wrap { fn wrap<A>(self, a: A) -> String; }\n\
         impl Wrap for Desk { fn wrap<B: Show>(self, a: B) -> String { a.show() } }\n\
         fn through<T: Wrap, A>(x: T, a: A) -> String { x.wrap(a) }",
        &["`wrap` needs `B: Show` here, but `Wrap` does not declare it, so a caller of `wrap` would not be told. Put \
           the bound on `wrap` in the trait, or write this impl without it"],
    );
    // Less, a supertrait of what the trait asks, and the same in another name.
    clean(
        "trait Loud: Show { fn loud(self) -> String; }\n\
         trait Wrap { fn wrap<A: Loud>(self, a: A) -> String; }\n\
         impl Wrap for Desk { fn wrap<A: Show>(self, a: A) -> String { a.show() } }\n\
         impl Wrap for Int { fn wrap<A>(self, a: A) -> String { \"\" } }\n\
         impl Wrap for Bool { fn wrap<X: Loud>(self, a: X) -> String { a.loud() } }",
    );
}

/// **Matched by position, so one fewer shifted the rest**: the build compiled
/// the impl's `B` as the type the caller gave the trait's `A`.
#[test]
fn an_impl_has_the_type_parameters_its_trait_has() {
    says(
        "trait Two { fn two<A, B>(self, b: B) -> B; }\n\
         impl Two for Desk { fn two<B>(self, b: B) -> B { b } }",
        &["`two` has the type parameters `<A, B>` in `Two`, and the type parameters `<B>` in this impl. Write \
           `two<A, B>`, as the trait does"],
    );
    says(
        "trait One { fn one(self) -> Int; }\n\
         impl One for Desk { fn one<A: Show>(self) -> Int { 1 } }",
        &["`one` has no type parameters in `One`, and the type parameters `<A>` in this impl. Write `one` with none, \
           as the trait does"],
    );
    // One error, where every type that follows is in the wrong place.
    says(
        "trait Two { fn two<A, 'e>(self, a: A, k: () -> A raises 'e) -> A raises 'e; }\n\
         impl Two for Desk { fn two<'e, A>(self, a: A, k: () -> A raises 'e) -> A raises 'e { k()! } }",
        &["`two` has the type parameters `<A, 'e>` in `Two`, and the type parameters `<'e, A>` in this impl. Write \
           `two<A, 'e>`, as the trait does"],
    );
}

// --- what the trait asks of the type -----------------------------------------

/// `T: Loud` gives a function `Show`, so a `Loud` type with no `Show` reached
/// the build, which said that `Show::show` has no body.
#[test]
fn an_impl_has_its_supertraits() {
    let loud = "trait Loud: Show { fn loud(self) -> String; }\n";
    says(
        &format!("{loud}impl Loud for Mute {{ fn loud(self) -> String {{ \"\" }} }}"),
        &["`Loud` requires `Show`, and `Mute` does not implement it. Write `impl Show for Mute` as well"],
    );
    let boxed = "impl<A: Show> Show for Box<A> { fn show(self) -> String { self.v.show() } }\n";
    says(
        &format!("{loud}{boxed}impl<A> Loud for Box<A> {{ fn loud(self) -> String {{ \"\" }} }}"),
        &["`Loud` requires `Show`, and `Box<A>` does not implement it for every type this impl is for. Give this \
           impl's type parameters the bounds that the impl of `Show` has"],
    );
    clean(&format!(
        "{loud}{boxed}impl<A: Show> Loud for Box<A> {{ fn loud(self) -> String {{ self.show() }} }}\n\
         impl Loud for Int {{ fn loud(self) -> String {{ self.show() }} }}\n\
         trait Kept: Share {{ fn kept(self) -> Int; }}\nimpl Kept for Desk {{ fn kept(self) -> Int {{ 1 }} }}"
    ));
}

/// A `derive` is told about the `derive`, once.
#[test]
fn a_derive_without_its_supertrait_is_one_error() {
    let found = said_of(&[(
        "program.kh",
        "module m;\nimport std::core::{Ord, Ordering};\nderive(Ord)\ntype D = { n: Int };\n",
    )]);
    assert_eq!(
        found,
        ["`Ord` requires `Eq`, and `D` does not implement it. Add `Eq` to this `derive`, or write `impl Eq for D` by hand"]
    );
}

/// The impl of the supertrait need not be where this one is, nor its trait be
/// imported. A trait here with the supertrait's name does not answer for it.
#[test]
fn a_supertrait_may_be_implemented_in_another_module() {
    let found = said_of(&[
        ("a.kh", "module a;\npub trait Base { fn base(self) -> Int; }\nimpl Base for Int { fn base(self) -> Int { 1 } }\npub trait Over: Base { fn over(self) -> Int; }\n"),
        ("b.kh", "module b;\nimport a::{Over};\nimpl Over for Int { fn over(self) -> Int { 2 } }\n"),
        ("c.kh", "module c;\nimport a::{Over};\npub type C = { n: Int };\ntrait Base { fn other(self) -> Int; }\nimpl Base for C { fn other(self) -> Int { 1 } }\nimpl Over for C { fn over(self) -> Int { 2 } }\n"),
    ]);
    assert_eq!(found, ["`Over` requires `Base`, and `C` does not implement it. Write `impl Base for C` as well"]);
}

/// **A bound of the impl's gives its supertraits, through a trait this file
/// does not import**: `Tall` is a `Mid`, and `Mid` a `Show`.
#[test]
fn a_bound_gives_supertraits_nobody_imported_here() {
    let found = said_of(&[
        ("a.kh", "module a;\nimport std::core::{Show};\npub trait Loud: Show { fn loud(self) -> String; }\npub trait Mid: Show { fn mid(self) -> String; }\npub trait Tall: Mid { fn tall(self) -> String; }\npub trait Flat { fn flat(self) -> String; }\n"),
        ("c.kh", "module c;\nimport std::core::{Show};\npub type Box<A> = { v: A };\npub type Bag<A> = { v: A };\nimpl<A: Show> Show for Box<A> { fn show(self) -> String { self.v.show() } }\nimpl<A: Show> Show for Bag<A> { fn show(self) -> String { self.v.show() } }\n"),
        ("m.kh", "module m;\nimport a::{Flat, Loud, Tall};\nimport c::{Bag, Box};\nimpl<A: Tall> Loud for Box<A> { fn loud(self) -> String { \"\" } }\nimpl<A: Flat> Loud for Bag<A> { fn loud(self) -> String { \"\" } }\n"),
    ]);
    assert_eq!(
        found,
        ["`Loud` requires `Show`, and `Bag<A>` does not implement it for every type this impl is for. Give this impl's \
          type parameters the bounds that the impl of `Show` has"]
    );
}

/// The trait's file may have imported the supertrait under another name. The
/// message has the name it was declared under.
#[test]
fn a_supertrait_may_have_another_name_beside_the_trait() {
    let found = said_of(&[
        ("b.kh", "module b;\npub trait Base { fn base(self) -> Int; }\n"),
        ("a.kh", "module a;\nimport b::{Base as Ground};\npub trait Over: Ground { fn over(self) -> Int; }\nimpl Ground for Int { fn base(self) -> Int { 1 } }\n"),
        ("m.kh", "module m;\nimport a::{Over};\nimport b::{Base};\ntype C = { n: Int };\ntype D = { n: Int };\nimpl Base for C { fn base(self) -> Int { 1 } }\nimpl Over for C { fn over(self) -> Int { 2 } }\nimpl Over for Int { fn over(self) -> Int { 2 } }\nimpl Over for D { fn over(self) -> Int { 2 } }\n"),
    ]);
    assert_eq!(found, ["`Over` requires `Base`, and `D` does not implement it. Write `impl Base for D` as well"]);
}

/// A supertrait that is not there is the trait's mistake, said once.
#[test]
fn an_impl_is_not_blamed_for_a_supertrait_nobody_declares() {
    says(
        "trait Loud: Lost { fn loud(self) -> Int; }\nimpl Loud for Desk { fn loud(self) -> Int { 1 } }",
        &["cannot find type `Lost` in this scope; nothing declared or imported here goes by that name"],
    );
}

/// An associated type's bound has to hold for whatever the impl covers.
#[test]
fn an_associated_type_keeps_its_bound_for_every_type() {
    let holds = "trait Holds { type Held: Show; fn held(self) -> Self::Held; }\n";
    says(
        &format!("{holds}impl<A> Holds for Box<A> {{ type Held = Option<A>; fn held(self) -> Option<A> {{ Option::Some(self.v) }} }}"),
        &["`Option<A>` does not implement `Show`, which `Holds` requires of its `Held`"],
    );
    clean(&format!(
        "{holds}impl<A: Show> Holds for Box<A> {{ type Held = Option<A>; fn held(self) -> Option<A> {{ Option::Some(self.v) }} }}"
    ));
}

// --- which impl a call gets --------------------------------------------------

/// An impl's own bound on a parameter of the trait is asked of the call.
#[test]
fn a_bound_on_the_traits_parameter_is_asked() {
    let conv = "trait Conv<A> { fn conv(self, a: A) -> String; }\n\
                impl<A: Show> Conv<A> for Int { fn conv(self, a: A) -> String { a.show() } }\n";
    says(
        &format!("{conv}fn f(m: Mute) -> String {{ 1.conv(m) }}"),
        &["`Int` does not implement `Conv<Mute>`, which `Conv::conv` requires"],
    );
    says(
        &format!("{conv}fn g<T: Conv<Mute>>(t: T, m: Mute) -> String {{ t.conv(m) }}\nfn f(m: Mute) -> String {{ g(1, m) }}"),
        &["`Int` does not implement `Conv<Mute>`, which `g` requires"],
    );
    clean(&format!(
        "{conv}fn g<T: Conv<Bool>>(t: T) -> String {{ t.conv(true) }}\nfn f() -> String {{ g(1) + 1.conv(\"s\") }}"
    ));
}

/// The same bound under another type, in the trait's argument or in the type
/// the impl is for. Read one level deep, it was asked of nothing.
#[test]
fn a_bound_is_asked_at_any_depth() {
    let conv = "trait Conv<A> { fn conv(self, a: A) -> String; }\n\
                impl<A: Show> Conv<Option<A>> for Int { fn conv(self, a: Option<A>) -> String { a.show() } }\n\
                trait Say { fn say(self) -> String; }\n\
                impl<A: Show> Say for Box<Option<A>> { fn say(self) -> String { self.v.show() } }\n";
    says(
        &format!("{conv}fn f(m: Option<Mute>) -> String {{ 1.conv(m) }}"),
        &["`Int` does not implement `Conv<Option<Mute>>`, which `Conv::conv` requires"],
    );
    says(
        &format!("{conv}fn f(b: Box<Option<Mute>>) -> String {{ b.say() }}"),
        &["`Box<Option<Mute>>` does not implement `Say`, which `Say::say` requires"],
    );
    clean(&format!("{conv}fn f(b: Box<Option<Int>>) -> String {{ b.say() + 1.conv(Option::Some(true)) }}"));
}

/// **An impl's parameter stands for one type.** `A` was matched against the
/// receiver and against the trait's argument separately, so a `Box<Int>` had
/// a `Got<String>`: the program read the `Int` as a `String` and died.
#[test]
fn an_impls_parameter_stands_for_one_type() {
    let got = "trait Got<A> { fn got(self) -> A; }\nimpl<A> Got<A> for Box<A> { fn got(self) -> A { self.v } }\n";
    says(
        &format!("{got}fn f(b: Box<Int>) -> String {{ b.got() }}"),
        &["`Box<Int>` does not implement `Got<String>`, which `Got::got` requires"],
    );
    says(
        &format!("{got}fn g<T: Got<String>>(t: T) -> String {{ t.got() }}\nfn f(b: Box<Int>) -> String {{ g(b) }}"),
        &["`Box<Int>` does not implement `Got<String>`, which `g` requires"],
    );
    clean(&format!(
        "{got}fn g<T: Got<Int>>(t: T) -> Int {{ t.got() }}\nfn h<B>(b: Box<B>) -> B {{ b.got() }}\n\
         fn f(b: Box<Int>) -> Int {{ let n = b.got(); n + g(b) + h(b) }}"
    ));
}

/// An impl for `Box<Int>` is not one for every `Box`.
#[test]
fn an_impl_for_one_type_answers_for_that_one() {
    let say = "trait Say { fn say(self) -> Int; }\nimpl Say for Box<Int> { fn say(self) -> Int { self.v } }\n\
               fn go<T: Say>(t: T) -> Int { t.say() }\n";
    says(
        &format!("{say}fn f(b: Box<String>) -> Int {{ go(b) }}"),
        &["`Box<String>` does not implement `Say`, which `go` requires"],
    );
    clean(&format!("{say}fn f(b: Box<Int>) -> Int {{ go(b) + b.say() }}"));
}

/// `Share` is answered by looking at the type. An impl that asks it of its
/// parameter was refused at every plain record.
#[test]
fn an_impl_may_ask_its_parameter_for_share() {
    let kept = "trait Kept { fn kept(self) -> Int; }\nimpl<A: Share> Kept for Box<A> { fn kept(self) -> Int { 1 } }\n\
                type Pen = { mut n: Int };\n";
    clean(&format!("{kept}fn f(b: Box<Desk>) -> Int {{ b.kept() }}"));
    says(
        &format!("{kept}fn f(b: Box<Pen>) -> Int {{ b.kept() }}"),
        &["`Box<Pen>` does not implement `Kept`, which `Kept::kept` requires"],
    );
}

/// A result wanted at an argument nothing implements passed `check`.
#[test]
fn a_call_gets_only_what_was_implemented() {
    let made = "trait Made<A> { fn made(self) -> A; }\nimpl Made<String> for Int { fn made(self) -> String { \"\" } }\n";
    says(
        &format!("{made}fn f() -> Bool {{ 1.made() }}"),
        &["`Int` does not implement `Made<Bool>`, which `Made::made` requires"],
    );
    says(
        &format!("{made}fn f<T: Made<String>>(t: T) -> Bool {{ t.made() }}"),
        &["`T` does not implement `Made<Bool>`, which `Made::made` requires"],
    );
    clean(&format!(
        "{made}impl<A> Made<Option<A>> for Box<A> {{ fn made(self) -> Option<A> {{ Option::Some(self.v) }} }}\n\
         fn f<T: Made<String>>(t: T, b: Box<Int>) -> Option<Int> {{ let _s: String = t.made(); b.made() }}"
    ));
}

/// A method with no body, reached only through a bound.
#[test]
fn a_method_of_an_impl_has_a_body() {
    says(
        "trait Say { fn say(self) -> Int; }\n\
         impl Say for Desk { fn say(self) -> Int; }\n\
         fn through<T: Say>(x: T) -> Int { x.say() }\n\
         fn f(d: Desk) -> Int { through(d) }",
        &["`Desk::say` has no body, so this impl does not give `Desk` what `Say` promises. Give it one"],
    );
}

// --- effects -----------------------------------------------------------------

/// The same promise, made by an effect and kept by its handler.
#[test]
fn a_handler_does_no_more_than_its_effect_declares() {
    says(
        "fn f() -> Int { with { users: handler for Users { count: fn () => raise Bad::Bad } } { 1 } }",
        &["field `count`: `Bad` is not accounted for here"],
    );
    says(
        "fn need() -> Int with { mail: Mail } { mail.post(1) }\n\
         fn f() -> Int { with { users: handler for Users { count: fn () => need() } } { 1 } }",
        &["field `count`: `mail: Mail` is required here but not provided. Add `with { mail: Mail }` to `f`, after its \
           return type"],
    );
}

// --- a `row` in a row --------------------------------------------------------

/// `{ Deps | users: Users }` puts what `Deps` lists in scope, before or after
/// the bar, in a trait, a closure's type and a `let`.
#[test]
fn a_row_named_in_a_row_is_spliced() {
    clean(
        "row Deps = { mail: Mail };\nrow More = { users: Users };\n\
         fn a() -> Int with { Deps | users: Users } { mail.post(users.count()) }\n\
         fn b() -> Int with { users: Users | Deps } { mail.post(users.count()) }\n\
         fn c() -> Int with { Deps | More } { mail.post(users.count()) }\n\
         fn d() -> Int with { Deps } { mail.post(1) }\n\
         fn e<'r>(k: () -> Int with 'r) -> Int with { 'r | Deps } { mail.post(k()) }\n\
         fn g(k: () -> Int with { Deps | users: Users }) -> Int with { mail: Mail, users: Users } { k() }\n\
         fn all() -> Int with { mail: Mail, users: Users } { let k: () -> Int with { Deps | More } = a; a() + b() + c() + d() + e(fn () => 1) + g(a) + k() }\n\
         trait Do { fn go(self) -> Int with { Deps | users: Users }; }\n\
         impl Do for Int { fn go(self) -> Int with { mail: Mail, users: Users } { mail.post(users.count()) } }\n\
         impl Do for Bool { fn go(self) -> Int with { Deps | users: Users } { mail.post(users.count()) } }\n\
         fn same() -> Int with { Deps | mail: Mail } { mail.post(1) }",
    );
}

/// From another module, under another name.
#[test]
fn an_imported_row_is_spliced() {
    let found = said_of(&[
        ("a.kh", "module a;\npub effect Mail { post: Int -> Int }\npub row Deps = { mail: Mail };\n"),
        ("b.kh", "module b;\nimport a::{Deps as Needs, Mail};\neffect Users { count: () -> Int }\nfn f() -> Int with { Needs | users: Users } { mail.post(users.count()) }\n"),
    ]);
    assert_eq!(found, Vec::<String>::new());
}

#[test]
fn what_is_not_a_row_is_refused_in_one() {
    says(
        "fn f() -> Int with { Mail | users: Users } { users.count() }",
        &["`Mail` is an effect, not a row: a capability is asked for under a label. Write `mail: Mail`"],
    );
    says(
        "fn f() -> Int with { Desk | users: Users } { users.count() }",
        &["`Desk` is a type, not a row, so it names no capabilities. Write each one as `label: Effect`, or name a `row`"],
    );
    says(
        "row Deps = { mail: Mail };\nfn f() -> Int with { Deps | mail: Users } { mail.count() }",
        &["this row has `mail` twice, as `Mail` from `Deps` and as `Users`. Give one of them another label"],
    );
    says(
        "row Deps = { mail: Mail };\nrow All = { Deps | users: Users };\nfn f() -> Int with All { users.count() }",
        &["a `row` lists its capabilities one by one and cannot include another. Write out what `Deps` has, or name \
           both rows where they are needed, as `with { All | Deps }`"],
    );
}

/// The second was dropped, so a caller was never told of what it stood for.
#[test]
fn a_row_has_one_open_end() {
    says(
        "fn f<'a, 'b>(j: () -> Int with 'a, k: () -> Int with 'b) -> Int with { 'a | 'b | mail: Mail } { mail.post(j()) }",
        &["a row has one open end, and this one has `'a` and `'b`. Keep one of them"],
    );
    says(
        "trait Run { type Needs; fn run<'a>(self, j: () -> Int with 'a) -> Int with { 'a | Self::Needs }; }",
        &["a row has one open end, and this one has `'a` and `Self::Needs`. Keep one of them"],
    );
}
