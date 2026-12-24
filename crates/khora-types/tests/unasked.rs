//! A function that uses an effect's operation and never asked for the effect.
//!
//! The reader these are written for has not seen Khora: from one message they
//! have to learn that the operation belongs to an effect, that the signature
//! does not ask for it, and what to write. So each test compares every message
//! of the program, whole. A second error that follows from the first sends that
//! reader to a line with nothing wrong in it, and fails here.

use std::path::{Path, PathBuf};

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("the std directory should exist").flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "kh") {
            out.push(path);
        }
    }
}

/// Every message for `program`, compiled together with `std`, in the order
/// `khora check` prints them.
fn said(program: &str) -> Vec<String> {
    let mut paths = Vec::new();
    sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("std"), &mut paths);
    paths.sort();
    let db = KhoraDatabase::new();
    let mut files: Vec<SourceFile> = paths
        .iter()
        .map(|p| SourceFile::new(&db, p.clone(), std::fs::read_to_string(p).expect("std should be readable")))
        .collect();
    let mine = SourceFile::new(&db, PathBuf::from("program.kh"), program.to_string());
    files.push(mine);
    SourceRoot::new(&db, files);
    khora_types::diagnostics(&db, mine).iter().map(|e| e.message.clone()).collect()
}

const USERS: &str = "module m;
import std::clock::{Clock};
import std::core::{List, Option, print};

pub type UserError = | NotFound(id: Int) | Unavailable(reason: String);

pub effect Users {
  find_name: Int -> String raises UserError,
  count: () -> Int,
}

type Desk = { n: Int };
";

/// `body` after the declarations every program here shares says exactly
/// `expected`.
#[track_caller]
fn says(body: &str, expected: &[&str]) {
    assert_eq!(said(&format!("{USERS}{body}\n")), expected, "{body}");
}

const ADD: &str = "but its signature does not ask for the effect `Users`. Add `with { users: Users }` after its return type";

// --- what the message shows, and that following it works ---------------------

#[test]
fn a_function_with_no_with_clause_is_shown_one() {
    says("fn f() -> Int { users.count() }", &[&format!("`f` calls `users.count`, {ADD}")]);
    says("fn f() -> Int with { users: Users } { users.count() }", &[]);
}

/// **The whole row, not the entry that is missing**, so that it can be pasted
/// over the one that is there.
#[test]
fn a_function_with_a_row_is_shown_the_row_it_should_have() {
    says(
        "fn f() -> Int with { clock: Clock } { clock.unix_millis() + users.count() }",
        &["`f` calls `users.count`, but its signature does not ask for the effect `Users`. \
           Make its row `with { clock: Clock, users: Users }`"],
    );
    says(
        "fn f<'r>(g: () -> Int with 'r) -> Int with 'r { let n = users.count(); g() + n }",
        &["`f` calls `users.count`, but its signature does not ask for the effect `Users`. \
           Make its row `with { 'r | users: Users }`"],
    );
    says("fn f<'r>(g: () -> Int with 'r) -> Int with { 'r | users: Users } { let n = users.count(); g() + n }", &[]);
    says(
        "effect Mail { post: Int -> Int }\nrow Deps = { mail: Mail };\n\
         fn f() -> Int with Deps { mail.post(users.count()) }",
        &["`f` calls `users.count`, but its signature does not ask for the effect `Users`. \
           Add `users: Users` to the row `Deps`"],
    );
}

/// Two effects missing are two messages with one row between them, so that
/// following either leaves nothing to do for the other.
#[test]
fn two_missing_effects_are_shown_one_row() {
    let row = "Add `with { mail: Mail, users: Users }` after its return type";
    says(
        "effect Mail { post: Int -> Int }\nfn f() -> Int { mail.post(users.count()) }",
        &[
            &format!("`f` calls `mail.post`, but its signature does not ask for the effect `Mail`. {row}"),
            &format!("`f` calls `users.count`, but its signature does not ask for the effect `Users`. {row}"),
        ],
    );
}

