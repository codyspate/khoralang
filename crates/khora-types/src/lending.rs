//! `Array::with_data` on an array whose elements own a reference.
//!
//! **What this prevents: `khora check` passing a program `khora build`
//! refuses.** The lend hands C a pointer to the elements and a count, and an
//! element that owns a reference -- a `String`, a boxed record, a record held
//! inline that holds a `String` -- is a counted pointer nothing on the far
//! side counts. Code generation refused it, at the specialization it was
//! compiling; the checker said nothing, so the editor and `khora check` were
//! green on a program that does not build.
//!
//! **The same question the build asks, of the same layout.** Whether an
//! element owns a reference depends on which values the whole program lays
//! out inline ([`crate::unboxed::of_program`]): `{ a: Int, b: Int }` owns
//! nothing, `{ name: String }` does, and with `KHORA_UNBOXED=0` every record
//! is boxed and both do. So the answer comes from the program's layout, not
//! from the element's spelling.
//!
//! **At the specializations, for an element that is a type parameter.**
//! `fn count<A>(xs: Array<A>)` lends nothing until somebody picks `A`, and a
//! build refuses only the `A` it compiles. Each generic lend is asked at the
//! element types the program's concrete functions reach it with
//! ([`crate::mono::lend_reach`]), and refused at the lend for the ones that
//! own a reference -- `count` at `Int` checks, `count` at `String` does
//! not.
//!
//! What it differs in from a build, stated: every concrete function is a
//! root, so a lend only dead code reaches is refused here and compiled by no
//! build; and a call through a trait method is not followed, so a lend reached
//! only that way is still refused by the build alone.
//!
//! What it costs: one pass over the program's generic calls, once per change
//! to it, made only when some file has a generic lend. Asking at every
//! specialization instead (monomorphizing, as a build does) cost more than the
//! rest of the check together, and never finished on a program with branching
//! polymorphic recursion.

use khora_db::{Db, SourceFile};
use khora_hir::body::{Body, Expr, ExprId};
use khora_hir::{HirError, Resolution};

use crate::unboxed::Unboxed;
use crate::{BodyTypes, Type};

/// One body's `with_data` calls, each with the expression it lends.
struct Lends<'a> {
    name: &'a str,
    body: &'a Body,
    sites: Vec<(ExprId, ExprId)>,
}

/// Each `Array::with_data` in `file` whose elements own a reference.
pub(crate) fn lending_errors(db: &dyn Db, file: SourceFile) -> Vec<HirError> {
    let hir = khora_hir::body::bodies(db, file);
    // Cheap first: most files lend nothing, and those need no layout.
    let lends: Vec<Lends<'_>> = hir
        .iter()
        .map(|(name, body)| Lends { name, body, sites: sites(body) })
        .filter(|lends| !lends.sites.is_empty())
        .collect();
    if lends.is_empty() {
        return Vec::new();
    }
    let Some(root) = khora_db::source_root(db) else { return Vec::new() };
    let unboxed = crate::unboxed::of_program(db, root);
    let checked = crate::checked(db, file);
    let mut errors = Vec::new();
    let mut generic: Vec<&Lends<'_>> = Vec::new();
    for lends in &lends {
        let Some((_, types)) = checked.bodies.iter().find(|(n, _)| n == lends.name) else { continue };
        let mut waits = false;
        for (site, subject) in &lends.sites {
            match element(types, *subject) {
                Some(element) if settled(&element) => {
                    refuse(&unboxed, &element, lends.body.range(*site), &mut errors);
                }
                Some(_) => waits = true,
                None => {}
            }
        }
        if waits {
            generic.push(lends);
        }
    }
    if generic.is_empty() {
        return errors;
    }
    for (home, owner, site, element) in &crate::mono::lend_reach(db, root).lends {
        if *home != file {
            continue;
        }
        if let Some(lends) = generic.iter().find(|lends| lends.name == owner) {
            refuse(&unboxed, element, lends.body.range(*site), &mut errors);
        }
    }
    // One sentence per element type per lend, however many specializations
    // asked for it.
    let mut seen = std::collections::HashSet::new();
    errors.retain(|e| seen.insert((e.message.clone(), e.range)));
    errors
}

/// The `with_data` calls in `body`, each with the expression lent: the first
/// argument of `Array::with_data(xs, ..)`, or the receiver of
/// `xs.with_data(..)`. Whether that is an array is the types' question.
pub(crate) fn sites(body: &Body) -> Vec<(ExprId, ExprId)> {
    body.exprs()
        .filter_map(|(id, expr)| {
            let Expr::Call { callee, args } = expr else { return None };
            match body.expr(*callee) {
                Expr::Path(Resolution::TraitItem { name, .. }) if name == "with_data" => {
                    args.first().map(|subject| (id, *subject))
                }
                Expr::Field { base, name } if name == "with_data" => Some((id, *base)),
                _ => None,
            }
        })
        .collect()
}

/// The element type of `std::core::Array` that `subject` is, if it is one.
///
/// By the declaration, not the name: a program's own `Array` with its own
/// `with_data` lends nothing to C.
pub(crate) fn element(types: &BodyTypes, subject: ExprId) -> Option<Type> {
    match types.of(subject) {
        Type::Adt { name, home: Some(home), args }
            if name == "Array" && home.segments() == ["std", "core"] =>
        {
            args.first().cloned()
        }
        _ => None,
    }
}

fn refuse(unboxed: &Unboxed, element: &Type, range: text_size::TextRange, errors: &mut Vec<HirError>) {
    if !unboxed.owns_a_reference(element) {
        return;
    }
    errors.push(HirError {
        message: format!(
            "an `Array<{element}>` holds reference-counted objects, so its elements cannot be \
             lent across the C ABI — only an array of numbers can, as a pointer and a count"
        ),
        range,
    });
}

/// Whether `ty` names no type parameter and no unsolved variable, so the
/// layout can answer for it.
pub(crate) fn settled(ty: &Type) -> bool {
    match ty {
        Type::Param(_) | Type::Var(_) | Type::Unknown => false,
        Type::Adt { args, .. } => args.iter().all(settled),
        Type::Tuple(items) => items.iter().all(settled),
        Type::Fn { params, ret, requires, raises } => {
            params.iter().all(settled) && settled(ret) && settled(requires) && settled(raises)
        }
        Type::Applied { head, args } => settled(head) && args.iter().all(settled),
        Type::Row { fields, tail } => {
            fields.iter().all(|(_, t)| settled(t)) && tail.as_deref().is_none_or(settled)
        }
        Type::Assoc { owner, .. } => settled(owner),
        Type::Int
        | Type::Fixed(_)
        | Type::Float
        | Type::Bool
        | Type::Str
        | Type::Unit
        | Type::Ptr
        | Type::Char
        | Type::Const(_)
        | Type::Never => true,
    }
}
