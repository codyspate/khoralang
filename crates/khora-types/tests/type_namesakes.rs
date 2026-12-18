//! Types of one name declared in several modules, and traits of one name.
//!
//! **What these guard: an impl found for a namesake instead of for the type,
//! or not found at all.** Impls travel between files with their type, and
//! the importing file compared them by the type's *name*: a second `Entry`
//! imported beside a first was taken for the first and its impl dropped, and
//! an `Entry` of the file's own kept out every imported `Entry`'s impl. Each
//! use was then refused as "`Entry` does not implement `Describe`", about a
//! type whose module implements it on the page.
//!
//! Every program here is correct and must check clean. The run-time half,
//! that each call reaches its own type's body, is in the LLVM suite's
//! `type_namesakes`.

use std::path::{Path, PathBuf};

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

fn std_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("std")
}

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

/// Every diagnostic in the program's own files, compiled with `std`, as
/// `file: message`.
fn diagnostics<N: AsRef<str>>(program: &[(N, String)]) -> Vec<String> {
    let mut paths = Vec::new();
    sources(&std_dir(), &mut paths);
    paths.sort();
    let db = KhoraDatabase::new();
    let mut files: Vec<SourceFile> = paths
        .iter()
        .map(|p| {
            let text = std::fs::read_to_string(p).expect("std should be readable");
            SourceFile::new(&db, p.clone(), text)
        })
        .collect();
    let mine: Vec<SourceFile> = program
        .iter()
        .map(|(name, text)| SourceFile::new(&db, PathBuf::from(name.as_ref()), text.clone()))
        .collect();
    files.extend(mine.iter().copied());
    SourceRoot::new(&db, files);
    let mut out = Vec::new();
    for (file, (name, _)) in mine.iter().zip(program) {
        for e in khora_types::diagnostics(&db, *file).iter() {
            out.push(format!("{}: {}", name.as_ref(), e.message));
        }
    }
    out
}

fn assert_clean<N: AsRef<str>>(program: &[(N, String)]) {
    let found = diagnostics(program);
    assert!(found.is_empty(), "{found:#?}");
}

