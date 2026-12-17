//! `std/` type checks.
//!
//! The corpus test in `khora-fmt` proves `std/` *parses*; nothing proved it
//! meant anything. Everything in `std::core` below the effect declarations is
//! ordinary phase 3 code — traits, generic impls, higher kinds, closures — so
//! it can be checked like any other program, and it is the largest single
//! piece of Khora that exists.

use std::path::{Path, PathBuf};

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

fn repo_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn std_dir() -> PathBuf {
    repo_dir().join("std")
}

/// Every `.kh` file under `dir` that a build on this host compiles.
///
/// **Platform files are filtered as a build filters them**
/// (`selected_for_target`): `socket_linux.kh`, `socket_macos.kh` and
/// `socket_windows.kh` each declare `std.net.socket`, and no build compiles
/// two of them, so one compilation of all three refuses each derive as a
/// duplicate impl. Each target's files are checked by
/// `portability.rs::the_standard_library_checks_for_every_target`.
fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("the source directory should exist").flatten() {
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

/// Every diagnostic from every file under `dirs`, checked as one compilation
/// so that cross-module imports resolve.
fn errors_under(dirs: &[PathBuf]) -> Vec<String> {
    let mut paths = Vec::new();
    for dir in dirs {
        sources(dir, &mut paths);
    }
    paths.sort();
    assert!(!paths.is_empty(), "no .kh files under {dirs:?}");

    let db = KhoraDatabase::new();
    let files: Vec<SourceFile> = paths
        .iter()
        .map(|p| {
            let text = std::fs::read_to_string(p).expect("the sources should be readable");
            SourceFile::new(&db, p.clone(), text)
        })
        .collect();
    SourceRoot::new(&db, files.clone());

    files
        .iter()
        .flat_map(|f| {
            let path = f.path(&db).display().to_string();
            khora_types::diagnostics(&db, *f)
                .iter()
                .map(|e| format!("{path}: {}", e.message))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Every diagnostic from one program compiled together with `std`.
///
/// The messages below are about a capability, and a capability only exists
/// because `std::core` declares the effect — so unlike the rest of the
/// type-checker's tests these cannot be a single file with nothing behind it.
fn errors_with_std(program: &str) -> Vec<String> {
    errors_with_std_in(&[], program)
}

/// The same, with `others` compiled alongside.
///
/// A missing import is only visible from a *second* module: the name has to
/// arrive in a signature the caller reads without arriving in the caller's
/// scope, and a program that is one file has nowhere for that to happen.
fn errors_with_std_in(others: &[(&str, &str)], program: &str) -> Vec<String> {
    let mut paths = Vec::new();
    sources(&std_dir(), &mut paths);
    paths.sort();

    let db = KhoraDatabase::new();
    let mut files: Vec<SourceFile> = paths
        .iter()
        .map(|p| {
            let text = std::fs::read_to_string(p).expect("the sources should be readable");
            SourceFile::new(&db, p.clone(), text)
        })
        .collect();
    for (name, text) in others {
        files.push(SourceFile::new(&db, PathBuf::from(name), text.to_string()));
    }
    let mine = SourceFile::new(&db, PathBuf::from("program.kh"), program.to_string());
    files.push(mine);
    SourceRoot::new(&db, files);

    khora_types::diagnostics(&db, mine).iter().map(|e| e.message.clone()).collect()
}

/// **A capability offered to a closure is not one it has to use.**
///
/// `nursery(fn () => 1)` was refused with ``nursery: Nursery is required here
/// but not provided`` — about a nursery that was being provided, to a body
/// that did not want it. Every parameter written `with { 'ef | cap: Cap }` had
/// the same effect: a body needing nothing could not be passed where something
/// was on offer.
///
/// The cause was that a lambda's capability row came out *closed*, so it could
/// not absorb a label nobody asked for. The error row beside it has been left
/// open since it was written, with a comment saying why — "a closed row here is
/// what made a mock that cannot fail unusable as an operation declared to
/// fail" — and the same sentence is true one field up.
#[test]
fn a_closure_need_not_use_the_capability_it_is_offered() {
    for body in ["nursery(fn () => 1)!", "bounded_nursery(4, fn () => 1)!", "scoped(fn () => 1)!"] {
        let found = errors_with_std(&format!(
            "module program;\n\
             import std::core::{{ChildFailed, Scope, bounded_nursery, nursery, scoped}};\n\
             pub fn main() -> Int raises ChildFailed {{\n  {body}\n}}\n"
        ));
        assert!(found.is_empty(), "`{body}` should compile: {found:?}");
    }
}

/// And the direction that must keep failing: a body that needs a capability
/// nobody offers is still an error.
///
/// This is what opening the row could have broken. An open tail absorbs what
/// the *caller* has; it does not invent one.
#[test]
fn a_closure_still_cannot_use_a_capability_nobody_has() {
    let found = errors_with_std(
        "module program;\n\
         import std::core::{Clock};\n\
         pub fn main() -> () {\n  let f = fn () => clock.sleep(1);\n  f()\n}\n",
    );
    assert!(!found.is_empty(), "a capability nobody installed is still an error");
}

/// **A capability's type arrives without its name, and the message says so.**
///
/// Importing `nursery` and not `Nursery` gave ``Nursery has no method
/// `adopt` ``, which is false twice: `Nursery` has that operation, and nothing
/// was misspelled. A trait's methods need the trait in scope — Rust's rule,
/// and a defensible one — but a capability is the case where the type can
/// reach a file without anybody naming it, so the reader has no reason to
/// suspect an import.
#[test]
fn a_capability_whose_type_is_unimported_says_to_import_it() {
    let found = errors_with_std(
        "module program;\n\
         import std::core::{ChildFailed, Fiber, nursery, print};\n\
         pub fn main() -> () raises ChildFailed {\n  \
           nursery(fn () => {\n    \
             nursery.spawn(fn () => print(\"child\"));\n  \
           })!;\n\
         }\n",
    );
    assert!(
        found.iter().any(|m| m.contains("`Nursery` is not imported here")
            && m.contains("import std::core::{Nursery};")),
        "the fix is an import and the message should write it out: {found:?}"
    );
}

/// And the same program with the import checks, so the advice is true.
#[test]
fn the_import_the_message_names_is_the_one_that_works() {
    let found = errors_with_std(
        "module program;\n\
         import std::core::{ChildFailed, Fiber, Nursery, nursery, print};\n\
         pub fn main() -> () raises ChildFailed {\n  \
           nursery(fn () => {\n    \
             nursery.spawn(fn () => print(\"child\"));\n  \
           })!;\n\
         }\n",
    );
    assert!(found.is_empty(), "the message's own advice must compile: {found:?}");
}

/// **The direction that must keep failing.** A real misspelling on a type that
/// *is* imported is not an import problem.
///
/// This caught the first version, which asked the trait table alone — an effect
/// is imported into `effects` and not into the traits, so it reported `Nursery`
/// as unimported when it was right there and `adpot` was the mistake.
#[test]
fn a_misspelled_operation_is_still_a_misspelling() {
    let found = errors_with_std(
        "module program;\n\
         import std::core::{ChildFailed, Fiber, Nursery, nursery, print};\n\
         pub fn main() -> () raises ChildFailed {\n  \
           nursery(fn () => {\n    \
             nursery.adpot(Fiber::spawn(fn () => print(\"child\")));\n  \
           })!;\n\
         }\n",
    );
    assert!(
        found.iter().any(|m| m.contains("`Nursery` has no method `adpot`")),
        "a typo is a typo: {found:?}"
    );
    assert!(
        !found.iter().any(|m| m.contains("is not imported here")),
        "and it must not be blamed on an import: {found:?}"
    );
}

/// **A capability shadows a function of the same name**, which is worth saying
/// because the names most likely to collide are exactly the ones that do: a
/// capability is usually called after the function that installs it.
///
/// ``Nursery is not a function`` was true, unhelpful, and about a type the
/// reader never wrote.
#[test]
fn a_capability_shadowing_a_function_says_which_is_which() {
    let found = errors_with_std(
        "module program;\n\
         import std::core::{Nursery, nursery, print};\n\
         fn f() -> () with { nursery: Nursery } {\n  \
           nursery(fn _n => print(\"inside\"));\n\
         }\n\
         pub fn main() -> () { print(\"hi\") }\n",
    );
    assert!(
        found.iter().any(|m| m.contains("`nursery` here is the capability")
            && m.contains("shadows any function of the same name")),
        "the message should name the binding, not just its type: {found:?}"
    );
}

#[test]
fn the_standard_library_type_checks() {
    let found = errors_under(&[std_dir()]);
    assert!(found.is_empty(), "std/ does not type check:\n  {}", found.join("\n  "));
}

/// The phase 4 exit criterion, minus serving a request.
///
/// `examples/risk_analyzer` is the program the whole design was written
/// against: capabilities, a fallible service, `catch` discharging half an error
/// row, a router carrying its handlers' requirements, a named context
/// installing three services at once. It type checking is the claim that the
/// pieces fit together, and it is worth a test precisely because every one of
/// those pieces has a unit test that passed while this did not.
///
/// **This reported clean for a long time while it was not.** `ai.extract` was
/// declared `forall <A: Extract> . (Prompt, A::Spec) -> A`, the checker had
/// nowhere to put the `A`, and the `Unknown` it produced agreed with everything
/// downstream — the same way entry 24's test was green. Errata 40 and 41 are
/// that story, the `Unknown` audit is what ended it, and
/// `docs/design/polymorphic-operations.md` is the decision that made the
/// program true rather than the test lenient.
///
/// `packages/` is in each source set because `examples/ledger_service` depends
/// on `postgres`. A real build resolves that through the manifest; this test
/// has no resolver, so it is handed the whole tree.
///
/// **One example at a time**, which it did not used to be. All four went into
/// a single compilation, and two of them declare `module main;` — so the test
/// was asserting that a file set no build would ever produce type checks, and
/// it only passed because a module declared in two files was an error nothing
/// reported. Checking them together also meant a name in one example could
/// satisfy a reference in another, which is the opposite of what this asserts.
#[test]
fn the_reference_application_type_checks() {
    let examples = repo_dir().join("examples");
    let mut checked = 0;
    for entry in std::fs::read_dir(&examples).expect("examples/ should exist").flatten() {
        let example = entry.path();
        if !example.is_dir() {
            continue;
        }
        checked += 1;
        let found = errors_under(&[std_dir(), example.clone(), repo_dir().join("packages")]);
        assert!(
            found.is_empty(),
            "{} does not type check:\n  {}",
            example.display(),
            found.join("\n  ")
        );
    }
    assert!(checked >= 4, "expected every example to be checked, saw {checked}");
}

/// The pieces that make `std::core` worth having, so that losing one is a test
/// failure rather than a quiet regression in a file nobody reads.
#[test]
fn the_standard_library_declares_what_it_promises() {
    let text = std::fs::read_to_string(std_dir().join("core.kh")).expect("std/core.kh");
    for expected in [
        // Comparison, and the three-way answer that decides all six operators.
        "pub type Ordering",
        "pub trait Eq",
        "pub trait Ord: Eq",
        "pub trait Show",
        // Optional values and failures.
        "pub type Option<A>",
        "pub type Result<A, E>",
        "impl<A> Option<A>",
        "impl<A, E> Result<A, E>",
        // Containers and iteration.
        "pub type Array<A>",
        "pub type Map<K, V>",
        "pub type Chain<K, V>",
        // A map's key is any type with a `Hash`, which is what having bytes
        // was for: before them, a `String` could not be one.
        "pub trait Hash: Eq",
        "impl Hash for String",
        "pub type List<A>",
        "pub type Step<S, A>",
        "pub trait Iterator",
        "impl Iterator for Range",
        "impl<A> Iterator for List<A>",
        // The reason higher-kinded types are a non-negotiable.
        "pub trait Functor",
        "pub trait Applicative: Functor",
        "pub trait Traversable: Functor",
        "impl Traversable for Option",
        "impl Traversable for List",
        // The scalars show, which is what a derived `Show` on a record of them
        // calls. Without these `derive(Show)` was correctly refused everywhere.
        "impl Show for Int",
        "impl Show for Bool",
        "impl Show for String",
        // Shared state, and the ordered map that can go in it.
        "pub type Shared<A>",
        "pub type Dict<K, V>",
        "pub type Pair<K, V>",
        // The growable one. `Array::empty` is what made it possible to hold an
        // `Array<A>` rather than an `Array<Option<A>>`, and a hundred integers
        // two objects rather than a hundred and three.
        "pub type Vector<A>",
        "fn empty() -> Array<A>",
    ] {
        assert!(text.contains(expected), "std/core.kh no longer declares `{expected}`");
    }
}

/// **`derive(Decode)` and `derive(Encode)` are ordinary impls.** A record, a
/// variant, an enum, a newtype, a generic record and a type that mentions
/// itself all derive; the generated text reaches everything as `Schema::..`,
/// `Fields::..`, `Raw::..`, `List::..` and `Decode::schema()`, so a function
/// in the deriving file called `field` or `schema` captures nothing.
#[test]
fn a_schema_derives_from_the_declaration() {
    let found = errors_with_std(
        "module m;\n\
         import std::core::{List, Option, Redacted};\n\
         import std::decimal::{Decimal};\n\
         import std::schema::{Decode, Encode};\n\
         fn field(key: String) -> String { key }\n\
         fn schema() -> Int { 1 }\n\
         derive(Decode, Encode)\n\
         pub type Listen = { pub host: String, pub port: Int };\n\
         derive(Decode, Encode)\n\
         pub type Mode = | Local | Remote(url: String);\n\
         derive(Decode, Encode)\n\
         pub type Level = | Debug | Info;\n\
         derive(Decode)\n\
         pub type Settings = { pub listen: Listen, pub password: Redacted<String>, \
         pub debug: Option<Bool>, pub rate: Decimal, pub tags: List<String>, pub mode: Mode };\n\
         derive(Decode, Encode)\n\
         pub type UserId = pub Int;\n\
         derive(Decode, Encode)\n\
         pub type Wrapper<A> = { pub value: A, pub count: Int };\n\
         derive(Decode, Encode)\n\
         pub type Tree = { pub label: String, pub children: List<Tree> };\n\
         derive(Decode)\n\
         pub type Branch = { pub leaves: List<Leaf> };\n\
         derive(Decode)\n\
         pub type Leaf = { pub back: Option<Branch>, pub name: String };\n\
         pub fn main() -> Int { 0 }\n",
    );
    assert!(found.is_empty(), "{found:?}");
}

/// **A record holding a secret reads and does not write.** `derive(Decode)`
/// is accepted because `Redacted` decodes, through `secret`; `derive(Encode)`
/// is refused at the derive line by the per-field check, which is where the
/// build should stop.
#[test]
fn a_secret_derives_decode_and_refuses_encode() {
    let found = errors_with_std(
        "module m;\n\
         import std::core::{Redacted};\n\
         import std::schema::{Decode, Encode};\n\
         derive(Decode, Encode)\n\
         pub type Leak = { pub password: Redacted<String> };\n\
         pub fn main() -> Int { 0 }\n",
    );
    assert!(
        found.iter().any(|m| m.contains("`derive(Encode)` needs every field to implement `Encode`")
            && m.contains("`password`")
            && m.contains("Redacted<String>")),
        "{found:?}"
    );
    assert!(!found.iter().any(|m| m.contains("derive(Decode)")), "{found:?}");
}

/// A positional payload has no name to key the wire by, and the name is not
/// the compiler's to invent.
#[test]
fn a_positional_payload_cannot_derive_a_schema() {
    let found = errors_with_std(
        "module m;\n\
         import std::schema::{Decode};\n\
         derive(Decode)\n\
         pub type Figure = | Circle(Int) | Square(side: Int);\n\
         pub fn main() -> Int { 0 }\n",
    );
    assert!(
        found.iter().any(|m| m.contains("the payload of `Circle` has no field names")),
        "{found:?}"
    );
}

/// The hint names the trait's home, which is not `std::core` for every trait.
#[test]
fn a_missing_schema_import_names_std_schema() {
    let found = errors_with_std(
        "module m;\n\
         derive(Decode)\n\
         pub type Listen = { host: String };\n\
         pub fn main() -> Int { 0 }\n",
    );
    assert!(found.iter().any(|m| m.contains("import it from `std::schema`")), "{found:?}");
}

/// The program every `struct` diagnostic is read against: two records with
/// the same labels, so nothing can be found by its labels alone.
const STRUCT_HEAD: &str = "module m;\n\
    import std::core::{Option, Result, Validated};\n\
    import std::schema::{Fields, Raw, Rejection, Schema, int, string, struct};\n\
    pub type Listen = { host: String, port: Int };\n\
    pub type Other = { host: String, port: Int };\n\
    pub fn main() -> Int { 0 }\n";

/// **`struct({ .. })` resolves the way a record literal does.** From the
/// declared return type, from an annotation, from a parameter; and an alias
/// of the import is still the rewrite.
#[test]
fn a_struct_literal_is_resolved_by_the_expected_type() {
    let found = errors_with_std(&format!(
        "{STRUCT_HEAD}\
         fn by_return() -> Schema<Listen> {{ struct({{ host: string(), port: int() }}) }}\n\
         fn by_annotation() -> Int {{ let s: Schema<Other> = struct({{ host: string(), port: int() }}); 0 }}\n\
         fn take(s: Schema<Listen>) -> Int {{ 0 }}\n\
         fn by_argument() -> Int {{ take(struct({{ host: string(), port: int() }})) }}\n"
    ));
    assert!(found.is_empty(), "{found:?}");

    let aliased = errors_with_std(
        "module m;\n\
         import std::schema::{Schema, int, string, struct as record};\n\
         pub type Listen = { host: String, port: Int };\n\
         fn s() -> Schema<Listen> { record({ host: string(), port: int() }) }\n\
         pub fn main() -> Int { 0 }\n",
    );
    assert!(aliased.is_empty(), "{aliased:?}");
}

/// Every way of getting it wrong has its own sentence, at the place that is
/// wrong: a schema of the wrong type at the schema, a missing or extra field
/// against the record the signature named, an ambiguous literal at the call.
#[test]
fn a_struct_literal_says_what_is_wrong_with_it() {
    let cases: [(&str, &str); 7] = [
        (
            "fn f() -> Schema<Listen> { struct({ host: string(), port: string() }) }",
            "field `port`: expected `Int`, found `String`",
        ),
        (
            "fn f() -> Schema<Listen> { struct({ host: string() }) }",
            "this `Listen` is missing `port`",
        ),
        (
            "fn f() -> Schema<Listen> { struct({ host: string(), port: int(), debug: int() }) }",
            "`Listen` has no field `debug`",
        ),
        (
            "fn f() -> Int { let s = struct({ host: string(), port: int() }); 0 }",
            "these fields fit `Listen` and `Other`",
        ),
        (
            "fn f(fields: Fields<Listen>) -> Schema<Listen> { struct(fields) }",
            "`struct` takes a record literal with one schema per field",
        ),
        (
            "fn f(fields: Fields<Listen>) -> Schema<Listen> { fields |> struct }",
            "cannot be piped into",
        ),
        (
            "fn f() -> Schema<Listen> { struct({ host: string(), host: string() }) }",
            "`host` is given twice in this `struct`",
        ),
    ];
    for (program, needle) in cases {
        let found = errors_with_std(&format!("{STRUCT_HEAD}{program}\n"));
        assert!(
            found.iter().any(|m| m.contains(needle)),
            "expected {needle:?} for `{program}`, got {found:?}"
        );
    }
}

/// **An impl that lives apart from its type still arrives.** `impl Encode for
/// Json` is written in `std::schema`, because `std::json` cannot import it;
/// a file that imports `Json` and, from `std::schema`, only `Rejection`
/// learns of `Encode` through `impl Encode for Rejection`, and that must
/// bring the trait's other impls with it, or the bound on `Response::json`
/// is strict against one impl and `Json` is refused as not implementing a
/// trait it implements.
#[test]
fn a_trait_that_arrives_with_a_type_brings_its_other_impls() {
    let found = errors_with_std(
        "module m;\n\
         import std::core::{List, Map, Show, Validated};\n\
         import std::db::{Row};\n\
         import std::json::{Json};\n\
         import std::net::http::{Response};\n\
         import std::schema::{Rejection, int, list};\n\
         fn answer() -> Response { Response::json(200, Json::Object(Map::new())) }\n\
         fn numbers(rows: List<Row>) -> Validated<List<Int>, Rejection> {\n\
           list(int()).decode(Row::sequence(rows))\n\
         }\n\
         pub fn main() -> Int { 0 }\n",
    );
    assert!(found.is_empty(), "{found:?}");
}

/// A `${..}` hole on a `std` type the program never imported names the import.
///
/// This is the reproducer as it was reported, against the real `std::decimal`:
/// a module returns a `Decimal`, a caller prints it, and the caller is told
/// ``Decimal` has no `Show`, so it cannot go in a `${..}` hole. Write
/// `derive(Show)` on it, or `impl Show for Decimal``. `std::decimal` writes
/// `impl Show for Decimal`, so the claim is false; and the offered remedy does
/// not compile, since the `impl` names a type that is no more in scope than
/// the value was. `import std::decimal::{Decimal}` is the whole fix, and it
/// was the one thing the message did not say.
///
/// Kept here rather than beside the single-file cases because only a program
/// compiled with `std` has a type whose impl is real and whose import is not.
#[test]
fn a_show_hole_on_an_unimported_std_type_names_the_import() {
    const OTHER: (&str, &str) = (
        "other.kh",
        "module other;\n\
         import std::decimal::{Decimal};\n\
         pub fn one() -> Decimal { Decimal::of_int(1) }\n",
    );

    let found = errors_with_std_in(
        &[OTHER],
        "module program;\n\
         import other::{one};\n\
         pub fn f() -> String { \"${one()}\" }\n",
    );
    assert!(
        found.iter().any(|e| e.contains("`Decimal` is not in scope here")
            && e.contains("add it to an `import`")),
        "expected the import to be named, got {found:?}"
    );
    assert!(
        !found.iter().any(|e| e.contains("has no `Show`")),
        "`std::decimal` writes `impl Show for Decimal`: {found:?}"
    );

    // With the import there is nothing to say.
    let imported = errors_with_std_in(
        &[OTHER],
        "module program;\n\
         import other::{one};\n\
         import std::decimal::{Decimal};\n\
         pub fn f() -> String { \"${one()}\" }\n",
    );
    assert!(imported.is_empty(), "expected no errors once imported, got {imported:?}");
}

/// **`+`, `-`, `*` and unary `-` on two `Decimal`s check**, and are the
/// methods: an operator answers a `Decimal`, so it chains and compares.
#[test]
fn decimal_arithmetic_operators_check() {
    let found = errors_with_std(
        "module program;\n\
         import std::decimal::{Decimal};\n\
         pub fn total(price: Decimal, count: Decimal, off: Decimal) -> Decimal {\n\
           let gross = price * count + 1.50d;\n\
           let net = gross - off;\n\
           -(-net)\n\
         }\n\
         pub fn over(a: Decimal, b: Decimal) -> Bool { a + b > a * b }\n",
    );
    assert!(found.is_empty(), "{found:?}");
}

/// **Mixing a `Decimal` with an `Int` is refused, and says how to make the
/// `Int` a `Decimal`.** `price + 1` is not a conversion Khora does silently
/// for any pair of number types, and the plain mismatch -- "expected
/// `Decimal`, found `Int`" -- names the problem and not the one-word fix.
#[test]
fn decimal_plus_int_names_of_int() {
    for (written, wrong) in [
        ("price + 1", "Int"),
        ("price * count", "Int"),
        ("price - 1.5", "Float"),
    ] {
        let found = errors_with_std(&format!(
            "module program;\n\
             import std::decimal::{{Decimal}};\n\
             pub fn f(price: Decimal, count: Int) -> Decimal {{ {written} }}\n"
        ));
        assert!(
            found.iter().any(|e| e.contains("`Decimal` arithmetic takes two `Decimal`s")
                && e.contains(&format!("found `{wrong}`"))
                && e.contains("Decimal::of_int")),
            "`{written}`: {found:?}"
        );
    }
    // And with the `Int` on the left: the left operand decides the
    // arithmetic, so this is `Int` arithmetic meeting a `Decimal`.
    let found = errors_with_std(
        "module program;\n\
         import std::decimal::{Decimal};\n\
         pub fn f(price: Decimal) -> Int { 1 + price }\n",
    );
    assert!(
        found.iter().any(|e| e.contains("Decimal::of_int")),
        "`1 + price`: {found:?}"
    );
}

/// **A program's own `Decimal` is not `std::decimal`'s**, and an operator on
/// it is refused as on any record: nothing promises it an `add`.
#[test]
fn a_local_decimal_has_no_operators() {
    let found = errors_with_std(
        "module program;\n\
         type Decimal = { units: Int };\n\
         pub fn f(a: Decimal, b: Decimal) -> Decimal { a + b }\n",
    );
    assert!(
        found.iter().any(|e| e.contains("expected `Int`, found `Decimal`")),
        "{found:?}"
    );
    assert!(!found.iter().any(|e| e.contains("Decimal::of_int")), "{found:?}");
}

/// **`/` on `Decimal` is refused, and names `Decimal::divide` and why.** A
/// quotient usually has no exact decimal form, so there is no answer for an
/// operator to give without a scale and a rounding nobody wrote.
#[test]
fn decimal_division_operator_names_divide() {
    for op in ["/", "%"] {
        let found = errors_with_std(&format!(
            "module program;\n\
             import std::decimal::{{Decimal}};\n\
             pub fn f(a: Decimal, b: Decimal) -> Decimal {{ a {op} b }}\n"
        ));
        assert!(
            found.iter().any(|e| e.contains(&format!("`{op}`"))
                && e.contains("Decimal::divide(a, b, scale, rounding)")
                && e.contains("scale")
                && e.contains("rounding")),
            "`{op}`: {found:?}"
        );
    }
}

/// A tuple pattern in a `for` reports once, and does not go on to describe the
/// desugaring.
///
/// `for pat in it` becomes `match it.next() { Step::Yield($rest, pat) => .. }`
/// (`khora_hir::body::desugar::lower_for`), so a `pat` that does not fit the
/// item type is reported twice: once as itself, and once as a hole in the
/// coverage of a `match` the reader did not write. `Dict::entries` yields a
/// `Pair`, and destructuring it as a tuple used to give
///
/// ```text
/// error: this pattern takes a value apart into 2 pieces, but
///        `Pair<String, Int>` is not a tuple
/// error: this `match` is not exhaustive: pattern `Yield(_, Pair(_, _))`
///        not covered
/// ```
///
/// The second names a `match`, a `Yield` and a shape that appear nowhere in
/// the source or the documentation. The first error is the whole truth.
#[test]
fn a_bad_for_pattern_does_not_leak_the_desugaring() {
    let found = errors_with_std(
        "module program;\n\
         import std::core::{Dict, Step, Iterator, Pair, Show};\n\
         pub fn f(d: Dict<String, Int>) -> Int {\n\
           for (k, v) in Dict::entries(d) { let _ = k; let _ = v; };\n\
           0\n\
         }\n",
    );
    assert!(
        found.iter().any(|e| e.contains("is not a tuple")),
        "the real mistake should still be reported, got {found:?}"
    );
    assert!(
        !found.iter().any(|e| e.contains("is not exhaustive")),
        "the desugaring's own `match` was described to the reader: {found:?}"
    );
}

/// A `raises` clause naming a type that is not imported reports the missing
/// name, and does not go on to compare the phantom to the real one.
///
/// `stdlib/api/env.md`'s worked example omits `EnvError` from its import, and
/// the compiler answered twice:
///
/// ```text
/// error: cannot find type `EnvError` in this scope; nothing declared or
///        imported here goes by that name
/// error: `variable_or` cannot be called here: expected `EnvError`, found
///        `std::env::EnvError`
/// ```
///
/// The second is the phantom the first left behind, printed qualified because
/// the two spell alike — so a reader is shown one type disagreeing with
/// itself. Nothing can be done about it except the thing the first line
/// already says.
#[test]
fn an_unresolved_error_type_is_not_compared_to_the_real_one() {
    let found = errors_with_std(
        "module program;\n\
         import std::env::{Env, variable_or};\n\
         import std::core::{Option, Int};\n\
         pub fn port() -> Int with { env: Env } raises EnvError {\n\
           match Int::of_string(variable_or(\"PORT\", \"8080\")!) {\n\
             Option::Some(n) => n,\n\
             Option::None => 8080,\n\
           }\n\
         }\n",
    );
    assert!(
        found.iter().any(|e| e.contains("cannot find type `EnvError`")),
        "the missing import should still be reported, got {found:?}"
    );
    assert!(
        !found.iter().any(|e| e.contains("cannot be called here")),
        "the phantom was compared to the real type: {found:?}"
    );

    // With the import there is nothing left to say, which is what makes the
    // one remaining error the whole story.
    let imported = errors_with_std(
        "module program;\n\
         import std::env::{Env, EnvError, variable_or};\n\
         import std::core::{Option, Int};\n\
         pub fn port() -> Int with { env: Env } raises EnvError {\n\
           match Int::of_string(variable_or(\"PORT\", \"8080\")!) {\n\
             Option::Some(n) => n,\n\
             Option::None => 8080,\n\
           }\n\
         }\n",
    );
    assert!(imported.is_empty(), "expected no errors once imported, got {imported:?}");
}

/// **An operation is reached through the binding, and the message says so.**
///
/// `Env::arguments()` is the shape the generated API pages invite: they list
/// the operations under `pub effect Env` and the binding's name appears
/// nowhere on the page. The answer used to be "`Env` has no constructor or
/// function named `arguments`", which is true and leaves the reader with
/// nothing to type. Found by an agent building a program from the public
/// documentation.
#[test]
fn an_operation_called_on_its_effect_says_how_to_call_it() {
    let found = errors_with_std(
        "module program;\n\
         import std::env::{Env};\n\
         pub fn main() -> Int { with { env: Env::real() } { Env::arguments(); }; 0 }\n",
    );
    assert!(
        found.iter().any(|e| e.contains("write `env.arguments(..)`")),
        "the message has to say what to type: {found:?}"
    );
}

/// And a *constructor* on the same effect is still an ordinary call, or the
/// message above would land on `Env::real()` and be wrong about it.
#[test]
fn a_constructor_on_an_effect_is_not_that_mistake() {
    let found = errors_with_std(
        "module program;\n\
         import std::env::{Env, EnvError, variable_or};\n\
         pub fn main() -> Int raises EnvError {\n\
           with { env: Env::real() } { let _ = variable_or(\"HOME\", \"\")!; };\n\
           0\n\
         }\n",
    );
    assert!(found.is_empty(), "a constructor on an effect is an ordinary call: {found:?}");
}

/// **A case name written bare in a `for` is refused**, the element pattern
/// and one nested in it alike. Here because a `for` needs `std::core`'s
/// `Step` and `Iterator`; the rest of the bare-name rule is tested in
/// `bare_patterns.rs` without `std`. 0.3.0 ran the first loop's body for
/// every color, with `Red` bound to each.
#[test]
fn a_bare_case_name_in_a_for_is_refused() {
    let found = errors_with_std(
        "module program;\n\
         import std::core::{print, List, Step, Iterator};\n\
         type Color = | Red | Green | Blue;\n\
         pub fn main() -> Int {\n\
           for Red in [Color::Green, Color::Blue] { print(\"red?\"); }\n\
           for (Blue, n) in [(Color::Green, 1)] { print(\"${n}\"); }\n\
           0\n\
         }\n",
    );
    assert!(found.iter().any(|e| e.contains("`Red` is a case of `Color`")), "{found:?}");
    assert!(found.iter().any(|e| e.contains("`Blue` is a case of `Color`")), "{found:?}");
}

/// **`bounded_nursery` with a literal limit below 1 is refused where it is
/// written.** A nursery with no room is a bug in the program, and `nursery` is
/// the one without a limit. The same for `Fibers::bounded`. A limit computed at
/// run time compiles; the runtime traps on it, naming the value.
#[test]
fn a_literal_nursery_limit_below_one_is_a_compile_error() {
    for call in [
        "bounded_nursery(0, fn () => 1)!",
        "bounded_nursery(-1, fn () => 1)!",
        // In any base: the limit is the number written.
        "bounded_nursery(0x0, fn () => 1)!",
        "bounded_nursery(-0b1, fn () => 1)!",
        "{ let _ = Fibers::bounded(0); 1 }",
    ] {
        let found = errors_with_std(&format!(
            "module program;\n\
             import std::core::{{ChildFailed, Fibers, bounded_nursery}};\n\
             pub fn main() -> Int raises ChildFailed {{\n  {call}\n}}\n"
        ));
        assert!(
            found.iter().any(|m| m.contains("`bounded_nursery` needs a limit of at least 1")
                && m.contains("`nursery` is the one without a limit")),
            "`{call}` should be refused: {found:?}"
        );
    }
    for call in [
        "bounded_nursery(1, fn () => 1)!",
        "bounded_nursery(0x1, fn () => 1)!",
        "bounded_nursery(limit(), fn () => 1)!",
    ] {
        let found = errors_with_std(&format!(
            "module program;\n\
             import std::core::{{ChildFailed, bounded_nursery}};\n\
             fn limit() -> Int {{ 0 }}\n\
             pub fn main() -> Int raises ChildFailed {{\n  {call}\n}}\n"
        ));
        assert!(found.is_empty(), "`{call}` should compile: {found:?}");
    }
}

/// **A router's connection limit below 1 is refused where it is written**,
/// as a nursery's is: it is the limit of the nursery the router serves in.
/// Written called or piped; a limit computed at run time compiles, and the
/// runtime traps on it.
#[test]
fn a_literal_connection_limit_below_one_is_a_compile_error() {
    let program = |call: &str| {
        format!(
            "module program;\n\
             import std::net::http::{{Router}};\n\
             fn limit() -> Int {{ 0 }}\n\
             pub fn main() -> Int {{\n  let _ = {call};\n  0\n}}\n"
        )
    };
    for call in [
        "Router::serving_at_most(Router::new(), 0)",
        "Router::new() |> Router::serving_at_most(-3)",
    ] {
        let found = errors_with_std(&program(call));
        assert!(
            found.iter().any(|m| m.contains("`Router::serving_at_most` needs a limit of at least 1")),
            "`{call}` should be refused: {found:?}"
        );
    }
    for call in [
        "Router::serving_at_most(Router::new(), 1)",
        "Router::new() |> Router::serving_at_most(limit())",
    ] {
        let found = errors_with_std(&program(call));
        assert!(found.is_empty(), "`{call}` should compile: {found:?}");
    }
}

/// **`race([])` is refused where it is written.** A race over no branches
/// has no answer to wait for. A list built at run time compiles; the runtime
/// traps on an empty one.
#[test]
fn a_literal_empty_race_is_a_compile_error() {
    let found = errors_with_std(
        "module program;\n\
         import std::core::{List, SharedFn, race};\n\
         pub fn main() -> Int {\n  race([])!\n}\n",
    );
    assert!(
        found
            .iter()
            .any(|m| m.contains("`race` needs at least one branch, and this list is empty")),
        "`race([])` should be refused: {found:?}"
    );
    for call in ["race([SharedFn::of(fn _ => 1)])!", "race(some())!"] {
        let found = errors_with_std(&format!(
            "module program;\n\
             import std::core::{{List, SharedFn, race}};\n\
             fn some() -> List<SharedFn<(), Int, {{}}>> {{ List::Nil }}\n\
             pub fn main() -> Int {{\n  {call}\n}}\n"
        ));
        assert!(found.is_empty(), "`{call}` should compile: {found:?}");
    }
}

/// **`nursery.spawn` checks its body as `Fiber::spawn` does.** The body is
/// started on another fiber, so a `mut` record it closes over is a race, and
/// it is refused at the call that starts it.
#[test]
fn a_nursery_spawn_cannot_capture_a_mutable_record() {
    let found = errors_with_std(
        "module program;\n\
         import std::core::{ChildFailed, Nursery, nursery};\n\
         type Counter = { mut n: Int };\n\
         pub fn main() -> () raises ChildFailed {\n  \
           let c: Counter = { n: 0 };\n  \
           nursery(fn () => {\n    \
             nursery.spawn(fn () => { c.n = c.n + 1; });\n  \
           })!;\n\
         }\n",
    );
    assert!(
        found.iter().any(|m| m.contains("`c` cannot be handed to another fiber")),
        "a mutable capture crossing through `nursery.spawn` should be refused: {found:?}"
    );
}

/// **`Fibers::spawn` refuses a closure that arrived under a name**, which is
/// `Fiber::spawn`'s rule: what such a closure captured was decided somewhere
/// the check cannot see. A `handler for Nursery` forwarding its `spawn`
/// operation's parameter is the one exception, because `nursery.spawn` checked
/// that closure where it was written.
#[test]
fn fibers_spawn_refuses_a_closure_value_but_not_a_nursery_handler() {
    let found = errors_with_std(
        "module program;\n\
         import std::core::{Fibers};\n\
         pub fn main() -> () {\n  \
           let crew = Fibers::open();\n  \
           let work = fn () => ();\n  \
           Fibers::spawn(crew, work);\n  \
           let _ = Fibers::wait(crew);\n\
         }\n",
    );
    assert!(
        found.iter().any(|m| m.contains("has to be a closure written here or a named function")),
        "a closure value handed to `Fibers::spawn` should be refused: {found:?}"
    );
    let found = errors_with_std(
        "module program;\n\
         import std::core::{Fibers, Nursery, print};\n\
         pub fn main() -> () {\n  \
           let crew = Fibers::open();\n  \
           with { nursery: handler for Nursery { spawn: fn work => Fibers::spawn(crew, work) } } {\n    \
             nursery.spawn(fn () => print(\"child\"));\n    \
           };\n  \
           let _ = Fibers::wait(crew);\n\
         }\n",
    );
    assert!(found.is_empty(), "a nursery handler's own forwarding should compile: {found:?}");
}

/// **A right-hand `Decimal` or `Float` settles an unannotated left
/// operand**, as a right-hand `String` already settled `+`. In `fn x => x +
/// 1.5d` nothing has said what `x` is when the `+` is read, and defaulting it
/// to `Int` refused a line with nothing wrong in it ("expected `Int`, found
/// `Decimal`"). Curried, the right operand is a variable too, and the
/// application settles both.
#[test]
fn a_right_hand_decimal_or_float_settles_an_unannotated_left() {
    let found = errors_with_std(
        "module program;\n\
         import std::decimal::{Decimal};\n\
         fn apply(f: (Decimal, Decimal) -> Decimal, a: Decimal, b: Decimal) -> Decimal { f(a, b) }\n\
         pub fn d1() -> Decimal { let addv = fn x => x + 1.5d; addv(1d) }\n\
         pub fn d2() -> Decimal { let subv = fn x => x - 0.25d; let mulv = fn x => x * 2d; mulv(subv(1d)) }\n\
         pub fn d3() -> Decimal { apply(fn (x, y) => x * y, 1.5d, 2.25d) }\n\
         pub fn f1() -> Float { let addf = fn x => x + 1.5; addf(1.0) }\n\
         pub fn f2() -> Float { let mulf = fn x => x * 2.0; mulf(3.0) }\n",
    );
    assert!(found.is_empty(), "{found:?}");
}

/// **And a right-hand `Int` still makes it `Int`**: the settling above is
/// for what the right operand knows, not a change of default.
#[test]
fn a_right_hand_int_still_settles_int() {
    let found = errors_with_std(
        "module program;\n\
         pub fn i1() -> Int { let inc = fn x => x + 1; inc(41) }\n",
    );
    assert!(found.is_empty(), "{found:?}");
    let refused = errors_with_std(
        "module program;\n\
         pub fn i2() -> Float { let inc = fn x => x + 1; inc(1.5) }\n",
    );
    assert!(
        refused.iter().any(|m| m.contains("`Int`") && m.contains("`Float`")),
        "`x + 1` made `x` an `Int`, so a `Float` argument is refused: {refused:?}"
    );
}
