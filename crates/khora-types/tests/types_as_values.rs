//! A type, an effect or a trait written where a value belongs.
//!
//! **What this prevents: a reader's first mistake answered with a request to
//! report the compiler.** `Users.find_name(id)` and `with { users: Users }`
//! each said that the type of the expression "was never worked out", and that
//! this may be "a gap in the compiler worth reporting". The compiler knew the
//! name was an effect's. The advice about an effect has to compile, too:
//! `Users::real()` was suggested for effects that have no such function.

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

/// `body`, after what every program here shares, says exactly `expected`.
#[track_caller]
fn says(body: &str, expected: &[&str]) {
    let mut paths = Vec::new();
    sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("std"), &mut paths);
    paths.sort();
    let db = KhoraDatabase::new();
    let mut files: Vec<SourceFile> = paths
        .iter()
        .map(|p| SourceFile::new(&db, p.clone(), std::fs::read_to_string(p).expect("std should be readable")))
        .collect();
    let mine = SourceFile::new(&db, PathBuf::from("program.kh"), format!("{SHARED}{body}\n"));
    files.push(mine);
    SourceRoot::new(&db, files);
    let found: Vec<String> = khora_types::diagnostics(&db, mine).iter().map(|e| e.message.clone()).collect();
    assert_eq!(found, expected, "{body}");
}

const SHARED: &str = "module m;
import std::clock::{Clock};
import std::core::{Show, print};

