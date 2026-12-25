//! Written syntax to a `Type`.
//!
//! One direction only, and no inference in it — this is what a type annotation
//! *says*, resolved against the names in scope. Rows are here too, because a
//! `with` or `raises` clause is written syntax like any other.

use super::*;

/// The labels and types of a record type's fields, in written order.
pub(crate) fn record_fields(
    r: &ast::RecordType,
    generics: &[String],
    homes: &TypeHomes,
) -> (Vec<String>, Vec<Type>) {
    let mut labels = Vec::new();
    let mut fields = Vec::new();
    for f in r.fields() {
        let Some(label) = f.name().and_then(|n| n.ident()) else { continue };
        labels.push(label);
        fields.push(type_of_syntax(f.ty().as_ref(), generics, homes));
    }
    (labels, fields)
}

/// Which clause a row is being read for.
///
/// The two are lowered by the same function and differ in one place: a `with`
/// clause may name a `row` declaration, and a `raises` clause may not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowClause {
    Requires,
    Raises,
}

/// Reads a `with` or `raises` clause into a row.
///
/// Absent means the closed empty row: a function with no clause requires
/// nothing and raises nothing, which is what makes those the safe defaults and
/// what an entry point has to reduce to.
pub(crate) fn row_of_syntax(
    clause: Option<&ast::Type>,
    kind: RowClause,
    generics: &[String],
    homes: &TypeHomes,
) -> Type {
    let Some(clause) = clause else { return Type::empty_row() };
    row_of_ref(&khora_hir::body::TypeRef::of_syntax(clause), kind, generics, homes)
}

/// The same, for a row a *body* wrote down inside a `let` annotation.
///
/// **One interpreter, reached from both.** `row_of_syntax` above resolves a
/// signature's clause by echoing it into a [`TypeRef`] and calling this, so
/// there is no second reading of `with Deps` or of `raises A + 'e` to drift
/// out of step with the first. What it costs is one allocation of the echo per
/// clause resolved, on a path that already allocates a `Type` per leaf.
///
/// [`TypeRef`]: khora_hir::body::TypeRef
pub(crate) fn row_of_ref(
    clause: &khora_hir::body::TypeRef,
    kind: RowClause,
    generics: &[String],
    homes: &TypeHomes,
) -> Type {
    use khora_hir::body::TypeRef;
    match clause {
        // `with { ledger: Ledger | 'e }`
        //
        // **A `row` among the tails is spliced, as one written by itself is.**
        // Read as a type it became the row's open end, a `Deps` that no caller
        // could supply, and the labels it lists were in scope nowhere.
        TypeRef::Row { fields, tails } => {
            let mut all: Vec<(String, Type)> =
                fields.iter().map(|(l, t)| (l.clone(), type_of_ref(t, generics, homes))).collect();
            let mut open = None;
            for tail in tails {
                match tail {
                    TypeRef::Named { name, .. } if homes.row(name).is_some() => {
                        all.extend(homes.row(name).into_iter().flatten().cloned());
                    }
                    // The first, as ever. A second open end is
                    // `row_merge_errors`'s to refuse.
                    tail => open = open.or_else(|| Some(type_of_ref(tail, generics, homes))),
                }
            }
            Type::row(all, open)
        }
        // `raises DbError + ModelError`. An error row labels each entry with
        // the error's own type name: two errors of one type cannot be told
        // apart, and by name is how they are handled.
        //
        // A row variable among the operands is the row's *tail*, not an entry
        // in it: `raises 'e + HttpError` means "whatever the caller's handler
        // can raise, and also this". Reading it as a label gave the row an
        // entry called `'e`, which no `raises` clause could ever satisfy.
        TypeRef::Union(operands) => {
            let mut fields = Vec::new();
            let mut tail = None;
            for operand in operands {
                match type_of_ref(operand, generics, homes) {
                    Type::Param(name) if name.starts_with('\'') => {
                        tail = Some(Type::Param(name));
                    }
                    resolved => fields.push((label_of(&resolved), resolved)),
                }
            }
            Type::row(fields, tail)
        }
        // `raises DbError`, `with Deps`, or a bare `'r`.
        other => {
            // **A `row` declaration is spliced, not labeled.** `with Deps`
            // means the capabilities `Deps` names, so the fields replace the
            // clause outright -- a row is structural and there is nothing to
            // point at. Only for `with`: a row in a `raises` clause would put
            // capability entries in an error row, which is a different mistake
            // and is reported rather than obeyed.
            if kind == RowClause::Requires {
                if let TypeRef::Named { name, .. } = other {
                    if !name.starts_with('\'') {
                        if let Some(fields) = homes.row(name) {
                            return Type::row(fields.to_vec(), None);
                        }
                    }
                }
            }
            let ty = type_of_ref(other, generics, homes);
            match &ty {
                // A bare row variable is the whole row.
                Type::Param(name) if name.starts_with('\'') => Type::row(Vec::new(), Some(ty)),
                // **And so is an associated item**, which is what lets a trait
                // say "my implementations decide what this requires":
                // `fn next(self) -> .. with Self::Effects`. Opaque here and
                // resolved per impl, exactly as `Self::Item` is -- the row's
                // tail is the natural place for something whose fields are not
                // known yet.
                Type::Assoc { .. } if kind == RowClause::Requires => {
                    Type::row(Vec::new(), Some(ty))
                }
                _ => Type::row(vec![error_label(&ty)], None),
            }
        }
    }
}