/// The clause has two other places to go, and "after its return type" is
/// wrong at both.
#[test]
fn the_place_it_names_is_where_the_clause_parses() {
    says(
        "fn f() { users.count(); }",
        &["`f` calls `users.count`, but its signature does not ask for the effect `Users`. \
           Add `with { users: Users }` after its parameters"],
    );
    says("fn f() with { users: Users } { users.count(); }", &[]);
    says(
        "fn f() -> () -> Int { let n = users.count(); fn () => n }",
        &["`f` calls `users.count`, but its signature does not ask for the effect `Users`. \
           Add `with { users: Users }` after its return type in brackets, `-> (() -> Int)`"],
    );
    says("fn f() -> (() -> Int) with { users: Users } { let n = users.count(); fn () => n }", &[]);
}

/// **The label is the author's.** An effect in scope that has the operation is
/// what they meant, whatever they called it.
#[test]
fn the_label_suggested_is_the_one_written() {
    says(
        "fn f() -> Int { people.count() }",
        &["`f` calls `people.count`, but its signature does not ask for the effect `Users`. \
           Add `with { people: Users }` after its return type"],
    );
}

/// An operation handed on rather than called is not said to be called.
#[test]
fn an_operation_used_as_a_value() {
    says(
        "fn f() -> List<Int> { List::map([()], users.count) }",
        &[&format!("`f` uses `users.count`, {ADD}")],
    );
}

// --- which effect was meant --------------------------------------------------

/// Two effects have the operation and neither is called what was written: both
/// are named, and neither is guessed at.
#[test]
fn two_effects_with_the_operation_are_both_named() {
    let two = "effect Cache { get: Int -> Int }\neffect Db { get: Int -> Int }\n";
    says(
        &format!("{two}fn f() -> Int {{ store.get(1) }}"),
        &["`f` calls `store.get`, but its signature does not ask for an effect that has `get`. `Cache` and `Db` \
           both have it: add `with { store: Cache }` or `with { store: Db }` after its return type"],
    );
    says(
        &format!("{two}pub fn main() -> Int {{ store.get(1) }}"),
        &["`main` calls `store.get`, but nothing here provides `store`. `Cache` and `Db` both have it. `main` is \
           where the program starts, so it makes its own: `with { store: .. } { .. }` around the call, giving it a \
           handler for the one you mean"],
    );
    // A row on an impl's method alone is refused, so it is not the advice.
    says(
        &format!("{two}trait Ask {{ fn ask(self) -> Int; }}\nimpl Ask for Desk {{ fn ask(self) -> Int {{ store.get(1) }} }}"),
        &["`Desk::ask` calls `store.get`, but its signature does not ask for an effect that has `get`. `Cache` and \
           `Db` both have it. Its signature is the trait `Ask`'s, so write `store: ..` in the `with` of both, with \
           the one you mean"],
    );
    says(
        &format!("import std::core::{{Show}};\n{two}impl Show for Desk {{ fn show(self) -> String {{ let _ = store.get(1); \"\" }} }}"),
        &["`Desk::show` calls `store.get`, but its signature does not ask for an effect that has `get`. `Cache` and \
           `Db` both have it. Its signature is the trait `Show`'s, which `std::core` declares without one: make the \
           call in a function that asks for the one you mean, and give this method the result"],
    );
    // One of them is called what was written, or is the only one with every
    // operation that was used.
    says(
        &format!("{two}fn f() -> Int {{ cache.get(1) }}"),
        &["`f` calls `cache.get`, but its signature does not ask for the effect `Cache`. \
           Add `with { cache: Cache }` after its return type"],
    );
    says(
        "effect Cache { get: Int -> Int }\neffect Db { get: Int -> Int, put: Int -> Int }\n\
         fn f() -> Int { store.get(1) + store.put(2) }",
        &["`f` calls `store.get`, but its signature does not ask for the effect `Db`. \
           Add `with { store: Db }` after its return type"],
    );
}

/// An effect of another module needs its import as well, and is known by what
/// `std` calls it or by its own name.
#[test]
fn an_effect_that_is_not_imported_brings_its_import() {
    for (label, call, effect, module) in [
        ("clock", "monotonic_millis()", "Clock", "std::clock"),
        ("reads", "exists(\"x\")", "FsRead", "std::fs"),
        ("tracer", "finish(1)", "Tracer", "std::trace"),
    ] {
        let operation = call.split('(').next().unwrap_or_default();
        assert_eq!(
            said(&format!("module m;\nfn f() -> () {{ let _ = {label}.{call}; }}\n")),
            [format!(
                "`f` calls `{label}.{operation}`, but its signature does not ask for the effect `{effect}`. Add \
                 `with {{ {label}: {effect} }}` after its return type, with `import {module}::{{{effect}}};` at the \
                 top of the file"
            )]
        );
    }
}

