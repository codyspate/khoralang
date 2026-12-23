//! A missing import is one error, not one per use.
//!
//! `import std::nothere::{Thing};` and four uses of `Thing::..` were six
//! errors: the import, a "cannot resolve" per use, and a closure "never
//! pinned down" because the call in it named nothing. Only the first has
//! anything to fix. These pin that the import's error is the only one, for
//! a module that is not there and for a name a module does not have, and that
//! a name nobody imported is still reported wherever it is used.
//!
//! And that a name some module exports is answered with that module, in every
//! position a name can be missing from.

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

/// Every diagnostic for `program`, compiled with `std`.
fn said(program: &str) -> Vec<String> {
    said_beside(program, &[])
}

/// The same, with other modules in the compilation.
fn said_beside(program: &str, others: &[&str]) -> Vec<String> {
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
    let mine = SourceFile::new(&db, PathBuf::from("program.kh"), program.to_string());
    files.push(mine);
    for (i, text) in others.iter().enumerate() {
        files.push(SourceFile::new(&db, PathBuf::from(format!("other{i}.kh")), text.to_string()));
    }
    SourceRoot::new(&db, files);
    khora_types::diagnostics(&db, mine).iter().map(|e| e.message.clone()).collect()
}

/// Uses of `Thing` in every position a use can take: a path call, a value
/// passed on, an interpolation, a closure's body, a parameter's type, an
/// annotation, a pattern and a bare value -- and what depends on one only: a
/// method called on it, a field read from it, and an arithmetic use of that.
fn uses_of(import: &str) -> String {
    format!(
        "module main;\n\
         import std::core::{{print, Fiber, List}};\n\
         {import}\n\
         fn takes(t: Thing) -> Int {{ 0 }}\n\
         fn matches(t: Thing) -> Int {{\n  match t {{\n    Thing::A => 1,\n    _ => 0,\n  }}\n}}\n\
         pub fn main() -> Int {{\n\
           let t = Thing::new();\n\
           let u = Thing::make(t);\n\
           print(\"${{Thing::show(u)}}\");\n\
           let f = Fiber::spawn(fn () => Thing::go(t));\n\
           Fiber::wait(f);\n\
           let v = Thing;\n\
           let w: List<Thing> = [t];\n\
           let n = t.size() + u.count;\n\
           0\n\
         }}\n"
    )
}

/// **The reported program: a module that is not there.**
#[test]
fn a_missing_module_is_one_error_however_often_its_names_are_used() {
    let found = said(&uses_of("import std::nothere::{Thing};"));
    assert_eq!(found, vec!["cannot find module `std.nothere`".to_string()], "{found:#?}");
}

/// A module that is there and does not have the name.
#[test]
fn a_name_the_module_does_not_have_is_one_error_however_often_it_is_used() {
    let found = said(&uses_of("import std::core::{Nope as Thing};"));
    assert_eq!(found, vec!["`std.core` does not declare `Nope`".to_string()], "{found:#?}");
    let found = said(&uses_of("import std::core::{Thing};"));
    assert_eq!(found, vec!["`std.core` does not declare `Thing`".to_string()], "{found:#?}");
}

/// **A name nobody imported is not poisoned**, beside one that is: the
/// missing import silences its own names and no others.
#[test]
fn a_name_never_imported_is_still_reported() {
    let found = said(
        "module main;\n\
         import std::nothere::{Thing};\n\
         pub fn main() -> Int {\n  let t = Thing::new();\n  let o = Other::new();\n  let w = wibble;\n  0\n}\n",
    );
    assert_eq!(
        found,
        vec![
            "cannot find module `std.nothere`".to_string(),
            "cannot resolve `Other::new` in this scope".to_string(),
            "cannot find `wibble` in this scope".to_string(),
        ],
        "{found:#?}"
    );
}

/// A name a failed import asked for and the file then declares itself is
/// the file's own, and works as one: its type is what decides the error,
/// which an unknown would agree with.
#[test]
fn a_declaration_of_the_same_name_is_not_poisoned() {
    let found = said(
        "module main;\n\
         import std::nothere::{helper};\n\
         fn helper() -> Int { 1 }\n\
         pub fn main() -> Int { let s: String = helper(); 0 }\n",
    );
    assert!(found.iter().any(|e| e.contains("cannot find module")), "{found:#?}");
    assert!(
        found.iter().any(|e| e.contains("expected `String`, found `Int`")),
        "the local `helper` is checked, so its misuse is reported: {found:#?}"
    );
}

