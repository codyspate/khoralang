//! `preview-api`: a use of an item `std` marks `unstable`.
//!
//! **What these guard: a program coming to depend on something that may
//! change in a minor release, with nothing in the build saying so.** Each
//! test is one way to reach a marked item; a way that is not reported is a
//! dependency the author was never told about.
//!
//! The marked items live in a fixture module, `std::fixture`, rather than in
//! the real `std`, so that the list of what `std` marks can change without
//! these changing with it. With no dependency list declared, the checker
//! decides which files are `std` by their `module` line, as it does for a
//! harness that hands it every file itself.

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};
use khora_lint::{Finding, PREVIEW_API};

const FIXTURE: &str = "module std::fixture;

/// Marked.
pub unstable fn race(n: Int) -> Int { n }

/// Not marked, and calls one that is: `std` is not told about its own.
pub fn settled(n: Int) -> Int { race(n) + LIMIT }

/// Marked.
pub unstable const LIMIT: Int = 3;

/// Marked, with methods that are not.
pub unstable type Router = { pub port: Int };

impl Router {
  /// Not marked itself.
  pub fn new(port: Int) -> Router { { port: port } }
  /// Not marked itself.
  pub fn listening(self) -> Int { self.port }
}

/// Not marked, with one method that is.
pub type Queue = { n: Int };

impl Queue {
  /// Not marked.
  pub fn make() -> Queue { { n: 1 } }
  /// Marked.
  pub unstable fn claim(self) -> Int { self.n }
}

/// Marked.
pub unstable type Shade =
  | Dark
  | Light;
";

/// The `preview-api` findings in each of `files`, as the text each points at.
fn found(files: &[(&str, &str)]) -> Vec<Vec<(String, String)>> {
    let db = KhoraDatabase::new();
    let mut sources = vec![SourceFile::new(&db, "std/fixture.kh".into(), FIXTURE.to_string())];
    for (path, text) in files {
        sources.push(SourceFile::new(&db, (*path).into(), text.to_string()));
    }
    SourceRoot::new(&db, sources.clone());
    for file in &sources {
        let errors = khora_types::diagnostics(&db, *file);
        assert!(errors.is_empty(), "{}: {errors:#?}", file.path(&db).display());
    }
    sources
        .iter()
        .map(|file| {
            let text = file.text(&db);
            khora_lint::findings(&db, *file)
                .iter()
                .filter(|f: &&Finding| f.lint == PREVIEW_API)
                .map(|f| (text[std::ops::Range::<usize>::from(f.range)].to_string(), f.message.clone()))
                .collect()
        })
        .collect()
}

/// The findings in one user file, `app/src/main.kh`.
fn in_main(source: &str) -> Vec<(String, String)> {
    let mut all = found(&[("app/src/main.kh", source)]);
    let fixture = all.remove(0);
    assert!(fixture.is_empty(), "std was told about its own preview items: {fixture:#?}");
    all.remove(0)
}

fn pointed_at(found: &[(String, String)]) -> Vec<&str> {
    found.iter().map(|(at, _)| at.as_str()).collect()
}

/// The control: a program using only what is settled hears nothing.
#[test]
fn a_settled_item_is_not_reported() {
    let found = in_main(
        "module app::main;\n\nimport std::fixture::{settled};\n\npub fn main() -> Int { settled(1) }\n",
    );
    assert!(found.is_empty(), "{found:#?}");
}

/// The message names the item and says what being a preview means.
#[test]
fn a_call_is_reported_naming_the_item() {
    let found = in_main(
        "module app::main;\n\nimport std::fixture::{race};\n\npub fn main() -> Int { race(1) }\n",
    );
    // The import, and the call.
    assert_eq!(pointed_at(&found), ["race", "race"]);
    let (_, message) = &found[1];
    assert!(message.contains("`std::fixture::race`"), "{message}");
    assert!(message.contains("may change in a minor release"), "{message}");
}

#[test]
fn an_import_is_reported() {
    let found = in_main(
        "module app::main;\n\nimport std::fixture::{race};\n\npub fn main() -> Int { 1 }\n",
    );
    assert_eq!(pointed_at(&found), ["race"]);
}

/// A type written in a signature, in a type argument, and in a `let`.
#[test]
fn a_type_use_is_reported() {
    let found = in_main(
        "module app::main;\n\n\
         import std::fixture::{Router};\n\n\
         pub type Held<A> = { held: A };\n\n\
         pub fn port(r: Router) -> Int { r.port }\n\n\
         pub fn inner(h: Held<Router>) -> Int { 1 }\n\n\
         pub fn main() -> Int {\n  let r: Router = Router::new(1);\n  port(r)\n}\n",
    );
    // The import, the parameter, the type argument, the annotation, and the
    // `Router::new` that names the type to reach its function.
    assert_eq!(pointed_at(&found), ["Router", "Router", "Router", "Router", "Router::new"]);
}