/// **An operation's name alone is not evidence for an effect the file never
/// mentions.** `std` has effects with `start`, `run` and `send`, and a program
/// that forgot to declare its `server` was not reaching for `Tracer`.
#[test]
fn an_unrelated_name_is_not_an_effect_of_std() {
    for call in ["machine.start()", "app.run()", "outbox.send(1)"] {
        let found = said(&format!("module m;\nfn f() -> () {{ {call}; }}\n"));
        let name = call.split('.').next().unwrap_or_default();
        assert_eq!(found, [format!("cannot find `{name}` in this scope")], "{call}");
    }
}

/// An operation no effect has leaves the message as it was.
#[test]
fn a_receiver_no_effect_fits_is_still_not_found() {
    says("fn f() -> Int { people.wibble() }", &["cannot find `people` in this scope"]);
}

/// Used by itself, a name has no operation to go by, and is known only by what
/// a `with` clause somewhere calls it.
#[test]
fn a_capability_handed_on_is_known_by_its_label() {
    says(
        "fn g(c: Clock) -> Int { c.unix_millis() }\nfn f() -> Int { g(clock) }",
        &["`clock` is a capability, and nothing here provides it. A function gets one from its `with` clause or as a \
           parameter: `with { clock: Clock }` after the return type, or `clock: Clock` among the parameters"],
    );
}

// --- a misspelling is still one ----------------------------------------------

#[test]
fn a_misspelled_label_is_a_misspelling() {
    let meant = ["cannot find `usres` in this scope; did you mean `users`?"];
    says("fn f() -> Int with { users: Users } { usres.count() }", &meant);
    says("fn f(users: Users) -> Int { usres.count() }", &meant);
    says("fn f() -> List<Int> with { users: Users } { List::map([1], fn n => usres.count() + n) }", &meant);
    says("fn f(h: Users) -> Int { with { users: h } { usres.count() } }", &meant);
}

/// A closure can be handed a capability its function does not have, and a name
/// close to that one's label is the label misspelled.
#[test]
fn a_misspelling_of_what_a_closure_is_handed_is_a_misspelling() {
    let under = "fn under<'r>(body: () -> Int with { 'r | users: Users }) -> Int with 'r { 0 }\n";
    says(
        &format!("{under}pub fn main() -> Int {{ under(fn () => usres.count()) }}"),
        &["cannot find `usres` in this scope; did you mean `users`?"],
    );
    says(&format!("{under}pub fn main() -> Int {{ under(fn () => users.count()) }}"), &[]);
}

/// A handler is often a constant, and a constant is in reach without a `with`.
/// Told to ask for `no_user: Users`, a reader would add a second one.
#[test]
fn a_misspelled_constant_is_a_misspelling() {
    let handler =
        "const no_users = handler for Users { find_name: fn id => raise UserError::NotFound(id), count: fn () => 0 };\n";
    let meant = ["cannot find `no_user` in this scope; did you mean `no_users`?"];
    says(&format!("{handler}fn f() -> Int {{ no_user.count() }}"), &meant);
    says(&format!("{handler}fn f() -> List<Int> {{ List::map([1], fn n => no_user.count() + n) }}"), &meant);
    says(&format!("{handler}fn f() -> Int {{ no_users.count() }}"), &[]);
    // The effect's own name is still the effect's.
    says(
        "const user = 1;\nfn f() -> Int { users.count() + user }",
        &[&format!("`f` calls `users.count`, {ADD}")],
    );
}

/// A local a letter away from the effect's exact name is not what was meant.
#[test]
fn a_parameter_beside_the_effects_own_name_is_not_a_misspelling() {
    says("fn f(user: Int) -> Int { users.count() + user }", &[&format!("`f` calls `users.count`, {ADD}")]);
}

/// The effect is there, under a label the reader did not use.
#[test]
fn an_effect_the_function_has_is_named_by_its_label() {
    says(
        "fn f() -> Int with { db: Users } { users.count() }",
        &["cannot find `users` in this scope; `f` has the effect `Users` as `db`; did you mean `db`?"],
    );
    says(
        "fn f(store: Users) -> Int { users.count() }",
        &["cannot find `users` in this scope; `f` has the effect `Users` as `store`; did you mean `store`?"],
    );
}

