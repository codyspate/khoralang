//! `preview-api`: a use of an item the standard library marks `unstable`.
//!
//! **What this prevents: a program coming to depend on something that may
//! change in a minor release, with nothing in the build saying so.** `std`
//! ships some items before promising them (`pub unstable fn ..`), so that a
//! shape can be used and then fixed without waiting for a major version. The
//! compatibility promise does not cover them, and this lint is how a program
//! that uses one finds out. It warns and never refuses: an existing program
//! keeps building, and a project that has decided sets the lint to `allow`
//! in `[lints]`.
//!
//! # What counts as a use
//!
//! Every place a program names the item, each reported where it is written:
//!
//! - an import of it, aliased or not;
//! - a mention in a body: a call, a value (`let f = race`), a case of a
//!   marked type, built or matched, and `Type::f` naming a marked type or a
//!   marked function of an unmarked one;
//! - a method call, `x.claim()`, on a marked method or on any method of a
//!   marked type -- a method of a preview type is as unsettled as the type,
//!   though nothing at the call names it;
//! - a type written anywhere a type is: a signature, an annotation, a type
//!   argument, a bound, an `impl` head.
//!
//! # What it does not report
//!
//! - `std`'s own uses, which its authors wrote knowing.
//! - A value whose *type* is a preview type and whose every mention is
//!   inferred: `let e = attempt(f)` holding a preview type reports nothing
//!   until something names the type or calls a method of it. The type is a
//!   property of the expression, and reporting every expression of it would
//!   say one thing many times.
//! - A call of a settled trait's method on a value of a preview type:
//!   `failure.show()` on a `Raised` names `Show`, whose promise is the
//!   trait's. Only the type's own methods count as the type's.
//!
//! **What it costs:** one pass over each body's expressions and patterns and
//! one over the file's type syntax, asking each named item's declaring file
//! for its mark. A mark is a lookup; the standard library's on-disk check runs
//! only for an item that is marked.

use khora_db::{Db, SourceFile};
use khora_hir::body::{Body, Expr, Pat};
use khora_hir::{FileScope, ImportKind, ModulePath, Resolution};
use khora_syntax::{SyntaxKind, SyntaxNode};
use khora_types::{BodyTypes, PreviewItem};
use text_size::TextRange;

use crate::Finding;

/// A use of an item `std` marks `unstable`.
pub const PREVIEW_API: &str = "preview-api";

/// Every use of a preview item in `file`.
pub(crate) fn preview_uses(
    db: &dyn Db,
    file: SourceFile,
    typed: &[(&Body, Option<&BodyTypes>)],
    out: &mut Vec<Finding>,
) {
    if khora_types::in_standard_library(db, file) {
        return;
    }
    let mut found: Vec<(TextRange, PreviewItem)> = Vec::new();
    let scope = khora_hir::file_scope(db, file);

    for import in &khora_hir::item_map(db, file).imports {
        let ImportKind::Named(names) = &import.kind else { continue };
        for name in names {
            if let Some(item) = khora_types::preview_item(db, &import.path, &name.name) {
                found.push((name.range, item));
            }
        }
    }

    let builtins = khora_types::marked_builtin_methods(db);
    let homes = khora_types::type_homes(db, file);
    for (body, types) in typed {
        for (id, expr) in body.exprs() {
            let item = match expr {
                Expr::Path(resolution) => named(db, scope, homes, resolution),
                Expr::Record { owner: Some(owner), .. } => type_named(db, homes, owner),
                Expr::Call { callee, .. } => {
                    let Expr::Field { base, name } = body.expr(*callee) else { continue };
                    let Some(types) = types else { continue };
                    let Some((key, _)) = types.instantiation(*callee) else { continue };
                    if let Some(item) = method_called(db, homes, &builtins, key, name, types.of(*base)) {
                        found.push((body.range(*callee), item));
                    }
                    continue;
                }
                _ => None,
            };
            if let Some(item) = item {
                found.push((body.range(id), item));
            }
        }
        for (id, pat) in body.pats() {
            let resolution = match pat {
                Pat::Path(r) | Pat::TupleStruct { resolution: r, .. } | Pat::Record { resolution: r, .. } => r,
                Pat::Missing | Pat::Wildcard | Pat::Bind(_) | Pat::Literal(_) | Pat::Tuple(_) => continue,
            };
            if let Some(item) = named(db, scope, homes, resolution) {
                found.push((body.pat_range(id), item));
            }
        }
    }

    let parse = khora_db::parse(db, file);
    if let Some(root) = khora_db::source_root(db) {
        for node in parse.syntax().descendants().filter(|n| n.kind() == SyntaxKind::PATH_TYPE) {
            let Some(path) = node.children().find(|n| n.kind() == SyntaxKind::PATH) else { continue };
            let segments: Vec<String> = path
                .children()
                .filter(|n| n.kind() == SyntaxKind::NAME_REF)
                .map(|n| n.text().to_string().trim().to_string())
                .collect();
            let item = match segments.as_slice() {
                [] => None,
                [only] if names_a_type_parameter(&node, only) => None,
                [only] => type_named(db, homes, only),
                _ => match khora_hir::resolve_path(db, root, file, &segments) {
                    Ok(Resolution::Item { module, name, .. }) => khora_types::preview_item(db, &module, &name),
                    _ => None,
                },
            };
            if let Some(item) = item {
                found.push((path.text_range(), item));
            }
        }
    }

    found.sort_by_key(|(range, _)| (range.start(), range.end()));
    found.dedup_by(|a, b| a.0 == b.0);
    for (range, item) in found {
        let written = format!("{}::{}", item.module.segments().join("::"), item.name);
        out.push(Finding {
            lint: PREVIEW_API,
            message: format!(
                "`{written}` is a preview: it may change in a minor release, and the \
                 compatibility promise does not cover it. `{PREVIEW_API} = \"allow\"` in \
                 `[lints]` accepts that"
            ),
            range,
            fix: None,
        });
    }
}

