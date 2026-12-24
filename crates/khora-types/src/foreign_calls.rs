//! The capability a C call needs: `foreign: Foreign`, in every bodiless
//! `extern fn` a program declares.
//!
//! **What this prevents: a function that calls C and says nothing.** A C
//! function can read a file, dial a host or write another function's memory,
//! and `extern fn getppid() -> I32;` called from `fn add(a: Int, b: Int)`
//! left `add` looking like arithmetic, in a dependency as much as in the
//! program. `[permissions] extern` decides which packages may declare one;
//! nothing said which functions use it.
//!
//! **Added to the declaration's row, so there is no second rule.** The
//! declaration's type is what every use of it is checked against: a direct
//! call, `let f = getppid`, a closure around it, a function it is passed to.
//! A `with` row written on the declaration is kept beside it.
//!
//! **What it costs:** a program that calls C writes the row, from `main`
//! down. Nothing at run time at the C boundary, where a row is a permission
//! and not an argument (`docs/design/ffi.md`); a Khora function in between
//! passes one more argument.
//!
//! **What it does not say:** what the C code does. `Foreign` in a signature
//! means "anything the process can do".

use khora_db::{Db, SourceFile};
use khora_hir::ModulePath;

use crate::Type;

/// The label the capability has in the row of every foreign function.
pub(crate) const LABEL: &str = "foreign";

/// `requires`, the row written on a bodiless `extern fn` of `file`, with
/// `foreign: Foreign` in it.
///
/// Unchanged for `std`, whose C calls are behind capabilities of its own or
/// on the published list of what a signature does not say. Unchanged too in a
/// compilation with no `std::foreign` module, which only a test harness
/// compiling a file without `std` is: there the name does not exist, so
/// nothing could supply it.
///
/// **Replaces an entry already called `foreign`**, so that `with { foreign:
/// Clock }` on the declaration does not take its place;
/// `foreign_import_errors` refuses that spelling.
pub(crate) fn with_foreign(db: &dyn Db, file: SourceFile, requires: Type) -> Type {
    let home = ModulePath::new(vec!["std".to_string(), "foreign".to_string()]);
    let declared = khora_db::source_root(db).is_some_and(|root| khora_hir::module_graph(db, root).file(&home).is_some());
    if !declared || crate::standard_library::is_std_file(db, file) {
        return requires;
    }
    let (mut fields, tail) = match requires {
        Type::Row { fields, tail } => (fields, tail),
        other => (Vec::new(), Some(Box::new(other))),
    };
    fields.retain(|(label, _)| label != LABEL);
    fields.push((LABEL.to_string(), Type::adt_in("Foreign", Some(home))));
    Type::row(fields, tail.map(|t| *t))
}