/// `with Users` and `with { Users }` parse, as a row of that name, and give the
/// function nothing it can call.
#[test]
fn an_effect_named_without_a_label_is_given_one() {
    for row in ["Users", "{ Users }"] {
        says(
            &format!("fn f() -> Int with {row} {{ users.count() }}"),
            &["`f` calls `users.count`, but its `with` names the effect `Users` without a label. \
               Make its row `with { users: Users }`"],
        );
    }
}

// --- one mistake, one message ------------------------------------------------

/// **`catch`, `raises` and the types that come after are the receiver's
/// consequences.** Each of these was a second error, at a line that is right.
#[test]
fn nothing_is_said_about_what_follows_from_it() {
    let f = format!("`f` calls `users.find_name`, {ADD}");
    for body in [
        "users.find_name(1)! catch { UserError::NotFound(_) => \"a\", UserError::Unavailable(_) => \"b\" }",
        "users.find_name(1)! catch { e => \"x\" }",
        "users.find_name(1)! catch { _ => \"x\" }",
        "let found = users.find_name(1)! catch { UserError::NotFound(_) => \"a\", _ => \"b\" }; found + \"!\"",
        "let one = users; one.find_name(1)! catch { UserError::NotFound(_) => \"a\", _ => \"b\" }",
        "\"${users.find_name(1)! catch { UserError::NotFound(_) => \"a\", _ => \"b\" }}\"",
    ] {
        if body.starts_with("let one") {
            // The name by itself, which says nothing about an operation.
            says(
                &format!("fn f() -> String {{ {body} }}"),
                &["cannot find `users` in this scope; did you mean `Users`?"],
            );
            continue;
        }
        says(&format!("fn f() -> String {{ {body} }}"), &[&f]);
    }
    says(
        "fn f() -> String raises UserError { let a = users.find_name(1)!; let b = users.find_name(2)!; a + b }",
        &[&f],
    );
    says("fn f() -> String raises UserError { 1 |> users.find_name()! }", &[&f]);
}

/// A `catch` that is wrong for a reason of its own is still told so.
#[test]
fn a_catch_that_catches_nothing_is_still_refused() {
    says(
        "fn f() -> Int { 1 catch { UserError::NotFound(_) => 2, UserError::Unavailable(_) => 3 } }",
        &["nothing in this expression raises `UserError`"],
    );
    says(
        "fn g() -> Int { wibble }\n\
         fn f() -> Int { let n = wibble; 1 catch { UserError::NotFound(_) => 2, UserError::Unavailable(_) => 3 } }",
        &[
            "cannot find `wibble` in this scope",
            "cannot find `wibble` in this scope",
            "nothing in this expression raises `UserError`",
        ],
    );
}

// --- everywhere a body can be ------------------------------------------------

#[test]
fn inside_a_closure_it_is_the_functions_row() {
    says(
        "fn f(ids: List<Int>) -> List<Int> { List::map(ids, fn id => users.count() + id) }",
        &[&format!("`f` calls `users.count`, {ADD}")],
    );
    says("fn f(ids: List<Int>) -> List<Int> with { users: Users } { List::map(ids, fn id => users.count() + id) }", &[]);
    // Outside and in: one name, one message.
    says(
        "fn f(ids: List<Int>) -> List<Int> { let n = users.count(); List::map(ids, fn id => users.count() + id + n) }",
        &[&format!("`f` calls `users.count`, {ADD}")],
    );
    says(
        "effect Mail { post: Int -> Int }\n\
         fn f(ids: List<Int>) -> List<Int> with { clock: Clock } { List::map(ids, fn id => mail.post(users.count()) + id) }",
        &[
            "`f` calls `mail.post`, but its signature does not ask for the effect `Mail`. \
             Make its row `with { clock: Clock, mail: Mail, users: Users }`",
            "`f` calls `users.count`, but its signature does not ask for the effect `Users`. \
             Make its row `with { clock: Clock, mail: Mail, users: Users }`",
        ],
    );
}

#[test]
fn in_a_method_it_is_the_methods_row() {
    says(
        "impl Desk { fn ask(self) -> Int { users.count() + self.n } }",
        &[&format!("`Desk::ask` calls `users.count`, {ADD}")],
    );
    says(
        "trait Ask { fn ask(self) -> Int { users.count() } }",
        &[&format!("`Ask::ask` calls `users.count`, {ADD}")],
    );
}

