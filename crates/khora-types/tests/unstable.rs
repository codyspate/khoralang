//! Who may write `pub unstable`, and on what.
//!
//! **What these guard: a marker that says something nobody acts on.** Only
//! `std`'s marks are read (by the `preview-api` lint, the API pages and the
//! editor), so a marker anywhere else would look like a promise withheld and
//! withhold nothing. And a marker on a private item, or on a trait's method
//! inside an impl, names something no other package reaches by that name.
//! Each is refused at the word.

use std::path::PathBuf;

use khora_db::{DependencyFiles, KhoraDatabase, SourceFile, SourceRoot};

/// The diagnostics of each `(path, text)`, compiled together. `resolved`
/// declares an (empty) dependency list, as `khora check` does, so which files
/// are `std` is decided by where they are on disk rather than by their
/// `module` line.
fn diagnostics(files: &[(&str, &str)], resolved: bool) -> Vec<Vec<String>> {
    let db = KhoraDatabase::new();
    let sources: Vec<SourceFile> = files
        .iter()
        .map(|(path, text)| SourceFile::new(&db, PathBuf::from(path), text.to_string()))
        .collect();
    SourceRoot::new(&db, sources.clone());
    if resolved {
        DependencyFiles::new(&db, vec![]);
    }
    sources
        .iter()
        .map(|f| khora_types::diagnostics(&db, *f).iter().map(|e| e.message.clone()).collect())
        .collect()
}

fn refused_with(found: &[String], words: &str) -> bool {
    found.iter().any(|m| m.contains(words))
}

const MARKED: &str = "pub unstable fn f() -> Int { 1 }\n";

/// The standard library's own mark is accepted.
#[test]
fn std_may_mark_an_item() {
    let found = diagnostics(&[("std/fixture.kh", &format!("module std::fixture;\n\n{MARKED}"))], false);
    assert!(found[0].is_empty(), "{:#?}", found[0]);
}

/// A package's mark is refused, by the `module` line when nothing was
/// resolved and by the file's place on disk when something was: a package
/// that names a module `std::..` is not the standard library.
#[test]
fn a_package_may_not_mark_an_item() {
    let mine = format!("module app::main;\n\n{MARKED}");
    let found = diagnostics(&[("app/src/main.kh", &mine)], false);
    assert!(refused_with(&found[0], "only the standard library"), "{:#?}", found[0]);

    let posing = format!("module std::fake;\n\n{MARKED}");
    let found = diagnostics(&[("app/src/fake.kh", &posing)], true);
    assert!(refused_with(&found[0], "only the standard library"), "{:#?}", found[0]);
}

/// A private item has nobody outside its module to warn.
#[test]
fn a_private_item_may_not_be_marked() {
    let found = diagnostics(
        &[("std/fixture.kh", "module std::fixture;\n\nunstable fn f() -> Int { 1 }\n")],
        false,
    );
    assert!(refused_with(&found[0], "not exported"), "{:#?}", found[0]);
}

/// A type's own method may be marked; a method of a trait impl belongs to the
/// trait and is reached through it, so the mark goes on the trait.
#[test]
fn a_method_is_marked_on_its_type_and_not_in_a_trait_impl() {
    let own = "module std::fixture;\n\n\
               pub type P = { x: Int };\n\n\
               impl P {\n  pub unstable fn m(self) -> Int { self.x }\n}\n";
    let found = diagnostics(&[("std/fixture.kh", own)], false);
    assert!(found[0].is_empty(), "{:#?}", found[0]);

    let in_trait_impl = "module std::fixture;\n\n\
                         pub trait T {\n  fn t(self) -> Int;\n}\n\n\
                         pub type P = { x: Int };\n\n\
                         impl T for P {\n  pub unstable fn t(self) -> Int { self.x }\n}\n";
    let found = diagnostics(&[("std/fixture.kh", in_trait_impl)], false);
    assert!(refused_with(&found[0], "mark the trait"), "{:#?}", found[0]);
}

/// A trait declaration's method is reached through the trait as well, and
/// written `pub` it would otherwise pass as exported: refused, naming why.
#[test]
fn a_method_of_a_trait_declaration_may_not_be_marked() {
    let in_trait = "module std::fixture;\n\n\
                    pub trait T {\n  pub unstable fn t(self) -> Int;\n}\n";
    let found = diagnostics(&[("std/fixture.kh", in_trait)], false);
    assert!(refused_with(&found[0], "a trait's method"), "{:#?}", found[0]);
}
