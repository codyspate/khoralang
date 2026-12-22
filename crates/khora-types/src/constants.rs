//! A constant used from a module other than the one that declares it.

use khora_db::{Db, SourceFile};
use khora_hir::body::Expr;
use khora_hir::{HirError, ItemKind, Resolution};

/// Every mention, in `file`, of another module's constant whose value cannot
/// be made over there.
///
/// **What this prevents: a mention that `khora check` passes with nothing
/// behind it to call.** A constant used in its own file is a copy of its
/// initializer, checked where it lands. From another module it is a call to a
/// function made of the constant ([`khora_hir::body::const_bodies`]), and
/// where that function does not check there is none. The declaration is not
/// told, because the constant may be right for every use its own file makes
/// of it; see [`crate::Checked::unusable_constants`].
pub(crate) fn mention_errors(db: &dyn Db, file: SourceFile) -> Vec<HirError> {
    let Some(root) = khora_db::source_root(db) else { return Vec::new() };
    let scope = khora_hir::file_scope(db, file);
    let mut found = Vec::new();
    // The initializers of this file's own constants too: a constant may be
    // written in terms of another module's.
    let every =
        khora_hir::body::bodies(db, file).iter().chain(khora_hir::body::const_bodies(db, file));
    for (_, body) in every {
        for (id, expr) in body.exprs() {
            let Expr::Path(Resolution::Item { module, name, kind: ItemKind::Const }) = expr else {
                continue;
            };
            let Some(home) = khora_hir::module_graph(db, root).file(module) else { continue };
            // Under the name its own module gives it, which an alias changes.
            let declared = scope.origin(name).map_or(name, |origin| &origin.name);
            let checked = crate::checked(db, home);
            let Some((_, why)) = checked.unusable_constants.iter().find(|(n, _)| n == declared)
            else {
                continue;
            };
            // Already an error at the declaration, which is where to fix it.
            let unnamed = crate::unresolved::unresolved_type_errors(db, home);
            let told = checked.errors.contains(why)
                || khora_hir::body::const_bodies(db, home).iter().any(|(n, body)| {
                    let at = body.root.map(|root| body.range(root));
                    n == declared
                        && (!body.errors.is_empty()
                            || at.is_some_and(|at| unnamed.iter().any(|e| at.contains_range(e.range))))
                });
            if told {
                continue;
            }
            found.push(HirError {
                message: format!(
                    "`{name}` cannot be used outside `{}`, which declares it: {}",
                    module.segments().join("::"),
                    why.message
                ),
                range: body.range(id),
            });
        }
    }
    found
}