/// A row on the impl alone is one no caller through the trait supplies.
#[test]
fn in_a_traits_method_it_is_the_traits_row_too() {
    says(
        "trait Ask { fn ask(self) -> Int; }\nimpl Ask for Desk { fn ask(self) -> Int { users.count() } }",
        &["`Desk::ask` calls `users.count`, but its signature does not ask for the effect `Users`. Its signature is \
           the trait `Ask`'s, so write `with { users: Users }` after its return type in both"],
    );
    says(
        "trait Ask { fn ask(self) -> Int with { users: Users }; }\n\
         impl Ask for Desk { fn ask(self) -> Int with { users: Users } { users.count() } }",
        &[],
    );
}

/// `std`'s traits are not the reader's to change, so "in both" is advice
/// nobody can follow.
#[test]
fn in_a_method_of_a_trait_of_std_the_call_belongs_elsewhere() {
    let program = format!(
        "{USERS}import std::core::{{Show}};\n\
         impl Show for Desk {{ fn show(self) -> String {{ let _ = users.count(); \"x\" }} }}\n"
    );
    assert_eq!(
        said(&program),
        ["`Desk::show` calls `users.count`, but its signature does not ask for the effect `Users`. Its signature is \
          the trait `Show`'s, which `std::core` declares without it: make the call in a function that has \
          `with { users: Users }`, and give this method the result"]
    );
}

/// Nothing calls these to supply a capability, so a row is no answer.
#[test]
fn an_entry_point_is_told_to_make_its_own() {
    says(
        "pub fn main() -> Int { users.count() }",
        &["`main` calls `users.count`, but nothing here provides `users: Users`. `main` is where the program starts, \
           so it makes its own: `with { users: .. } { .. }` around the call, giving it a `handler for Users { .. }`"],
    );
    says(
        "pub fn main() -> Int { clock.unix_millis() }",
        &["`main` calls `clock.unix_millis`, but nothing here provides `clock: Clock`. `main` is where the program \
           starts, so it makes its own: `with { clock: Clock::real() } { .. }` around the call"],
    );
    says("pub fn main() -> Int { with { clock: Clock::real() } { clock.unix_millis() } }", &[]);
    says(
        "pub extern fn f() -> Int { clock.unix_millis() }",
        &["`f` calls `clock.unix_millis`, but nothing here provides `clock: Clock`. `f` is called from outside the \
           program, so it makes its own: `with { clock: Clock::real() } { .. }` around the call"],
    );
}

/// No `with` a program can write makes a `Scope` or a `Nursery`, so the
/// function that lends one is what an entry point is shown.
#[test]
fn an_entry_point_is_told_what_lends_a_scope() {
    assert_eq!(
        said("module m;\nimport std::core::{Nursery, Scope, scoped};\npub fn main() -> Int { scope.defer(fn () => ()); 0 }\ntest \"t\" { nursery.spawn(fn () => ()); }\n"),
        [
            "`main` calls `scope.defer`, but nothing here provides `scope: Scope`. `main` is where the program starts, \
             so no row can supply it. `scoped(fn () => ..)` around the call lends it a `Scope`",
            "this `test` calls `nursery.spawn`, but nothing here provides `nursery: Nursery`. A `test` has no caller, \
             so no row can supply it. `nursery(fn () => ..)` (`import std::core::{nursery};`) around the call lends it \
             a `Nursery`",
        ]
    );
}

/// The same where the capability is only named, `f(clock)`, which says
/// nothing of an operation.
#[test]
fn an_entry_point_that_only_names_a_capability_is_told_what_compiles() {
    let ms = "fn ms(c: Clock) -> Int { c.unix_millis() }\n";
    says(
        &format!("{ms}pub extern fn f() -> Int {{ ms(clock) }}"),
        &["`clock` is a capability, and nothing here provides it. An entry point installs its capabilities rather \
           than asking for them: wrap the body in `with { clock: Clock::real() } { .. }`"],
    );
    let crew = "import std::core::{Nursery};\nfn crew(n: Nursery) -> Int { 1 }\n";
    says(
        &format!("{crew}pub fn main() -> Int {{ crew(nursery) }}"),
        &["`nursery` is a capability, and nothing here provides it. Nothing calls an entry point to supply one. \
           `nursery(fn () => ..)` (`import std::core::{nursery};`) around the call lends it a `Nursery`"],
    );
}

