//! `pub unstable`: who may write it, and what it marks.
//!
//! **What this prevents: a marker that withholds a promise nobody was told
//! about.** Only the standard library's marks are read -- by the
//! `preview-api` lint, the API pages and the editor -- because `std` is the
//! one library whose version is the language's, and so the one that needs a
//! way to ship an item before promising it. A package says what is settled
//! with its own version number. A marker written anywhere else would read as
//! "this may change" and warn no caller, so it is refused at the word.
//!
//! The same goes for a mark no caller could meet: on a private item, which
//! nothing outside its module names, and on a method of a trait impl or a
//! trait declaration, which is reached through the trait (mark the trait).
//!
//! **What it costs:** one walk over a file's tokens for the word, and, only
//! when one is found, the standard library's on-disk check, which
//! canonicalizes a path.

use khora_db::{Db, SourceFile};
use khora_hir::{HirError, ItemKind, ModulePath};
use khora_syntax::SyntaxKind;

/// Every `unstable` in `file` that may not stand where it is written.
pub(crate) fn marker_errors(db: &dyn Db, file: SourceFile) -> Vec<HirError> {
    let parse = khora_db::parse(db, file);
    let markers: Vec<_> = parse
        .syntax()
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| token.kind() == SyntaxKind::UNSTABLE_KW)
        .collect();
    if markers.is_empty() {
        return Vec::new();
    }
    let in_std = crate::standard_library::is_std_file(db, file);
    let mut out = Vec::new();
    for marker in markers {
        let range = marker.text_range();
        let Some(decl) = marker.parent() else { continue };
        let message = if !in_std {
            "only the standard library marks an item `unstable`. A package says what is \
             settled with its own version number; delete the word"
                .to_string()
        } else {
            match decl.parent().map(|p| p.kind()) {
                Some(SyntaxKind::IMPL_DECL) if is_trait_impl(&decl) => {
                    "a method of a trait impl is reached through the trait, so a mark here \
                     reaches no caller; mark the trait"
                        .to_string()
                }
                Some(SyntaxKind::TRAIT_DECL) => {
                    "a trait's method is reached through the trait; mark the trait".to_string()
                }
                _ if !exported(&decl) => {
                    "this item is not exported, so no other module can use it and nobody is \
                     told it may change; export it with `pub unstable` or delete the word"
                        .to_string()
                }
                _ => continue,
            }
        };
        out.push(HirError { message, range });
    }
    out
}

/// Whether the impl around the method `decl` is for a trait.
fn is_trait_impl(decl: &khora_syntax::SyntaxNode) -> bool {
    use khora_syntax::ast::AstNode;
    decl.parent()
        .and_then(khora_syntax::ast::ImplDecl::cast)
        .is_some_and(|block| !block.is_inherent())
}

/// Whether `decl` has the `pub` that exports it: the one before the marker.
fn exported(decl: &khora_syntax::SyntaxNode) -> bool {
    decl.children_with_tokens()
        .filter_map(|element| element.into_token())
        .take_while(|token| token.kind() != SyntaxKind::UNSTABLE_KW)
        .any(|token| token.kind() == SyntaxKind::PUB_KW)
}

/// What a use of a preview item has to say: which one, and of what kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewItem {
    /// The module that declares it.
    pub module: ModulePath,
    /// Its name there, which an import may have changed: `Owner::method` for a
    /// method.
    pub name: String,
}

/// Whether `module::name` is an item the standard library marks `unstable`.
///
/// `name` is the declaring module's own spelling; a caller holding an
/// aliased import asks its file scope for the original first. A mark in a
/// file that is not `std`'s is refused where it is written and means nothing
/// here.
pub fn preview_item(db: &dyn Db, module: &ModulePath, name: &str) -> Option<PreviewItem> {
    let file = declaring_file(db, module)?;
    // The mark first: it is a lookup, and the standard library's check
    // canonicalizes a path.
    let marked = khora_hir::module_api(db, file).item(name).is_some_and(|item| item.unstable);
    (marked && crate::standard_library::is_std_file(db, file))
        .then(|| PreviewItem { module: module.clone(), name: name.to_string() })
}

/// Whether the method `method` of the type `owner`, declared in `module`, is
/// a preview: marked itself, or a method of a marked type, which is as
/// unsettled as the type it belongs to.
pub fn preview_method(
    db: &dyn Db,
    module: &ModulePath,
    owner: &str,
    method: &str,
) -> Option<PreviewItem> {
    let file = declaring_file(db, module)?;
    let map = khora_hir::item_map(db, file);
    let method_marked = map
        .methods
        .iter()
        .any(|m| m.type_name == owner && m.name == method && m.trait_name.is_none() && m.unstable);
    let type_marked = map
        .item(owner)
        .is_some_and(|item| item.unstable && matches!(item.kind, ItemKind::Type | ItemKind::Effect));
    if !(method_marked || type_marked) || !crate::standard_library::is_std_file(db, file) {
        return None;
    }
    let name = if method_marked { format!("{owner}::{method}") } else { owner.to_string() };
    Some(PreviewItem { module: module.clone(), name })
}

/// The file that declares `module` in this compilation.
fn declaring_file(db: &dyn Db, module: &ModulePath) -> Option<SourceFile> {
    let root = khora_db::source_root(db)?;
    khora_hir::module_graph(db, root).file(module)
}

/// Every method the standard library marks on a type nobody declares --
/// `Int`, `String` and the rest -- as `(type, method, module of the impl)`.
///
/// A built-in type has no home module to look its methods up in, so this
/// walks the compilation's files once. A caller asking about many calls asks
/// this once and keeps the answer.
pub fn marked_builtin_methods(db: &dyn Db) -> Vec<(String, String, ModulePath)> {
    let Some(root) = khora_db::source_root(db) else { return Vec::new() };
    let mut out = Vec::new();
    for file in root.files(db) {
        let map = khora_hir::item_map(db, *file);
        let marked: Vec<_> = map
            .methods
            .iter()
            .filter(|m| m.unstable && m.trait_name.is_none() && khora_hir::is_builtin_type(&m.type_name))
            .collect();
        let Some(module) = map.module.as_ref() else { continue };
        if marked.is_empty() || !crate::standard_library::is_std_file(db, *file) {
            continue;
        }
        out.extend(marked.into_iter().map(|m| (m.type_name.clone(), m.name.clone(), module.clone())));
    }
    out
}

/// Whether `file` is one of the standard library's own, which may use its
/// preview items without being told: the lint is for the people who did not
/// write them. See `crate::forging::is_standard_library` for how it is
/// answered, and what it costs.
pub fn in_standard_library(db: &dyn Db, file: SourceFile) -> bool {
    crate::standard_library::is_std_file(db, file)
}