effect Users {
  find_name: Int -> String,
  count: () -> Int,
}
effect Mail { post: Int -> Int }
row Deps = { mail: Mail };
context Mock { mail: handler for Mail { post: fn n => n } }
type Desk = { n: Int };
impl Desk { fn new() -> Desk { { n: 1 } }  fn width(self) -> Int { self.n } }
type Color = | Red | Mixed(Int);
const no_users = handler for Users { find_name: fn _ => \"\", count: fn () => 0 };
fn asks() -> Int with { users: Users } { users.count() }
fn posts() -> Int with { mail: Mail } { mail.post(1) }
fn ap(f: () -> Int) -> Int { f() }
";

// --- an effect ---------------------------------------------------------------

/// An operation called on the effect, by a function that has it.
#[test]
fn an_operation_called_on_the_effect_is_shown_on_its_label() {
    let expected = "`Users` is an effect, not a value, and it is here as `users`: write `users.count(..)`";
    says("fn f() -> Int with { users: Users } { Users.count() }", &[expected]);
    says("fn f() -> Int { with { users: no_users } { Users.count() } }", &[expected]);
    says("fn f(db: Users) -> Int { Users.count() }", &[&expected.replace("`users", "`db")]);
    // With the path's spelling, the same.
    says("fn f() -> Int with { users: Users } { Users::count() }", &[expected]);
}

/// By a function that does not, and by `main`, which no row can help.
#[test]
fn an_operation_called_on_an_effect_nobody_asked_for() {
    for call in ["Users.count()", "Users::count()"] {
        says(
            &format!("fn f() -> Int {{ {call} }}"),
            &["`Users` is an effect, not a value: write `users.count(..)`. Add `with { users: Users }` to `f`, after its return type"],
        );
    }
    says(
        "pub fn main() -> Int { Clock.unix_millis() }",
        &["`Clock` is an effect, not a value: write `clock.unix_millis(..)`. `main` is where the program starts, so it \
           makes its own: `with { clock: Clock::real() } { .. }` around the call"],
    );
    says(
        "pub fn main() -> Int { Mail::post(1) }",
        &["`Mail` is an effect, not a value: write `mail.post(..)`. `main` is where the program starts, so it makes its \
           own: `with { mail: .. } { .. }` around the call, giving it a `handler for Mail { .. }`"],
    );
}

/// `with { users: Users }` around a call: the type, where a handler goes.
#[test]
fn an_effect_installed_as_its_own_handler() {
    says(
        "fn f() -> Int { with { users: Users } { asks() } }",
        &["`Users` is an effect, not a value, and `users` needs a handler for it. Write `users: no_users`"],
    );
    says(
        "fn f() -> Int { asks() with { users: Users } }",
        &["`Users` is an effect, not a value, and `users` needs a handler for it. Write `users: no_users`"],
    );
    says(
        "fn f() -> Int { with { mail: Mail } { posts() } }",
        &["`Mail` is an effect, not a value, and `mail` needs a handler for it. Write `mail: handler for Mail { .. }`"],
    );
    says(
        "pub fn main() -> Int { with { clock: Clock } { clock.unix_millis() } }",
        &["`Clock` is an effect, not a value, and `clock` needs a handler for it. Write `clock: Clock::real()`"],
    );
    // Where a real one may not be made, one is not suggested.
    says(
        "fn f() -> Int { with { clock: Clock } { clock.unix_millis() } }",
        &["`Clock` is an effect, not a value, and `clock` needs a handler for it. Write `clock: handler for Clock { .. }`"],
    );
}

#[test]
fn an_effect_passed_as_a_value() {
    says(
        "fn g(m: Mail) -> Int { m.post(1) }\nfn f() -> Int { g(Mail) }",
        &["`Mail` is an effect, not a value. A value of it is a handler: `handler for Mail { .. }`"],
    );
    says(
        "fn g(m: Mail) -> Int { m.post(1) }\nfn f() -> Int with { post: Mail } { g(Mail) }",
        &["`Mail` is an effect, not a value, and it is here as `post`: write `post`"],
    );
}

/// **`Users::real()` is suggested only where it exists**, and one that does
/// not is answered with what does.
#[test]
fn an_effect_with_no_real_handler_is_not_told_to_make_one() {
    says(
        "pub fn main() -> Int { with { users: Users::real() } { asks() } }",
        &["`Users` has no `real()`: what supplies it is a handler written in the program. Write `no_users`"],
    );
    says(
        "pub fn main() -> Int { with { mail: Mail::real() } { posts() } }",
        &["`Mail` has no `real()`: what supplies it is a handler written in the program. Write `handler for Mail { .. }`"],
    );
    says(
        "pub fn main() -> Int { with { mail: Mail::reel() } { posts() } }",
        &["`Mail` is an effect with no operation or function named `reel`"],
    );
}

// --- an operation by itself, and one misspelled ------------------------------

#[test]
fn an_operation_written_by_itself_is_shown_on_its_label() {
    let expected = "cannot find `count` in this scope; it is an operation of the effect `Users`, which `f` has as \
                    `users`: write `users.count(..)`";
    says("fn f() -> Int with { users: Users } { count() }", &[expected]);
    says("fn f() -> Int with { users: Users } { ap(fn () => count()) }", &[expected]);
    says(
        "fn f() -> Int { count() }",
        &["cannot find `count` in this scope; it is an operation of the effect `Users`, called on the name that holds \
           one, as `users.count(..)`"],
    );
    // Under the label the effect's own module uses, which its name does not
    // tell.
    says(
        "fn f() -> Int { monotonic_millis() }",
        &["cannot find `monotonic_millis` in this scope; it is an operation of the effect `Clock`, called on the name \
           that holds one, as `clock.monotonic_millis(..)`"],
    );
    // A local spelled nearly so is what was meant.
    says("fn f(counts: Int) -> Int { count }", &["cannot find `count` in this scope; did you mean `counts`?"]);
}

#[test]
fn a_misspelled_operation_or_method_is_suggested() {
    says(
        "fn f() -> Int with { users: Users } { users.cuont() }",
        &["`Users` has no method `cuont`; did you mean `count`?"],
    );
    says("fn f(d: Desk) -> Int { d.widht() }", &["`Desk` has no method `widht`; did you mean `width`?"]);
    says("fn f(d: Desk) -> Int { d.wibble() }", &["`Desk` has no method `wibble`"]);
    says(
        "fn f() -> Int with { users: Users } { Users::cuont() }",
        &["`Users` is an effect with no operation or function named `cuont`; did you mean `count`?"],
    );
}

/// A field is suggested as a method is, wherever its label is written.
#[test]
fn a_misspelled_field_is_suggested() {
    let near = "`Card` has no field `nmae`; did you mean `name`?";
    let card = |rest: &str| format!("type Card = {{ name: String, age: Int }};\n{rest}");
    says(&card("fn f(c: Card) -> String { c.nmae }"), &[near]);
    says(&card("fn f(c: Card) -> String { let Card { nmae } = c; nmae }"), &[near]);
    says(
        &card("fn f() -> Card { { nmae: \"\", age: 1 } }"),
        &[near, "this `Card` is missing `name`"],
    );
    // `name` is written already, so it is not what the other was meant to be.
    says(&card("fn f() -> Card { { name: \"\", nmae: \"\", age: 1 } }"), &["`Card` has no field `nmae`"]);
    says(&card("fn f(c: Card) -> String { c.zebra }"), &["`Card` has no field `zebra`"]);
}

/// A method read as a field is told how it is called.
#[test]
fn a_method_read_as_a_field_is_shown_called() {
    says("fn f(d: Desk) -> Int { d.width }", &["`Desk` has no field `width`; `width` is a method, and is called: `.width(..)`"]);
    says("fn f(d: Desk) -> Int { d.widht }", &["`Desk` has no field `widht`; did you mean the method `.width(..)`?"]);
}

/// `len` and `size` are no nearer to `length` than any word is, and are what a
/// reader of another language writes.
#[test]
fn a_count_by_another_name_is_suggested() {
    let list = "`List<Int>` has no method";
    for name in ["len", "size"] {
        let body = format!("import std::core::{{List}};\nfn f(xs: List<Int>) -> Int {{ xs.{name}() }}");
        says(&body, &[&format!("{list} `{name}`; did you mean `length`?")]);
    }
    says(
        "import std::core::{Map};\nfn f(m: Map<String, Int>) -> Int { m.size() }",
        &["`Map<String, Int>` has no method `size`; did you mean `len`?"],
    );
    says(
        "import std::core::{List};\nfn f(xs: List<Int>) -> Int { xs.len }",
        &["`List<Int>` has no field `len`; did you mean `.length()`?"],
    );
    says(
        "fn f(s: String) -> Int { s.len() }",
        &["`String` has no method `len`; `char_length` counts its characters, and `byte_length` its bytes"],
    );
    says("fn f(d: Desk) -> Int { d.len() }", &["`Desk` has no method `len`"]);
}

#[test]
fn a_misspelled_function_of_a_type_is_suggested() {
    says(
        "import std::core::{List};\nfn f(xs: List<Int>) -> List<Int> { List::sorted(xs) }",
        &["`List` has no constructor or function named `sorted`; did you mean `sort`?"],
    );
    says(
        "fn f(s: String) -> String { String::trimm(s) }",
        &["`String` has no function named `trimm`; did you mean `trim`?"],
    );
    // `to_list` is near, and converts the other way.
    says(
        "import std::core::{Array, List};\nfn f(xs: List<Int>) -> Array<Int> { Array::from_list(xs) }",
        &["`Array` has no constructor or function named `from_list`"],
    );
    says("fn f() -> Color { Color::Rde }", &["`Color` has no constructor or function named `Rde`; did you mean `Red`?"]);
}

// --- the other names that are not values -------------------------------------

#[test]
fn a_type_is_not_a_value() {
    says("fn f() -> Desk { Desk.new() }", &["`Desk` is a type, not a value: write `Desk::new(..)`"]);
    says("fn f() -> Color { Color.Red }", &["`Color` is a type, not a value: write `Color::Red`"]);
    says(
        "fn f() -> Int { Desk.wibble() }",
        &["`Desk` is a type, not a value. A value of it is written `{ n: .. }`"],
    );
    says(
        "fn g(d: Desk) -> Int { d.n }\nfn f() -> Int { g(Desk) }",
        &["`Desk` is a type, not a value. A value of it is written `{ n: .. }`"],
    );
    says(
        "fn f() -> Int { let c = Color; 0 }",
        &["`Color` is a type, not a value. A value of it is one of its cases, such as `Color::Red`"],
    );
    says("fn f() -> String { \"${Desk}\" }", &["`Desk` is a type, not a value. A value of it is written `{ n: .. }`"]);
    says("fn g(n: Int) -> Int { n }\nfn f() -> Int { g(Int) }", &["`Int` is a type, not a value"]);
    says("fn f<A>(a: A) -> Int { let b = A; 0 }", &["`A` is a type, not a value"]);
}

#[test]
fn a_trait_a_row_and_a_context_are_not_values() {
    says("fn f() -> String { Show.show(1) }", &["`Show` is a trait, not a value: write `Show::show(..)`"]);
    says("fn f() -> Int { let s = Show; 0 }", &["`Show` is a trait, not a value"]);
    says(
        "fn f() -> Int { let s = Deps; 0 }",
        &["`Deps` is a `row`, not a value: it names capabilities in a `with` clause, `with Deps`"],
    );
    says(
        "fn f() -> Int { let s = Mock; 0 }",
        &["`Mock` is a `context`, not a value: install what it holds with `with Mock { .. }`"],
    );
}