/// A marked method of a type that is not marked, called both ways.
#[test]
fn a_method_call_is_reported() {
    let found = in_main(
        "module app::main;\n\n\
         import std::fixture::{Queue};\n\n\
         pub fn main() -> Int {\n  let c = Queue::make();\n  c.claim() + Queue::claim(c)\n}\n",
    );
    assert_eq!(pointed_at(&found), ["c.claim", "Queue::claim"]);
    assert!(found[0].1.contains("`std::fixture::Queue::claim`"), "{:?}", found[0]);
}

/// A method of a marked type is as unsettled as the type, though nothing
/// names the type at the call.
#[test]
fn a_method_of_a_marked_type_is_reported() {
    let found = in_main(
        "module app::main;\n\n\
         import std::fixture::{Router};\n\n\
         pub fn main() -> Int {\n  let r = Router::new(1);\n  r.listening()\n}\n",
    );
    assert_eq!(pointed_at(&found), ["Router", "Router::new", "r.listening"]);
}

/// Named as a value rather than called.
#[test]
fn a_value_use_is_reported() {
    let found = in_main(
        "module app::main;\n\n\
         import std::fixture::{race};\n\n\
         pub fn main() -> Int {\n  let f = race;\n  f(1)\n}\n",
    );
    assert_eq!(pointed_at(&found), ["race", "race"]);
}

/// An alias hides the name at the use, not the item: the message names what
/// the import brought in.
#[test]
fn a_use_through_an_alias_is_reported_by_its_real_name() {
    let found = in_main(
        "module app::main;\n\nimport std::fixture::{race as go};\n\npub fn main() -> Int { go(1) }\n",
    );
    assert_eq!(pointed_at(&found), ["race as go", "go"]);
    assert!(found[1].1.contains("`std::fixture::race`"), "{:?}", found[1]);
}

/// Inside a generic function, and as a bound's neighbor in a generic body.
#[test]
fn a_use_inside_a_generic_is_reported() {
    let found = in_main(
        "module app::main;\n\n\
         import std::fixture::{race};\n\n\
         pub fn keep<A>(a: A) -> A {\n  let _ = race(1);\n  a\n}\n\n\
         pub fn main() -> Int { keep(1) }\n",
    );
    assert_eq!(pointed_at(&found), ["race", "race"]);
}

/// A case of a marked type, built and matched.
#[test]
fn a_case_of_a_marked_type_is_reported() {
    let found = in_main(
        "module app::main;\n\n\
         import std::fixture::{Shade};\n\n\
         pub fn main() -> Int {\n  match Shade::Dark {\n    Shade::Dark => 1,\n    Shade::Light => 2,\n  }\n}\n",
    );
    assert_eq!(pointed_at(&found), ["Shade", "Shade::Dark", "Shade::Dark", "Shade::Light"]);
}

/// Khora has no re-export: `pub import` does not parse, and a `const` naming
/// the item does not cross a module boundary (its type is not recorded). What
/// a package can hand on is a function of its own that uses the item, and the
/// use is reported there. A module calling that function uses the package's
/// name, which is the package's promise to keep, and is not told.
#[test]
fn a_use_handed_on_through_another_module_is_reported_where_it_is_named() {
    let all = found(&[
        (
            "app/src/lib.kh",
            "module app::lib;\n\nimport std::fixture::{race};\n\n\
             pub fn go(n: Int) -> Int { race(n) }\n",
        ),
        (
            "app/src/main.kh",
            "module app::main;\n\nimport app::lib::{go};\n\npub fn main() -> Int { go(1) }\n",
        ),
    ]);
    assert!(all[0].is_empty(), "{:#?}", all[0]);
    assert_eq!(pointed_at(&all[1]), ["race", "race"]);
    assert!(all[2].is_empty(), "{:#?}", all[2]);
}

/// A type parameter that shares a marked type's name is the parameter, in a
/// file that imports the marked type too: only the import is reported.
#[test]
fn a_type_parameter_named_like_a_marked_type_is_not_reported() {
    let found = in_main(
        "module app::main;\n\n\
         import std::fixture::{Router};\n\n\
         pub fn keep<Router>(r: Router) -> Router { r }\n\n\
         pub fn main() -> Int { keep(1) }\n",
    );
    assert_eq!(pointed_at(&found), ["Router"]);
}

/// The lint warns unless the manifest says otherwise.
#[test]
fn the_lint_warns_by_default() {
    assert_eq!(khora_lint::default_level(PREVIEW_API), khora_manifest::LintLevel::Warn);
    assert!(khora_lint::LINTS.contains(&PREVIEW_API));
}
