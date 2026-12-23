#![cfg(feature = "llvm")]

//! Compiling and linking a program made of several modules.
//!
//! Whole-program, not separate compilation: a generic function is compiled by
//! substituting its type arguments into its *body*, so every module's source
//! has to be present at once. The same constraint C++ templates and Rust
//! generics have, and the reason a symbol carries the module that defines it.

use crate::harness;

use std::path::PathBuf;
use std::process::Command;

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

struct Ran {
    stdout: String,
    code: Option<i32>,
}

/// Compiles every `(name, source)` as one program and runs it.
fn run(test: &str, modules: &[(&str, &str)]) -> Ran {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(test);
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "program.exe" } else { "program" });
    let _ = std::fs::remove_file(&exe);

    let db = KhoraDatabase::new();
    let files: Vec<SourceFile> = modules
        .iter()
        .map(|(name, source)| {
            SourceFile::new(&db, dir.join(format!("{name}.kh")), source.to_string())
        })
        .collect();
    let root = SourceRoot::new(&db, files);

    if let Err(errors) = khora_codegen_llvm::compile(&db, root, &exe) {
        let messages: Vec<&str> = errors.iter().map(|e| e.message.as_str()).collect();
        panic!("compiling `{test}` failed:\n  {}", messages.join("\n  "));
    }

    let output = Command::new(&exe).output().expect("the program should run");
    Ran {
        stdout: String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        code: output.status.code(),
    }
}

const LIB: (&str, &str) = (
    "lib",
    "module demo::lib;
pub type Option<A> = | Some(value: A) | None;
pub type Step<S, A> = | Yield(state: S, item: A) | Done;
pub type Range = | Of(from: Int, to: Int);

pub fn double(x: Int) -> Int { x * 2 }

pub trait Iterator {
  type Item;
  fn next(self) -> Step<Self, Self::Item>;
}

impl Iterator for Range {
  type Item = Int;
  fn next(self) -> Step<Range, Int> {
    match self {
      Range::Of(from, to) => if from >= to {
        Step::Done
      } else {
        Step::Yield(Range::Of(from + 1, to), from)
      },
    }
  }
}

impl<A> Option<A> {
  pub fn unwrap_or(self, fallback: A) -> A {
    match self { Option::Some(v) => v, Option::None => fallback }
  }
}
",
);

#[test]
fn a_concrete_function_is_callable_across_modules() {
    let ran = run(
        "cross_concrete",
        &[
            LIB,
            (
                "main",
                "module demo::main;
import demo::lib::{double};
fn print(value: Int);
fn main() -> Int { print(double(21)); 0 }
",
            ),
        ],
    );
    assert_eq!(ran.stdout, "42\n");
    assert_eq!(ran.code, Some(0));
}

/// **Two types of one name, one of them aliased.** `Tone::Dark` found nothing,
/// and the wrong `Dark` would be a wrong tag and a payload that is not there.
#[test]
fn the_cases_of_an_aliased_type_are_built_and_matched() {
    let ran = run(
        "aliased_cases",
        &[
            (
                "paint",
                "module demo::paint;
pub type Shade = | Dark | Light(n: Int);
pub type Uid = pub Int;
pub type Tin<A> = | Full(a: A) | Empty;
pub fn dark() -> Shade { Shade::Dark }
",
            ),
            (
                "wall",
                "module demo::wall;
pub type Shade = | Pale | Dark(n: Int);
",
            ),
            (
                "main",
                "module demo::main;
import demo::paint::{Shade as Tone, Uid as Key, Tin as Can, dark};
import demo::wall::{Shade};
fn print(value: Int);
fn tone(t: Tone) -> Int { match t { Tone::Dark => 1, Tone::Light(n) => n } }
fn shade(s: Shade) -> Int { match s { Shade::Dark(n) => n, Shade::Pale => 2 } }
fn key(k: Key) -> Int { match k { Key(n) => n } }
fn can(c: Can<Tone>) -> Int { match c { Can::Full(t) => tone(t), Can::Empty => 0 } }
fn main() -> Int {
  print(tone(dark()));
  print(tone(Tone::Light(20)));
  print(shade(Shade::Dark(30)));
  print(shade(Shade::Pale));
  print(key(Key(40)));
  print(can(Can::Full(Tone::Light(50))));
  0
}
",
            ),
        ],
    );
    assert_eq!((ran.stdout.as_str(), ran.code), ("1\n20\n30\n2\n40\n50\n", Some(0)));
}