/// **A receiver inside a closure** is lowered by a path of its own, which
/// took any name it could not find for a capability the closure needs, and
/// the checker then said it could not find it.
#[test]
fn a_poisoned_receiver_inside_a_closure_says_nothing_more() {
    let found = said(
        "module main;\n\
         import std::nothere::{thing};\n\
         pub fn main() -> Int { let g = fn () => thing.go(); 0 }\n",
    );
    assert_eq!(found, vec!["cannot find module `std.nothere`".to_string()], "{found:#?}");
}

/// **The first mistake everybody makes.** "cannot find `print` in this scope"
/// is true, and leaves a reader who has never seen `std` to look for it.
#[test]
fn a_name_std_exports_is_answered_with_its_module() {
    let found = said(
        "module main;\n\
         pub fn main() {\n  print(\"hi\");\n  let f = fn (x) => print(x);\n  \
         let xs = List::empty();\n  let r = FsRead::real();\n}\n\
         fn takes(x: Option<Int>) -> Int {\n  match x { Option::Some(v) => v, _ => 0 }\n}\n",
    );
    for wanted in [
        "cannot find `print` in this scope; import it from `std::core`",
        "cannot resolve `List::empty` in this scope; import `List` from `std::core`",
        "cannot resolve `FsRead::real` in this scope; import `FsRead` from `std::fs`",
        "cannot find type `Option` in this scope; import it from `std::core`",
        "cannot find constructor `Option::Some`: `Option` is not in scope here; import it from \
         `std::core`",
    ] {
        assert!(found.iter().any(|e| e == wanted), "no {wanted:?} in {found:#?}");
    }
    let prints = found.iter().filter(|e| e.contains("`print`")).collect::<Vec<_>>();
    assert_eq!(prints.len(), 2, "the call and the one in a closure: {found:#?}");
    assert_eq!(prints[0], prints[1], "{found:#?}");
}

/// **A dependency's names too, and all of the modules that have one.** Naming
/// the first of several would send half the readers to the wrong place.
#[test]
fn every_module_that_exports_the_name_is_listed() {
    let shapes = "module shapes::flat;\npub fn area(n: Int) -> Int { n }\nfn hidden() -> Int { 0 }\n";
    let solids = "module solids;\npub fn area(n: Int) -> Int { n }\npub fn volume(n: Int) -> Int { n }\n";
    let fields = "module fields;\npub fn area(n: Int) -> Int { n }\n";
    let one = |name: &str| {
        said_beside(
            &format!("module main;\npub fn main() -> Int {{ {name}(3) }}\n"),
            &[shapes, solids, fields],
        )
    };
    assert_eq!(one("volume"), ["cannot find `volume` in this scope; import it from `solids`"]);
    assert_eq!(
        one("area"),
        ["cannot find `area` in this scope; import it from `fields`, `shapes::flat` or `solids`"]
    );
    assert_eq!(one("hidden"), ["cannot find `hidden` in this scope"], "it is not exported");
}

/// **Only what could stand where the name is.** `s: string` was sent to
/// `std::schema`, whose `string` is a function, and following that is a
/// second error about the same word.
#[test]
fn a_name_is_not_sent_to_a_module_that_has_something_else() {
    let kinds = "module kinds;\npub fn text() -> Int { 0 }\npub trait Shown<A> { fn shown(self: A) -> Int; }\n\
                 pub type Id = Int;\n";
    let one = |body: &str| said_beside(&format!("module main;\n{body}\n"), &[kinds]);
    assert_eq!(
        one("pub fn f(s: text) -> Int { 0 }"),
        ["cannot find type `text` in this scope; nothing declared or imported here goes by that name"]
    );
    assert_eq!(one("pub fn f() -> Int { text::new() }"), ["cannot resolve `text::new` in this scope"]);
    assert_eq!(one("pub fn f() -> Int { Shown(1) }"), ["cannot find `Shown` in this scope"]);
    // A newtype is made by its name, which is therefore a value too.
    assert_eq!(
        one("pub fn f() -> Int { Id(1); 0 }"),
        ["cannot find `Id` in this scope; import it from `kinds`"]
    );
}

/// A close local may be what was meant, and so may the module's name.
#[test]
fn a_close_local_is_offered_beside_the_import() {
    let found = said("module main;\npub fn main() -> Int { let prints = 3; print(prints); 0 }\n");
    assert_eq!(
        found,
        ["cannot find `print` in this scope; import it from `std::core`, or did you mean `prints`?"]
    );
}