/// `Raised`'s type argument, read as the row it is.
///
/// **`Raised<A + B>` is a row, written as `raises` writes one.** Read as an
/// ordinary type argument, `A + B` has nothing to mean and `Raised<Pay>` would
/// be a `Pay` where `attempt`'s `Raised<'er>` holds a row, so the two would
/// never unify. A `_` or a name that did not resolve stays `Unknown` rather
/// than becoming a one-entry row of nothing.
fn raised_argument(written: &khora_hir::body::TypeRef, generics: &[String], homes: &TypeHomes) -> Type {
    let row = row_of_ref(written, RowClause::Raises, generics, homes);
    match &row {
        Type::Row { fields, tail: None } if fields.len() == 1 && matches!(fields[0].1, Type::Unknown) => {
            Type::Unknown
        }
        _ => row,
    }
}

/// One entry of an error row, labeled by the error type's own name.
pub(crate) fn error_label(resolved: &Type) -> (String, Type) {
    let label = match resolved {
        Type::Adt { name, .. } => name.clone(),
        Type::Param(name) => name.clone(),
        other => other.to_string(),
    };
    (label, resolved.clone())
}

/// Maps written syntax to a type.
///
/// `generics` are the names in scope as rigid parameters — a bare `A` inside
/// `fn f<A>(..)` is [`Type::Param`], not an undeclared ADT. Anything else
/// unrecognized becomes [`Type::Unknown`], which suppresses follow-on errors.
pub(crate) fn type_of_syntax(ty: Option<&ast::Type>, generics: &[String], homes: &TypeHomes) -> Type {
    let Some(ty) = ty else { return Type::Unknown };
    match ty {
        ast::Type::Unit(_) => Type::Unit,
        // `(Int, Bool) -> Int`. The parameter list parses as whatever shape the
        // parentheses made of it: a tuple for several, a paren for one, a unit
        // for none. All three mean the same thing here.
        ast::Type::Fn(f) => {
            let params = match f.param_type() {
                Some(ast::Type::Tuple(t)) => {
                    t.elements().map(|e| type_of_syntax(Some(&e), generics, homes)).collect()
                }
                Some(ast::Type::Unit(_)) | None => Vec::new(),
                Some(ast::Type::Paren(p)) => {
                    vec![type_of_syntax(p.inner().as_ref(), generics, homes)]
                }
                Some(other) => vec![type_of_syntax(Some(&other), generics, homes)],
            };
            let ret = type_of_syntax(f.return_type().as_ref(), generics, homes);
            Type::Fn {
                params,
                ret: Box::new(ret),
                requires: Box::new(row_of_syntax(
                    f.with_clause().and_then(|c| c.row()).as_ref(),
                    RowClause::Requires,
                    generics,
                    homes,
                )),
                raises: Box::new(row_of_syntax(
                    f.raises_clause().and_then(|c| c.row()).as_ref(),
                    RowClause::Raises,
                    generics,
                    homes,
                )),
            }
        }
        // A bare integer in type position is a const-generic argument.
        ast::Type::Literal(l) => l.value().map(Type::Const).unwrap_or(Type::Unknown),
        ast::Type::Tuple(t) => {
            let items: Vec<Type> =
                t.elements().map(|e| type_of_syntax(Some(&e), generics, homes)).collect();
            if items.is_empty() { Type::Unit } else { Type::Tuple(items) }
        }
        ast::Type::Path(p) => {
            // A bare `'r`. It has no `Path` of its own — it is one token — so
            // without this it read as the empty name and became `Unknown`,
            // which then absorbed whatever it was unified with and made every
            // row-polymorphic signature pass by saying nothing.
            if let Some(row_var) = p.row_var() {
                return Type::Param(row_var.text().to_string());
            }
            let name = p.path().map(|p| p.text_path()).unwrap_or_default();
            let error_row = name.rsplit("::").next() == Some(RAISED_TYPE);
            let args: Vec<Type> = p
                .type_args()
                .map(|a| {
                    a.args()
                        .map(|t| {
                            if error_row {
                                raised_argument(&khora_hir::body::TypeRef::of_syntax(&t), generics, homes)
                            } else {
                                type_of_syntax(Some(&t), generics, homes)
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            named_type(&name, args, generics, homes)
        }
        // `{}`, `{ db: Db }`, `{ 'ef | db: Db }` -- a **row**, in a position
        // that is not a `with` or `raises` clause. The only place one can be
        // written is as a type argument, because a type may take a row
        // parameter: `Fiber<A, 'er>` carries the row its body raises, and
        // `Fibers::adopt` names the empty one to say a child it adopts must
        // have settled its failures already.
        //
        // **This fell through to `Unknown`, and `Unknown` absorbs whatever it
        // meets.** So `Fiber<(), {}>` meant `Fiber<(), ?>` and accepted a fiber
        // that could still fail; `adopt`'s promise was a comment. Errata 59,
        // and the same shape as errata 30 three lines above -- a type the
        // converter did not recognize became the one that agrees with
        // everything, so the signature passed by saying nothing.
        ast::Type::Record(_) => row_of_syntax(Some(ty), RowClause::Requires, generics, homes),
        // **Parentheses around a type mean grouping and nothing else.** This
        // fell to the arm below, and `Unknown` agrees with everything -- so
        // `fn f(xs: List<(Int)>)` accepted a `List<String>` and said nothing.
        // A reader adding parentheses to a type is clarifying it, and what
        // they got was the checking of that position switched off.
        ast::Type::Paren(p) => type_of_syntax(p.inner().as_ref(), generics, homes),
        // **`Unknown` is a permissive default and this is the third time.**
        // Errata 60 named the shape -- "a permissive default is not a small
        // bug, and it hides in the arm nobody wrote" -- about `_ =>
        // Type::Unknown` in two other matches. What is left here is `Union`,
        // `Variant` and `Forall` in a position that is not a row, and each is
        // a construct with no meaning as a type argument rather than one whose
        // meaning is "anything".
        //
        // Still `Unknown`, because this function has no channel to report on
        // and inventing a nominal type here would produce a second, worse
        // message. `crate::unresolved` walks the syntax and reports them at
        // the range they were written, which is the only place that can.
        //
        // **Named rather than a `_`, so the next variant is a compile error.**
        // Errata 30, 59, 60 and 88 are all one story: a shape this converter
        // did not recognize became the type that agrees with everything, and
        // the signature passed by saying nothing. A catch-all is why each of
        // those was found by a user rather than by the compiler -- adding a
        // variant to `ast::Type` compiled clean and silently switched off the
        // checking of whatever was written in it. Listing them means the
        // author of the eleventh variant is asked what it means here.
        ast::Type::Union(_) | ast::Type::Variant(_) | ast::Type::Forall(_) => Type::Unknown,
    }
}

/// A type written as a name and some arguments, resolved against the type
/// parameters in scope.
///
/// The single place a type *name* means something. Reached from the syntax
/// above and from a [`TypeRef`] below, because two interpreters of one name is
/// how the two come to disagree — and the disagreement is silent.
pub(crate) fn named_type(
    name: &str,
    args: Vec<Type>,
    generics: &[String],
    homes: &TypeHomes,
) -> Type {
    // `T::Item` where `T` is a parameter in scope is a projection, not a type
    // whose name happens to contain `::`.
    if let Some((owner, assoc)) = name.split_once("::") {
        if generics.iter().any(|g| g == owner) {
            return Type::Assoc {
                owner: Box::new(Type::Param(owner.to_string())),
                name: assoc.to_string(),
            };
        }
    }

    match name {
        "Int" | "I64" => Type::Int,
        "Float" => Type::Float,
        "Bool" => Type::Bool,
        "Char" => Type::Char,
        "String" => Type::Str,
        "Ptr" => Type::Ptr,
        // **The bottom type, and it was not reaching it.** `std::core` declares
        // `pub type Never;`, so a mention of the name resolved through
        // `homes.of` to an ordinary opaque `Type::Adt` -- while the solver's
        // own `Type::Never`, the type a `raise` already has, sat next to it
        // unrelated. Everything a bottom type needs was built and working:
        // `raise` in one arm of a `match` discharges against a caller's `A`
        // today. The name simply never arrived.
        //
        // So this is a binding rather than a feature. What it buys is that a
        // function which stops the program can be written in the branch of an
        // `if` whose other branch produces a generic -- `Vector::at` is the
        // first, and every later `std` function that traps on a type it does
        // not choose is the rest.
        //
        // The declaration in `core.kh` stays: it is what `Never` is documented
        // on and what an `import` can name, the same way `pub fn print` is
        // declared without a body. Nothing resolves *to* it any more.
        "Never" => Type::Never,
        "" => Type::Unknown,
        other if IntKind::parse(other).is_some() => {
            Type::Fixed(IntKind::parse(other).expect("just checked"))
        }
        other if generics.iter().any(|g| g == other) => {
            if args.is_empty() {
                Type::Param(other.to_string())
            } else {
                Type::Applied { head: Box::new(Type::Param(other.to_string())), args }
            }
        }
        // **A row variable is a parameter whether or not it is in scope.** The
        // leading `'` cannot begin an identifier, so nothing declares a type by
        // this name and `homes.of` can only answer `None` — which produces an
        // `Adt` with no home that unifies with no row and reports against the
        // wrong thing. Out of scope is an error, and it is reported where the
        // name was written; the type it gets here decides what the *second*
        // message says.
        //
        // **This arm must stay above the `homes.of` arm below.** Its position
        // is the behavior, not a formatting choice: `homes.of("'er")` answers
        // `None`, so moving this down sends every row variable into the
        // homeless-`Adt` branch and the misreport comes straight back. A test
        // pins it — `a_row_variable_is_a_parameter_not_a_homeless_adt` in this
        // file's `tests` module, which asserts on the type rather than on a
        // diagnostic so it cannot be satisfied by a reworded message.
        other if other.starts_with('\'') => Type::Param(other.to_string()),
        // **A trait is not a type, and making one of it reported the mistake
        // as its own consequences.** `item: Show` became a nominal `Show`
        // with no impls, so the body was told ``Show` does not implement
        // `Show`` and every caller ``expected `Show`, found `String``.
        // `crate::unresolved` reports the name where it was written, with
        // the generic spelling; `Unknown` keeps both follow-ons quiet.
        other if homes.is_trait(other) => Type::Unknown,
        other => match homes.of(other) {
            // The declared name, not the local spelling. An alias renames a
            // mention and not a type: `import other::{Point as Other}` used to
            // key the import under `Other`, and a rename invented a type.
            Some((home, declared)) => Type::Adt { name: declared, home: Some(home), args },
            // Nothing declares it. Already an error where the name was
            // resolved, and `home: None` keeps it from quietly unifying with a
            // real type that happens to share the spelling.
            None => Type::Adt { name: other.to_string(), home: None, args },
        },
    }
}

/// The same, for a type a *body* wrote down: a `let` annotation.
///
/// [`TypeRef::Opaque`] becomes `Unknown`, which unifies with everything and so
/// checks nothing — the shapes it stands for are the ones the echo does not
/// carry yet, and saying nothing about them is what every annotation used to
/// get.
pub fn type_of_ref(
    ty: &khora_hir::body::TypeRef,
    generics: &[String],
    homes: &TypeHomes,
) -> Type {
    use khora_hir::body::TypeRef;
    match ty {
        TypeRef::Unit => Type::Unit,
        TypeRef::Const(value) => Type::Const(*value),
        TypeRef::Opaque => Type::Unknown,
        // A clause absent is the closed empty row, which is what a signature
        // without clauses gets: a closure that raises against this annotation
        // is refused, the same way it is refused against a parameter written
        // the same way.
        //
        // A clause present is read by `row_of_ref` — the same function the
        // signature path reads it with, so `with Deps` and `raises A + 'e`
        // mean in an annotation what they mean in a signature.
        TypeRef::Fn { params, ret, requires, raises } => Type::Fn {
            params: params.iter().map(|t| type_of_ref(t, generics, homes)).collect(),
            ret: Box::new(type_of_ref(ret, generics, homes)),
            requires: Box::new(match requires {
                Some(row) => row_of_ref(row, RowClause::Requires, generics, homes),
                None => Type::empty_row(),
            }),
            raises: Box::new(match raises {
                Some(row) => row_of_ref(row, RowClause::Raises, generics, homes),
                None => Type::empty_row(),
            }),
        },
        TypeRef::Tuple(items) => {
            let items: Vec<Type> = items.iter().map(|t| type_of_ref(t, generics, homes)).collect();
            if items.is_empty() { Type::Unit } else { Type::Tuple(items) }
        }
        TypeRef::Named { name, args } => {
            let error_row = name.rsplit("::").next() == Some(RAISED_TYPE);
            let args = args
                .iter()
                .map(|t| {
                    if error_row {
                        raised_argument(t, generics, homes)
                    } else {
                        type_of_ref(t, generics, homes)
                    }
                })
                .collect();
            named_type(name, args, generics, homes)
        }
        // A row written as a type argument. `Opaque` here made the row slot
        // `Type::Unknown`, and `undetermined` refuses an ADT holding one.
        //
        // **`Requires` rather than a choice.** A row in type-argument position
        // has no clause flavor — nothing wrote `with` or `raises` around it —
        // so one had to be picked, and the flavors differ in exactly one way:
        // `Requires` is what enables the `homes.row` splice for a named `row`
        // declaration. That splice cannot be reached from here, because it is
        // guarded by `TypeRef::Named` inside the `Union` arm and a bare `Row`
        // never enters it. Verified: output is byte-identical with either
        // flavor, for a named `row` declaration used as a type argument.
        //
        // So this is safe rather than arbitrary, and it is safe *because of
        // that guard*. Anyone widening the `Union` arm's splice to reach bare
        // rows makes the flavor observable here and has to choose again.
        TypeRef::Row { .. } => row_of_ref(ty, RowClause::Requires, generics, homes),
        // A `+` chain in a position that is not a clause. `A + B` has no
        // meaning as a type on its own — only as a row — and `Unknown` is
        // what the signature path answers for the same shape. Reported by
        // `crate::unresolved` at the range it was written, which is the only
        // place with a channel to report on.
        TypeRef::Union(_) => Type::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row variable resolves to a parameter, not to a homeless ADT.
    ///
    /// **This pins the order of two arms in `named_type`.** The `'`-prefix arm
    /// sits above the `homes.of` arm, and that position is the behavior:
    /// `homes.of("'er")` answers `None`, because a leading `'` cannot begin an
    /// identifier and nothing can declare a type by that name. Move the arm
    /// below and every row variable becomes `Adt { home: None }`, which
    /// unifies with no row and reports against the wrong thing — the misreport
    /// this arm was added to fix.
    ///
    /// Asserting on the *type* rather than on a diagnostic is deliberate: a
    /// test that reads an error message can be satisfied by rewording it, and
    /// what matters here is which branch the name took.
    #[test]
    fn a_row_variable_is_a_parameter_not_a_homeless_adt() {
        let homes = TypeHomes::default();

        // In scope or not, the answer is the same. Out-of-scope is an error,
        // but it is reported where the name was written, and the type decided
        // here is what the *second* message talks about.
        for name in ["'er", "'ef", "'r"] {
            let got = named_type(name, Vec::new(), &[], &homes);
            assert_eq!(
                got,
                Type::Param(name.to_string()),
                "{name} took the `homes.of` branch, so the `'`-prefix arm is \
                 no longer above it"
            );
        }

        // The contrast that makes the assertion mean something: an ordinary
        // undeclared name *does* belong in the homeless-`Adt` branch.
        assert!(
            matches!(
                named_type("Nowhere", Vec::new(), &[], &homes),
                Type::Adt { home: None, .. }
            ),
            "an undeclared ordinary name should still be a homeless Adt"
        );
    }

    /// `khora-hir` decides whether importing a name is allowed; this file
    /// decides whether the name means a builtin. They have to be the same set.
    ///
    /// **They cannot share a function.** `khora-types` depends on `khora-hir`,
    /// so the list lives over there and this is the only side that can compare
    /// them. Without this, adding a width to `IntKind` would leave
    /// `import std::core::{I128}` rejected for a type the language has, and
    /// nothing would notice until somebody wrote it.
    #[test]
    fn builtin_names_agree() {
        let homes = TypeHomes::default();
        let candidates = [
            "Int", "I64", "Float", "Bool", "String", "Ptr", "Never", "I8", "I16", "I32", "U8",
            "U16", "U32", "U64", "I128", "U128", "I7", "Integer", "Str", "List", "Option", "Foo",
            "", "I", "U",
        ];
        for name in candidates {
            // A name this file knows is anything it does not hand to `homes`,
            // which is what produces an `Adt`.
            let known = !matches!(
                named_type(name, Vec::new(), &[], &homes),
                Type::Adt { .. } | Type::Unknown
            );
            assert_eq!(
                known,
                khora_hir::is_builtin_type(name),
                "`{name}`: this file says builtin={known}, khora-hir disagrees"
            );
        }
    }
}
