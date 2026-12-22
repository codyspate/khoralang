//! Generic functions and generic types.

use khora_db::{Db, KhoraDatabase, SourceFile};
use khora_types::check_file;

fn errors(db: &dyn Db, text: &str) -> Vec<String> {
    let file = SourceFile::new(db, "a.kh".into(), text.to_string());
    check_file(db, file).iter().map(|e| e.message.clone()).collect()
}

fn assert_clean(text: &str) {
    let db = KhoraDatabase::new();
    let found = errors(&db, text);
    assert!(found.is_empty(), "expected no type errors, got {found:?}\n{text}");
}

fn assert_reports(text: &str, needle: &str) {
    let db = KhoraDatabase::new();
    let found = errors(&db, text);
    assert!(
        found.iter().any(|e| e.contains(needle)),
        "expected an error containing {needle:?}, got {found:?}\n{text}"
    );
}

const OPTION: &str = "module m;\npub type Option<A> = | Some(value: A) | None;\n";

#[test]
fn the_identity_function_checks() {
    assert_clean("module m;\nfn id<A>(x: A) -> A { x }\n");
}

/// The body of a generic function does not get to decide what its caller's
/// type argument is. Without rigid parameters this would be accepted, and the
/// checker would be unsound.
#[test]
fn a_generic_body_cannot_assume_a_concrete_type() {
    assert_reports(
        "module m;\nfn f<A>(x: A) -> Int { x }\n",
        "the caller chooses",
    );
    assert_reports(
        "module m;\nfn f<A>(x: A) -> A { x + 1 }\n",
        "the caller chooses",
    );
}

#[test]
fn two_type_parameters_stay_distinct() {
    assert_clean("module m;\nfn first<A, B>(a: A, b: B) -> A { a }\n");
    assert_reports("module m;\nfn wrong<A, B>(a: A, b: B) -> A { b }\n", "the caller chooses");
}

/// Each call site is instantiated separately, so two unrelated calls do not
/// constrain one another.
#[test]
fn one_generic_function_serves_several_types() {
    assert_clean(
        "module m;\n\
         fn id<A>(x: A) -> A { x }\n\
         fn use_int() -> Int { id(1) }\n\
         fn use_bool() -> Bool { id(true) }\n",
    );
}

#[test]
fn a_call_result_is_the_instantiated_return_type() {
    assert_reports(
        "module m;\nfn id<A>(x: A) -> A { x }\nfn f() -> Bool { id(1) }\n",
        // `A` is `Bool` from the return type before the argument is looked
        // at, so the `1` is what disagrees.
        "this argument: expected `Bool`, found `Int`",
    );
}

#[test]
fn a_generic_type_takes_its_argument_from_the_constructor() {
    assert_clean(&format!("{OPTION}fn f() -> Option<Int> {{ Option::Some(1) }}\n"));
    assert_reports(
        &format!("{OPTION}fn f() -> Option<Int> {{ Option::Some(true) }}\n"),
        "this argument: expected `Int`, found `Bool`",
    );
}

#[test]
fn a_nullary_constructor_is_generic_in_its_parameter() {
    // `None` fits any `Option<A>`, because nothing constrains `A`.
    assert_clean(&format!("{OPTION}fn f() -> Option<Int> {{ Option::None }}\n"));
    assert_clean(&format!("{OPTION}fn g() -> Option<Bool> {{ Option::None }}\n"));
}

#[test]
fn a_pattern_binding_takes_the_instantiated_field_type() {
    assert_clean(&format!(
        "{OPTION}fn f(o: Option<Int>) -> Int {{\n  \
           match o {{\n    Option::Some(v) => v + 1,\n    Option::None => 0,\n  }}\n\
         }}\n"
    ));
    assert_reports(
        &format!(
            "{OPTION}fn f(o: Option<Bool>) -> Int {{\n  \
               match o {{\n    Option::Some(v) => v + 1,\n    Option::None => 0,\n  }}\n\
             }}\n"
        ),
        "expected `Int`, found `Bool`",
    );
}

#[test]
fn a_generic_type_still_checks_exhaustiveness() {
    assert_reports(
        &format!("{OPTION}fn f(o: Option<Int>) -> Int {{\n  match o {{\n    Option::Some(v) => v,\n  }}\n}}\n"),
        "not exhaustive",
    );
}

/// A generic type is not interchangeable with what it contains.
#[test]
fn a_generic_type_is_distinct_from_what_it_contains() {
    assert_clean(&format!("{OPTION}fn f(o: Option<Int>) -> Option<Int> {{ o }}\n"));
    assert_reports(
        &format!("{OPTION}fn g(o: Option<Int>) -> Int {{ o }}\n"),
        "returns `Int`, but its body has type `Option<Int>`",
    );
}

#[test]
fn a_generic_function_over_a_generic_type_checks() {
    assert_clean(&format!(
        "{OPTION}fn unwrap_or<A>(o: Option<A>, fallback: A) -> A {{\n  \
           match o {{\n    Option::Some(v) => v,\n    Option::None => fallback,\n  }}\n\
         }}\n"
    ));
}

/// **An ambiguous type parameter is a type error, and used to be a link-time
/// riddle.**
///
/// `pick()` names `pick<A: Bound>` and nothing says which `A`. Every use of it
/// is behind the bound, so unification has nothing to work from -- and the
/// leftover is a free variable rather than an `Unknown`, which is why every
/// check here missed it. `khora check` said `no errors` and `khora build`
/// answered ``Bound::how` has no body`, pointing at the blank line after the
/// end of the program, because monomorphization had picked the trait's own
/// declaration for want of an impl.
///
/// Found by an agent building a program from the public documentation.
#[test]
fn an_undetermined_type_parameter_is_refused_where_it_is_written() {
    assert_reports(
        "module m;\n\
         pub trait Bound { fn how(self) -> Int; }\n\
         pub fn pick<A: Bound>(n: Int) -> A;\n\
         pub fn main() -> Int { let value = pick(1); 0 }\n",
        "nothing here decides what type `pick` is used at",
    );
}

/// **The line it says to write is one that can be written.** An inherent
/// function is filed under `#Map::new`, and the message offered
/// ``let value: TheType = #Map::new(..)``.
#[test]
fn an_undetermined_call_is_named_as_it_is_written() {
    let source = "module m;\n\
         pub trait Bound { fn how(self) -> Int; }\n\
         pub type Map<A> = | Empty | One(value: A);\n\
         impl<A: Bound> Map<A> { pub fn new() -> Map<A> { Map::Empty } }\n\
         pub fn main() -> Int { let value = Map::new(); 0 }\n";
    assert_reports(source, "`let value: TheType = Map::new(..)`");
}

/// **A parameter with no bound is not the same question.** An unconstrained
/// row is the empty row and nothing dispatches on it, which is why
/// `Router::bound<'ef>` -- a row declared and never mentioned again -- is
/// legitimate and every module in `std` that has one still checks.
#[test]
fn an_unmentioned_row_parameter_is_not_an_ambiguity() {
    assert_clean(
        "module m;\n\
         pub fn listen<'ef>(port: Int) -> Int;\n\
         pub fn main() -> Int { listen(80) }\n",
    );
}