/// The trait every `Entry` implements, and two generic functions bounded by
/// it, so a use is checked both as a method call and as a bound.
fn shared() -> String {
    "module ns::shared;
pub trait Describe {
  fn describe(self) -> String;
  fn twice(self) -> String { \"default twice\" }
}
pub fn show_all<T: Describe>(x: T) -> String { \"<${x.describe()}|${x.twice()}>\" }
pub fn depth<A: Describe>(n: Int, x: A) -> String {
  if n == 0 { x.describe() } else { depth(n - 1, x) }
}
"
    .to_string()
}

/// Module `ns::{module}`: its own `Entry`, with a field of `ty`, an
/// `impl Describe` and an inherent method, all of one name in every module.
fn leaf(module: &str, ty: &str) -> String {
    format!(
        "module ns::{module};
import ns::shared::{{Describe}};
pub type Entry = {{ v: {ty} }};
impl Describe for Entry {{
  fn describe(self) -> String {{ \"{module}::Entry(${{self.v}})\" }}
}}
impl Entry {{
  pub fn tag(self) -> String {{ \"{module}-tag\" }}
}}
pub fn make(x: {ty}) -> Entry {{ {{ v: x }} }}
"
    )
}

/// The value each leaf's `make` is called with.
fn initial(ty: &str) -> &'static str {
    match ty {
        "Int" => "1",
        "String" => "\"two\"",
        _ => "false",
    }
}

/// A `main` importing each leaf's `Entry` under an alias, and with an `Entry`
/// of its own when `local`, using every one of them every way: a bound, a
/// method, a recursive generic, an inherent method, and a call through the
/// type's name.
fn program(leaves: &[(&str, &str)], local: bool) -> Vec<(String, String)> {
    let mut files = vec![("shared.kh".to_string(), shared())];
    let mut imports = String::new();
    let mut body = String::new();
    for (module, ty) in leaves {
        files.push((format!("{module}.kh"), leaf(module, ty)));
        let alias = format!("{}Entry", module.to_uppercase());
        imports.push_str(&format!("import ns::{module}::{{Entry as {alias}, make as make_{module}}};\n"));
        let value = format!("e{module}");
        body.push_str(&format!(
            "  let {value}: {alias} = make_{module}({});
  print(show_all({value}));
  print({value}.describe());
  print(depth(3, {value}));
  print({value}.tag());
  print({alias}::describe({value}));
  print({alias}::tag({value}));
",
            initial(ty)
        ));
    }
    let mut own = String::new();
    if local {
        own.push_str(
            "pub type Entry = { e: Bool };
impl Describe for Entry {
  fn describe(self) -> String { \"main::Entry(${self.e})\" }
  fn twice(self) -> String { \"main twice\" }
}
impl Entry {
  pub fn tag(self) -> String { \"main-tag\" }
}
",
        );
        body.push_str(
            "  let em: Entry = { e: true };
  print(show_all(em));
  print(em.describe());
  print(depth(2, em));
  print(em.tag());
  print(Entry::describe(em));
  print(Entry::tag(em));
",
        );
    }
    files.push((
        "main.kh".to_string(),
        format!(
            "module ns::main;
import std::core::{{print}};
import ns::shared::{{Describe, show_all, depth}};
{imports}{own}
pub fn main() -> Int {{
{body}  0
}}
"
        ),
    ));
    files
}

/// The reported shape: two `Entry`s imported under aliases, none in `main`.
/// The second's impl was dropped as a duplicate of the first's.
#[test]
fn two_imported_namesakes_each_implement_their_trait() {
    assert_clean(&program(&[("a", "Int"), ("b", "String")], false));
}

/// One imported `Entry` beside `main`'s own. `main`'s name `Entry` kept the
/// imported `Entry`'s impl out.
#[test]
fn an_imported_namesake_beside_a_local_one_implements_its_trait() {
    assert_clean(&program(&[("a", "Int")], true));
}

/// Two imported and one local: the probe the defect was found by, where which
/// uses were refused also depended on hash order.
#[test]
fn two_imported_namesakes_beside_a_local_one_implement_their_trait() {
    assert_clean(&program(&[("a", "Int"), ("b", "String")], true));
}

/// Three imported, and three imported beside a fourth of `main`'s own.
#[test]
fn three_and_four_namesakes_each_implement_their_trait() {
    let leaves = [("a", "Int"), ("b", "String"), ("c", "Bool")];
    assert_clean(&program(&leaves, false));
    assert_clean(&program(&leaves, true));
}

/// A control: one aliased import and no namesake, which `AEntry::describe`
/// and `AEntry::tag` already needed and did not have.
#[test]
fn an_aliased_type_s_functions_are_reached_through_the_alias() {
    assert_clean(&program(&[("a", "Int")], false));
}

/// **A generic namesake's impl, with a bound of its own.** `a::Cell`,
/// `b::Cell` and `main::Cell` each implement `Describe` when what they hold
/// does, nested inside each other.
#[test]
fn generic_namesakes_each_implement_their_trait() {
    let cell = |module: &str| {
        format!(
            "module ns::{module};
import ns::shared::{{Describe}};
pub type Cell<A> = {{ v: A }};
impl<A: Describe> Describe for Cell<A> {{
  fn describe(self) -> String {{ \"{module}::Cell[${{self.v.describe()}}]\" }}
}}
pub fn wrap<A>(x: A) -> Cell<A> {{ {{ v: x }} }}
"
        )
    };
    let main = "module ns::main;
import std::core::{print};
import ns::shared::{Describe, show_all};
import ns::a::{Cell as ACell, wrap as wrap_a};
import ns::b::{Cell as BCell, wrap as wrap_b};
pub type Cell<A> = { v: A };
impl<A: Describe> Describe for Cell<A> {
  fn describe(self) -> String { \"main::Cell[${self.v.describe()}]\" }
}
type Leaf = { n: Int };
impl Describe for Leaf {
  fn describe(self) -> String { \"leaf${self.n}\" }
}
pub fn main() -> Int {
  let l: Leaf = { n: 1 };
  let x: ACell<Leaf> = wrap_a(l);
  let y: BCell<ACell<Leaf>> = wrap_b(x);
  let z: Cell<BCell<ACell<Leaf>>> = { v: y };
  print(show_all(x));
  print(show_all(y));
  print(z.describe());
  print(show_all(wrap_a(wrap_b(l))));
  0
}
"
    .to_string();
    assert_clean(&[("shared.kh", shared()), ("a.kh", cell("a")), ("b.kh", cell("b")), ("main.kh", main)]);
}

/// **An associated type is its own type's.** `a::Bag` and `b::Bag` each
/// implement `Source` with a different `Item`, and `first_of` at each must
/// return that one: projected by the bare name, both read the first's.
#[test]
fn namesakes_associated_types_are_their_own() {
    let shared = "module ns::shared;
pub trait Source {
  type Item;
  fn first(self) -> Self::Item;
}
pub fn first_of<S: Source>(s: S) -> S::Item { s.first() }
"
    .to_string();
    let bag = |module: &str, ty: &str| {
        format!(
            "module ns::{module};
import ns::shared::{{Source}};
pub type Bag = {{ v: {ty} }};
impl Source for Bag {{
  type Item = {ty};
  fn first(self) -> {ty} {{ self.v }}
}}
pub fn make(x: {ty}) -> Bag {{ {{ v: x }} }}
"
        )
    };
    let main = "module ns::main;
import std::core::{print};
import ns::shared::{first_of};
import ns::a::{Bag as ABag, make as make_a};
import ns::b::{Bag as BBag, make as make_b};
pub fn main() -> Int {
  let n: Int = first_of(make_a(7));
  let s: String = first_of(make_b(\"eight\"));
  print(\"${n} ${s}\");
  0
}
"
    .to_string();
    assert_clean(&[
        ("shared.kh", shared),
        ("a.kh", bag("a", "Int")),
        ("b.kh", bag("b", "String")),
        ("main.kh", main),
    ]);
}

/// **Two traits of one name, each implemented in its own module for its own
/// `Entry` and for `Int`.** `b`'s `impl Describe for Int` was reported as a
/// second impl of `a`'s trait, and `show_b`'s bound refused in `main` as a
/// trait `main` never names.
#[test]
fn namesake_traits_each_answer_for_their_own_bound() {
    let module = |m: &str| {
        format!(
            "module ns::{m};
pub trait Describe {{
  fn describe(self) -> String;
}}
pub type Entry = {{ n: Int }};
impl Describe for Entry {{
  fn describe(self) -> String {{ \"{m}::Describe for {m}::Entry\" }}
}}
impl Describe for Int {{
  fn describe(self) -> String {{ \"{m}::Describe for Int\" }}
}}
pub fn show<T: Describe>(x: T) -> String {{ \"{m}.show(${{x.describe()}})\" }}
pub fn make(n: Int) -> Entry {{ {{ n: n }} }}
"
        )
    };
    let main = "module ns::main;
import std::core::{print};
import ns::a::{Entry as AEntry, make as make_a, show as show_a};
import ns::b::{Entry as BEntry, make as make_b, show as show_b};
pub fn main() -> Int {
  let x: AEntry = make_a(1);
  let y: BEntry = make_b(2);
  print(show_a(x));
  print(show_b(y));
  print(show_a(3));
  print(show_b(4));
  0
}
"
    .to_string();
    assert_clean(&[("a.kh", module("a")), ("b.kh", module("b")), ("main.kh", main)]);
}

/// **An impl of one `Describe` does not answer for the other.** Only `a`'s
/// trait is implemented for `Int` and for `a::Entry`, and the file asking
/// holds those impls beside `b`'s trait. Matched by the trait's name alone,
/// they answer `b`'s bound, and `show_b(3)` and `show_b(make_a(2))` are
/// accepted with no impl of `b`'s trait anywhere.
#[test]
fn a_namesake_trait_s_impl_does_not_answer_for_the_other() {
    let module = |m: &str, int_too: bool| {
        format!(
            "module ns::{m};
pub trait Describe {{
  fn describe(self) -> String;
}}
pub type Entry = {{ n: Int }};
impl Describe for Entry {{
  fn describe(self) -> String {{ \"{m}\" }}
}}
{}pub fn show<T: Describe>(x: T) -> String {{ x.describe() }}
pub fn make(n: Int) -> Entry {{ {{ n: n }} }}
",
            if int_too { "impl Describe for Int {\n  fn describe(self) -> String { \"a-int\" }\n}\n" } else { "" }
        )
    };
    let main = "module ns::main;
import std::core::{print};
import ns::a::{Entry as AEntry, make as make_a, show as show_a};
import ns::b::{Entry as BEntry, make as make_b, show as show_b};
pub fn main() -> Int {
  print(show_a(3));
  print(show_b(make_b(1)));
  print(show_b(3));
  print(show_b(make_a(2)));
  0
}
"
    .to_string();
    let found = diagnostics(&[("a.kh", module("a", true)), ("b.kh", module("b", false)), ("main.kh", main)]);
    assert_eq!(found.len(), 2, "{found:#?}");
    assert!(found[0].starts_with("main.kh: `Int` does not implement `Describe`"), "{found:#?}");
    assert!(found[1].starts_with("main.kh: `Entry` does not implement `Describe`"), "{found:#?}");
}

/// **Still refused where the type really lacks the impl.** `b::Entry` here
/// has no `impl Describe`, and `a::Entry` beside it does: the impl of one
/// must not answer for the other, by name or by alias.
#[test]
fn a_namesake_without_the_impl_is_still_refused() {
    let bare = "module ns::b;
pub type Entry = { label: String };
pub fn make(s: String) -> Entry { { label: s } }
"
    .to_string();
    let main = "module ns::main;
import std::core::{print};
import ns::shared::{Describe, show_all};
import ns::a::{Entry as AEntry, make as make_a};
import ns::b::{Entry as BEntry, make as make_b};
pub fn main() -> Int {
  print(show_all(make_a(1)));
  print(show_all(make_b(\"x\")));
  print(make_b(\"y\").describe());
  0
}
"
    .to_string();
    let found =
        diagnostics(&[("shared.kh", shared()), ("a.kh", leaf("a", "Int")), ("b.kh", bare), ("main.kh", main)]);
    assert_eq!(found.len(), 2, "{found:#?}");
    assert!(found.iter().all(|m| m.starts_with("main.kh: `Entry` does not implement `Describe`")), "{found:#?}");
}