/// The case separate compilation cannot serve: the body has to be specialized
/// at the *use* site, in a module that never declared it.
#[test]
fn a_generic_method_is_instantiated_across_modules() {
    let ran = run(
        "cross_generic",
        &[
            LIB,
            (
                "main",
                "module demo::main;
import demo::lib::{Option};
fn print(value: Int);
fn main() -> Int {
  print(Option::Some(41).unwrap_or(0) + 1);
  print(Option::None.unwrap_or(99));
  // A third instantiation, at `Bool`, observed through an `if`.
  print(if Option::Some(true).unwrap_or(false) { 7 } else { 0 });
  0
}
",
            ),
        ],
    );
    assert_eq!(ran.stdout, "42\n99\n7\n", "three instantiations of one imported method");
    assert_eq!(ran.code, Some(0));
}

/// `for` desugars to `Iterator::next` and `Step`, which arrive by import.
#[test]
fn a_for_loop_iterates_an_imported_type() {
    let ran = run(
        "cross_for",
        &[
            LIB,
            (
                "main",
                "module demo::main;
import demo::lib::{Step, Range, Iterator};
fn print(value: Int);
fn main() -> Int {
  let mut total = 0;
  for n in Range::Of(1, 6) {
    total = total + n;
  }
  print(total);
  0
}
",
            ),
        ],
    );
    assert_eq!(ran.stdout, "15\n");
    assert_eq!(ran.code, Some(0));
}

/// Two modules may each declare a `helper`. Symbols carry the module that
/// defines them, so both are emitted and neither is silently renamed.
#[test]
fn two_modules_may_declare_the_same_name() {
    let ran = run(
        "cross_collide",
        &[
            (
                "a",
                "module demo::a;
pub fn helper() -> Int { 1 }
",
            ),
            (
                "b",
                "module demo::b;
pub fn helper() -> Int { 2 }
",
            ),
            (
                "main",
                "module demo::main;
import demo::a::{helper as first};
import demo::b::{helper as second};
fn print(value: Int);
fn main() -> Int { print(first()); print(second()); 0 }
",
            ),
        ],
    );
    assert_eq!(ran.stdout, "1\n2\n", "each module's `helper` is its own function");
    assert_eq!(ran.code, Some(0));
}

/// One instantiation asked for by two modules is emitted once, not twice under
/// names LLVM would silently disambiguate.
#[test]
fn one_instantiation_shared_by_two_modules_is_emitted_once() {
    let ran = run(
        "cross_shared",
        &[
            LIB,
            (
                "one",
                "module demo::one;
import demo::lib::{Option};
pub fn take(o: Option<Int>) -> Int { o.unwrap_or(1) }
",
            ),
            (
                "two",
                "module demo::two;
import demo::lib::{Option};
pub fn take(o: Option<Int>) -> Int { o.unwrap_or(2) }
",
            ),
            (
                "main",
                "module demo::main;
import demo::lib::{Option};
import demo::one::{take as first};
import demo::two::{take as second};
fn print(value: Int);
fn main() -> Int {
  print(first(Option::None));
  print(second(Option::Some(7)));
  0
}
",
            ),
        ],
    );
    assert_eq!(ran.stdout, "1\n7\n");
    assert_eq!(ran.code, Some(0));
}

/// A program built against the real `std/core.kh`, not a fixture.
///
/// This is what "the standard library works" means: `for` over std's `Range`
/// through std's `Iterator` impl, std's generic methods instantiated here, a
/// closure handed to std's `fold`, and trait dispatch on a std impl — all
/// linked into one binary.
#[test]
fn a_program_runs_against_the_real_standard_library() {
    let core = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("std")
            .join("core.kh"),
    )
    .expect("std/core.kh");

    let ran = run(
        "against_std",
        &[
            ("core", core.as_str()),
            (
                "main",
                "module demo::main;
import std::core::{Option, List, Range, Ordering, Iterator, Ord, Step};

fn print(value: Int);

fn main() -> Int {
  let mut total = 0;
  for n in Range::Of(1, 6) {
    total = total + n;
  }
  print(total);

  print(Option::Some(41).unwrap_or(0) + 1);
  print(Option::None.unwrap_or(99));

  let xs = List::Cons(10, List::Cons(20, List::Cons(12, List::Nil)));
  print(xs.fold(0, fn (acc, x) => acc + x));
  print(xs.length());

  print(if 3.cmp(5).is_less() { 1 } else { 0 });
  0
}
",
            ),
        ],
    );
    assert_eq!(ran.stdout, "15\n42\n99\n42\n3\n1\n");
    assert_eq!(ran.code, Some(0));
}

