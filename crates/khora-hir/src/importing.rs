//! Which import brings in a name that was not found.
//!
//! **What this prevents: the commonest beginner's mistake answered with half
//! an answer.** Nothing in `std` is in scope unasked, so a first program that
//! forgets a line is told "cannot find `print` in this scope", which is true
//! and leaves the reader to search the library's pages for where `print` is.
//! The compilation holds every module it could be in.
//!
//! **What it costs:** every file's declarations, but only for a file with a
//! name that did not resolve. A file without one never asks, so it takes no
//! dependency on the rest of the program.

use khora_db::{Db, SourceFile};

use crate::{module_api, ItemKind};

/// Where a name was written, which decides what it could be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    /// `x: Name`, or the owner in `Name::empty()`.
    Type,
    /// `name`, or `name(..)`. A type too, whose name makes a newtype.
    Value,
}

impl Position {
    /// **What this prevents: advice that cannot work.** `s: string`, a type
    /// in many languages, was answered "import it from `std::schema`", which
    /// has a function of that name.
    fn takes(self, kind: ItemKind) -> bool {
        match kind {
            ItemKind::Type => true,
            ItemKind::Function | ItemKind::Const => self == Position::Value,
            ItemKind::Trait | ItemKind::Effect | ItemKind::Row | ItemKind::Context => {
                self == Position::Type
            }
        }
    }
}

/// The modules other than `file`'s own that export `name`, as an `import`
/// spells them: `std` first, then by path, so the order is the same each run.
fn exporters(db: &dyn Db, file: SourceFile, name: &str, position: Position) -> Vec<String> {
    let Some(root) = khora_db::source_root(db) else { return Vec::new() };
    let own = &module_api(db, file).module;
    let mut out: Vec<String> = Vec::new();
    for other in root.files(db) {
        let api = module_api(db, *other);
        let Some(module) = &api.module else { continue };
        let fits = |item: &crate::ApiItem| item.is_public && position.takes(item.kind);
        if own.as_ref() != Some(module) && api.item(name).is_some_and(fits) {
            out.push(module.segments().join("::"));
        }
    }
    out.sort_by_key(|module| (!module.starts_with("std::"), module.clone()));
    // One module may be several files, one to a platform.
    out.dedup();
    out
}

/// The module to import `name` from, quoted for a message to finish "import it
/// from" with; `None` for a name that no module exports.
///
/// **Every module that has it, when several do.** Which was meant cannot be
/// known here, and naming the first would send half the readers to the wrong
/// one.
pub fn import_from(
    db: &dyn Db,
    file: SourceFile,
    name: &str,
    position: Position,
) -> Option<String> {
    let modules: Vec<String> = exporters(db, file, name, position)
        .iter()
        .map(|module| format!("`{module}`"))
        .collect();
    match modules.as_slice() {
        [] => None,
        [only] => Some(only.clone()),
        [init @ .., last] => Some(format!("{} or {last}", init.join(", "))),
    }
}