/// The preview item a resolved path in a body names, if it names one.
fn named(
    db: &dyn Db,
    scope: &FileScope,
    homes: &khora_types::TypeHomes,
    resolution: &Resolution,
) -> Option<PreviewItem> {
    match resolution {
        // The resolution carries this file's spelling; the mark is on the
        // declaring module's.
        Resolution::Item { module, name, .. } => {
            let declared = scope
                .origin(name)
                .filter(|origin| &origin.module == module)
                .map_or(name.as_str(), |origin| origin.name.as_str());
            khora_types::preview_item(db, module, declared)
        }
        Resolution::Variant { module, type_name, .. } => khora_types::preview_item(db, module, type_name),
        // `Owner::f`: a function of a type, or of a trait. The owner is this
        // file's spelling, so its home is asked of the file's type names.
        Resolution::TraitItem { owner, name } => {
            let (module, declared) = homes.of(owner)?;
            khora_types::preview_method(db, &module, &declared, name)
                .or_else(|| khora_types::preview_item(db, &module, &declared))
        }
        Resolution::Unsupported(_) => None,
    }
}

/// The preview item a type name written in this file means, if any.
fn type_named(db: &dyn Db, homes: &khora_types::TypeHomes, local: &str) -> Option<PreviewItem> {
    let (module, declared) = homes.of(local)?;
    khora_types::preview_item(db, &module, &declared)
}

/// The preview a method call reaches, from the signature key the checker
/// chose for it: `#Head::m` for a type's own method, `Trait::m` for a trait's.
fn method_called(
    db: &dyn Db,
    homes: &khora_types::TypeHomes,
    builtins: &[(String, String, ModulePath)],
    key: &str,
    method: &str,
    receiver: &khora_types::Type,
) -> Option<PreviewItem> {
    let suffix = format!("::{method}");
    match key.split_once('#') {
        // A type's own method: the receiver's type says which module.
        Some(("", rest)) => {
            let head = rest.strip_suffix(&suffix)?;
            match khora_types::traits::home_of(receiver) {
                Some(home) => khora_types::preview_method(db, &home, head, method),
                None => builtins
                    .iter()
                    .find(|(ty, m, _)| ty == head && m == method)
                    .map(|(ty, m, module)| PreviewItem { module: module.clone(), name: format!("{ty}::{m}") }),
            }
        }
        // `Trait#Head::m`, a trait's method reached through one impl: the
        // trait is what was named.
        Some((trait_name, _)) => type_named(db, homes, trait_name),
        None => type_named(db, homes, key.strip_suffix(&suffix)?),
    }
}

/// Whether a function or impl around `at` declares a type parameter `name`,
/// which then means the parameter and not an item of that name.
fn names_a_type_parameter(at: &SyntaxNode, name: &str) -> bool {
    at.ancestors()
        .filter_map(|scope| scope.children().find(|n| n.kind() == SyntaxKind::TYPE_PARAMS))
        .any(|params| {
            params
                .descendants()
                .filter(|n| n.kind() == SyntaxKind::NAME)
                .any(|n| n.text().to_string().trim() == name)
        })
}