/// A handler the file already has is the one to show.
#[test]
fn a_test_is_shown_the_handler_that_is_there() {
    let none = "const none = handler for Users { find_name: fn id => raise UserError::NotFound(id), count: fn () => 0 };\n";
    for word in ["test", "bench"] {
        says(
            &format!("{none}{word} \"t\" {{ let _ = users.count(); }}"),
            &[&format!(
                "this `{word}` calls `users.count`, but nothing here provides `users: Users`. A `{word}` has no \
                 caller, so it makes its own: `with {{ users: none }} {{ .. }}` around the call"
            )],
        );
        says(&format!("{none}{word} \"t\" {{ let _ = with {{ users: none }} {{ users.count() }}; }}"), &[]);
    }
}

/// A constant has no signature, so a row is not what it lacks.
#[test]
fn a_constant_is_not_told_to_add_a_row() {
    says("const N = users.count();", &["cannot find `users` in this scope; did you mean `Users`?"]);
    let found = said(&format!(
        "{USERS}effect Mail {{ post: Int -> Int }}\n\
         const through = handler for Mail {{ post: fn n => users.count() + n }};\n\
         fn f() -> Int {{ through.post(1) }}\n"
    ));
    assert_eq!(found, ["cannot find `users` in this scope"]);
}

// --- a failure nobody handles ------------------------------------------------

/// Both ways out, with the function named and the clause as it should be.
#[test]
fn an_unhandled_failure_names_the_function_and_both_ways_out() {
    let more = "type Late = | Late;\nfn late() -> Int raises Late { raise Late::Late }\n";
    says(
        "fn f() -> String with { users: Users } { users.find_name(1)! }",
        &["`find_name` needs `UserError`, which this function does not raise. Declare `raises UserError` on `f`, or \
           handle it here with `catch { .. }`"],
    );
    says(
        &format!("{more}impl Desk {{ fn ask(self) -> Int with {{ users: Users }} raises Late {{ users.find_name(1)!; late()! }} }}"),
        &["`find_name` needs `UserError`, which this function does not raise. Declare `raises Late + UserError` on \
           `Desk::ask`, or handle it here with `catch { .. }`"],
    );
    says(
        &format!("{more}fn f() -> Int with {{ users: Users }} {{ users.find_name(1)!; late()! }}"),
        &[
            "`find_name` needs `UserError`, which this function does not raise. Declare `raises Late + UserError` on \
             `f`, or handle it here with `catch { .. }`",
            "`late` needs `Late`, which this function does not raise. Declare `raises Late + UserError` on `f`, or \
             handle it here with `catch { .. }`",
        ],
    );
}

/// **`raises` on an impl alone compiles, and the failure is lost**: a caller
/// through the trait does not expect one. So the trait is named too, and one
/// of `std`'s leaves only the `catch`.
#[test]
fn an_unhandled_failure_in_a_traits_method_is_the_traits_too() {
    says(
        "trait Ask { fn ask(self) -> String with { users: Users }; }\n\
         impl Ask for Desk { fn ask(self) -> String with { users: Users } { users.find_name(self.n)! } }",
        &["`find_name` needs `UserError`, which this function does not raise. Declare `raises UserError` on \
           `Desk::ask` and in the trait `Ask`, or handle it here with `catch { .. }`"],
    );
    let program = format!(
        "{USERS}import std::core::{{Show}};\n\
         fn risky() -> String raises UserError {{ raise UserError::NotFound(1) }}\n\
         impl Show for Desk {{ fn show(self) -> String {{ risky()! }} }}\n"
    );
    assert_eq!(
        said(&program),
        ["`risky` needs `UserError`, which this function does not raise. The signature of `Desk::show` is the trait \
          `Show`'s, which `std::core` declares without it: handle it here with `catch { .. }`"]
    );
}

/// The reader wrote `catch`, and there is no `match` to look for.
#[test]
fn a_catch_that_leaves_a_case_out_is_called_a_catch() {
    says(
        "fn f() -> String with { users: Users } { users.find_name(1)! catch { UserError::NotFound(_) => \"a\" } }",
        &["this `catch` is not exhaustive: pattern `UserError::Unavailable(_)` not covered"],
    );
    says(
        "fn f(e: UserError) -> String { match e { UserError::NotFound(_) => \"a\" } }",
        &["this `match` is not exhaustive: pattern `UserError::Unavailable(_)` not covered"],
    );
}