/// The payoff for bytes: a real `Map` from `std::core`, keyed by `String`.
///
/// Everything here is written in Khora. `Hash` is a trait in the standard
/// library, `impl Hash for String` folds FNV-1a over the bytes, and
/// `Map<K, V>` is generic over any key that has one — which is only possible
/// because a bound on an *impl block* is now read rather than parsed and
/// discarded.
#[test]
fn the_standard_maps_keys_can_be_strings() {
    let core = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("std")
            .join("core.kh"),
    )
    .expect("std/core.kh");

    let ran = run(
        "std_map_strings",
        &[
            ("core", core.as_str()),
            (
                "main",
                "module demo::main;
import std::core::{Option, Map, Hash};

fn print(value: Int);
extern fn khora_live_count() -> Int;

fn main() -> Int {
  let ages = Map::new();
  Map::insert(ages, \"ada\", 36);
  Map::insert(ages, \"grace\", 45);
  Map::insert(ages, \"alan\", 41);
  print(Map::len(ages));
  print(Map::get(ages, \"grace\").unwrap_or(0));
  print(Map::get(ages, \"nobody\").unwrap_or(0));

  // A key built at run time rather than written as a literal, so the lookup
  // cannot be matching on the pointer.
  let built = \"gr\" + \"ace\";
  print(Map::get(ages, built).unwrap_or(0));

  Map::insert(ages, \"ada\", 37);
  print(Map::len(ages));
  print(Map::get(ages, \"ada\").unwrap_or(0));

  Map::remove(ages, \"alan\");
  print(Map::len(ages));
  print(if Map::holds(ages, \"alan\") { 1 } else { 0 });
  0
}
",
            ),
        ],
    );

    assert_eq!(
        ran.stdout, "3\n45\n0\n45\n3\n37\n2\n0\n",
        "the fourth line is the built key finding the same entry as the literal"
    );
    assert_eq!(ran.code, Some(0));
}

/// And the old keys still work, because `Int` is a `Hash` too.
#[test]
fn the_standard_map_still_takes_int_keys() {
    let core = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("std")
            .join("core.kh"),
    )
    .expect("std/core.kh");

    let ran = run(
        "std_map_ints",
        &[
            ("core", core.as_str()),
            (
                "main",
                "module demo::main;
import std::core::{Option, Map, Hash};

fn print(value: Int);

fn main() -> Int {
  let squares = Map::new();
  let mut i = 0;
  while i < 40 {
    Map::insert(squares, i, i * i);
    i = i + 1;
  }
  print(Map::len(squares));
  print(Map::get(squares, 7).unwrap_or(0));
  print(Map::get(squares, 39).unwrap_or(0));
  print(Map::get(squares, 40).unwrap_or(0 - 1));
  0
}
",
            ),
        ],
    );

    assert_eq!(ran.stdout, "40\n49\n1521\n-1\n");
    assert_eq!(ran.code, Some(0));
}

/// **Two modules exporting a type of the same name must not share a layout.**
///
/// Drop glue was cached by the type's *printed* name, and `Display` leaves the
/// module out on purpose — `Request` reads better than `std.net.http.Request`
/// in an error message. So `alpha::Holder` and `beta::Holder` got one drop
/// routine: whichever was emitted first. One record's fields were then
/// released through the other's field list.
///
/// The layouts here differ in the way that makes that fatal: one holds a
/// boxed value where the other holds a number, so releasing the wrong one
/// treats an integer as a pointer. `khora_live_count` is the assertion because
/// the *quiet* version of this bug is a leak; the loud version is the crash
/// that found it, several frames from anything that looks related.
#[test]
fn two_modules_may_export_a_type_of_the_same_name() {
    let alpha = "module alpha;
impl String { fn byte_length(self) -> Int; }
pub type Holder = { text: String };
pub fn make_alpha(t: String) -> Holder { { text: t } }
pub fn width(h: Holder) -> Int { String::byte_length(h.text) }
";
    let beta = "module beta;
pub type Holder = { count: Int };
pub fn make_beta(n: Int) -> Holder { { count: n } }
pub fn value(h: Holder) -> Int { h.count }
";
    let main = "module main;
import alpha::{Holder as Boxed, make_alpha, width};
import beta::{Holder as Counted, make_beta, value};
fn print(value: Int);
extern fn khora_live_count() -> Int;

fn use_both() -> Int {
  let a = make_alpha(\"twelve chars\");
  let b = make_beta(7);
  width(a) + value(b)
}

fn main() -> Int {
  print(use_both());
  print(khora_live_count());
  0
}
";
    let ran = run(
        "same_name_types",
        &[("alpha.kh", alpha), ("beta.kh", beta), ("main.kh", main)],
    );
    assert_eq!(ran.stdout, "19\n0\n", "12 + 7, and nothing left alive: {}", ran.stdout);
    assert_eq!(ran.code, Some(0));
}

/// Two modules each declare an `Entry`, and each implements `Show` for its own.
///
/// **An impl belongs to a type, and a type is a name *and* where it lives.**
/// Everything that deduplicated, merged or searched impls did it by the head's
/// spelling alone, so the second `Show#Entry` was dropped at the whole-program
/// merge and the search handed back the first one whatever the receiver was.
/// Its parameters then failed to match, selection gave up, and the call came
/// out as the trait's own bodyless `Show::show` -- reported as
/// ``Show::show` has no body` against a blank line, in a program that had type
/// checked. Errata 62.
///
/// The trait lives in a third module, which is the shape the bug was found in:
/// `Show` is `std::core`'s, `Entry` is `std::schema`'s, and the application
/// that broke had an `Entry` of its own and never mentioned `std::schema`.
/// Both impls are used, so a fix that resolves one and breaks the other fails
/// this rather than passing it.
#[test]
fn two_modules_may_each_declare_a_type_of_the_same_name() {
    let ran = run(
        "same_name_impls",
        &[
            (
                "shows",
                "module demo::shows;
pub trait Show { fn show(self) -> String; }

/// Generic, so it is compiled once per type it is used at -- and each of those
/// types' impls lives in a module this one has never heard of.
pub fn shown<A: Show>(value: A) -> String { Show::show(value) }
",
            ),
            (
                "store",
                "module demo::store;
import demo::shows::{Show, shown};

pub type Entry = { key: String, value: Int };

impl Show for Entry {
  fn show(self) -> String { \"store \" + self.key }
}

pub fn describe() -> String {
  let mine: Entry = { key: \"b\", value: 2 };
  shown(mine)
}
",
            ),
            (
                "main",
                "module demo::main;
import demo::shows::{Show, shown};
import demo::store::{describe};

fn print(value: String);

/// The same name, a different module, a different impl.
pub type Entry = { key: String, value: Int };

impl Show for Entry {
  fn show(self) -> String { \"main \" + self.key }
}

pub fn main() -> Int {
  let here: Entry = { key: \"a\", value: 1 };
  print(shown(here));
  print(describe());
  0
}
",
            ),
        ],
    );
    assert_eq!(ran.stdout, "main a
store b
", "each impl belongs to its own type");
    assert_eq!(ran.code, Some(0));
}

/// **A type's generic parameters belong to its declaring module, not to its
/// name.**
///
/// `TypeMap::adts` is keyed by name alone and the whole-program merge keeps
/// whichever declaration it met first. So a program whose own `Pair` was
/// merged first left the library's `Pair<K, V>` with no parameters at all:
/// nothing substituted `K`, the field stayed a type variable, and a `String`
/// was laid out and loaded as the machine word an unsubstituted variable gets.
/// The compiler then asked a pointer of an integer -- inside a closure, in a
/// module the program never mentions.
///
/// That last part is what made it so bad to meet. `main` here does not import
/// the library's `Pair`, refer to it, or know it exists; it declares a type
/// that happens to share its name. With `std` in place of `lib`,
/// `pub type Pair = { .. }` and `pub type Result = { .. }` each crashed the
/// compiler with an internal error naming neither the type nor the file it was
/// written in.
///
/// **`main` is listed first on purpose.** The merge takes the first
/// declaration it sees, so the order decides which of the two loses its
/// parameters, and only one order reproduces it.
///
/// Sibling of the drop-glue-by-printed-name bug above: the same cause, in a
/// different map that forgot to ask *whose*.
#[test]
fn a_generic_type_keeps_its_parameters_beside_a_same_named_one() {
    let ran = run(
        "same_name_generic_parameters",
        &[
            (
                "main",
                "module demo::main;
import demo::lib::{lookup};

extern fn khora_print_int(value: Int);
fn print(value: Int);

// The same name, declared here, and nothing like the other one: no
// parameters, and fields the other does not have. Nothing below mentions
// `demo::lib::Pair`.
pub type Pair = { a: Int, b: Int };

pub fn main() -> Int {
  print(lookup(\"answer\"));
  print(lookup(\"other\"));
  let mine: Pair = { a: 2, b: 40 };
  print(mine.a + mine.b);
  0
}
",
            ),
            (
                "lib",
                "module demo::lib;
pub type Pair<K, V> = { key: K, value: V };

/// A closure over the pair, because that is where it fell over: the compare
/// wants a `String` and the field arrived as the word an unsubstituted `K` is
/// laid out as.
pub fn lookup(name: String) -> Int {
  let held: Pair<String, Int> = { key: \"answer\", value: 42 };
  let same = fn (q: Pair<String, Int>) => q.key == name;
  if same(held) { held.value } else { 0 }
}
",
            ),
        ],
    );
    assert_eq!(ran.stdout, "42\n0\n42\n");
    assert_eq!(ran.code, Some(0));
}

/// **A constant is usable outside the file that declares it.** The mention
/// there was refused for having no type, with the type written beside the
/// name. What runs is a function made of the constant, so this asks for the
/// value of each kind of one: a number, a record, a list, a function, and a
/// constant written in terms of a private one and of another module's. And
/// that each mention's value is released, since each makes its own.
#[test]
fn a_constant_of_another_module_has_its_value() {
    let lib = "module lib;
pub type Config = { pub host: String, pub port: Int };
pub type List<A> = | Cons(head: A, tail: List<A>) | Nil;
const BASE: Int = 3;
fn hidden(n: Int) -> Int { n * 100 }
pub const LIMIT: Int = 7;
pub const DERIVED: Int = LIMIT + BASE + hidden(1);
pub const CONFIG: Config = { host: \"ho\" + \"st\", port: LIMIT };
pub const LIST: List<Int> = List::Cons(4, List::Cons(LIMIT, List::Nil));
pub const EMPTY: List<Int> = List::Nil;
pub const TWICE: (Int) -> Int = fn x => x * 2;
pub const NAMED: (Int) -> Int = hidden;
pub fn sum(xs: List<Int>) -> Int {
  match xs { List::Nil => 0, List::Cons(x, rest) => x + sum(rest) }
}
";
    let middle = "module middle;
import lib::{LIMIT};
pub const NEXT: Int = LIMIT + 1;
";
    let main = "module main;
import lib::{Config, LIMIT as MOST, DERIVED, CONFIG, LIST, EMPTY, TWICE, NAMED, sum};
import middle::{NEXT};
fn print(value: Int);
extern fn khora_live_count() -> Int;
impl String { fn byte_length(self) -> Int; }
const HERE = MOST * 2;

fn work() -> () {
  print(MOST);
  print(DERIVED);
  print(HERE);
  print(NEXT);
  print(String::byte_length(CONFIG.host) + CONFIG.port);
  print(sum(LIST) + sum(EMPTY));
  print(TWICE(5));
  print(NAMED(2));
  let port = fn () => CONFIG.port;
  print(port());
}

fn main() -> Int { work(); khora_live_count() }
";
    let ran = run("imported_constants", &[("lib", lib), ("middle", middle), ("main", main)]);
    assert_eq!(ran.stdout, "7\n110\n14\n8\n11\n11\n10\n200\n7\n");
    assert_eq!(ran.code, Some(0), "every value a mention made was released");
}
