//! Values whose type nothing decides, where a build needs to know it.
//!
//! `let xs = []; List::length(xs)` leaves the element type a variable, which
//! is no obstacle to type-checking `xs` and is one to compiling
//! `List::length` for it: the copy made for this call binds the head of the
//! list to a local, and a local has to have a size.

use std::collections::{HashMap, HashSet};

use khora_db::{Db, SourceFile, SourceRoot};
use khora_hir::body::{Body, Expr, ExprId, LocalId, Pat, Stmt};
use khora_hir::HirError;
use text_size::TextRange;

use crate::mono::{callee_of, units, whole_traits};
use crate::unify::TypeVar;
use crate::{BodyTypes, Type};

/// Every undecided type in the program that a build would refuse, by file.
///
/// **What this prevents: `khora check` passing a program `khora build`
/// refuses inside `std`.** `Option::is_none(Option::None)` was "no errors",
/// and then "the type of `_v` is not determined" about a local of
/// `Option::is_none`'s. The checker leaves such a variable alone because most
/// of them are harmless: `let xs = [];` never used again, or `Result::Ok(3)`
/// whose error type no arm binds, both build and run. So this asks, for each
/// type parameter of each generic function, whether compiling the function
/// needs it known ([`needs_known`]), and refuses a call that leaves one of
/// *those* undecided, where the program wrote it.
///
/// **A type parameter is never reported.** Inside a generic function `A` is
/// its caller's to decide, whether or not it has a caller. A variable in a
/// generic function's body is reported, because no caller can decide it.
///
/// Like the checker's other rules, code nothing reaches is asked too, which a
/// build does not compile. What it costs: one pass over every body in the
/// program per change to it, as `mono::handoff_reach` makes, and one lookup of
/// the impl behind each call a generic body makes.
#[salsa::tracked(returns(ref))]
pub(crate) fn undetermined_types(db: &dyn Db, root: SourceRoot) -> Vec<(SourceFile, HirError)> {
    let units = units(db, root.files(db));
    let whole = whole_traits(&units);

    // Which of each generic body's parameters a build needs known, and the
    // calls each makes that hand one of them on.
    let mut known: HashMap<(usize, String), Vec<bool>> = HashMap::new();
    let mut calls: Vec<Forwarded> = Vec::new();
    for (index, unit) in units.iter().enumerate() {
        for (name, types) in &unit.checked.bodies {
            let Some(signature) = unit.types.signatures.get(name.as_str()) else { continue };
            if signature.generics.is_empty() {
                continue;
            }
            let Some(body) = khora_hir::body::emitted_body(db, unit.file, name) else { continue };
            let answers = !crate::can_raise(signature) || !never_answers(body.root, types);
            let declared = || signature.params.iter().chain(answers.then_some(&signature.ret));
            let flags = signature
                .generics
                .iter()
                .map(|p| {
                    let is = |ty: &Type| matches!(ty, Type::Param(q) if q == p);
                    declared().any(is) || needs_known(body, types).any(|(_, ty)| is(ty))
                })
                .collect();
            let key = (index, name.clone());
            for (site, (callee, args)) in types.instantiations() {
                let home = types.static_home(*site);
                if let Some((target, args)) = callee_of(&units, &whole, index, callee, args, home) {
                    if args.iter().any(|a| matches!(a, Type::Param(_))) {
                        calls.push(Forwarded { from: key.clone(), target, args });
                    }
                }
            }
            known.insert(key, flags);
        }
    }

    // A parameter handed on to a function that needs it known is needed too.
    // Flags only turn on, so this ends; recursion is an ordinary cycle. Each
    // function is looked at again only when one of its own turns on, because
    // asking every call each round is quadratic in a long chain of calls.
    let mut callers: HashMap<&(usize, String), Vec<&Forwarded>> = HashMap::new();
    for call in &calls {
        callers.entry(&call.target).or_default().push(call);
    }
    let mut again: Vec<(usize, String)> =
        known.iter().filter(|(_, flags)| flags.contains(&true)).map(|(key, _)| key.clone()).collect();
    while let Some(target) = again.pop() {
        let needed = known[&target].clone();
        for call in callers.get(&target).into_iter().flatten() {
            for (_, arg) in needed.iter().zip(&call.args).filter(|(needed, _)| **needed) {
                let Type::Param(p) = arg else { continue };
                let generics = &units[call.from.0].types.signatures[call.from.1.as_str()].generics;
                let Some(at) = generics.iter().position(|g| g == p) else { continue };
                let flag = &mut known.get_mut(&call.from).expect("a generic body")[at];
                if !*flag {
                    *flag = true;
                    again.push(call.from.clone());
                }
            }
        }
    }

    let mut found = Vec::new();
    for (index, unit) in units.iter().enumerate() {
        for (name, types) in &unit.checked.bodies {
            let Some(body) = khora_hir::body::emitted_body(db, unit.file, name) else { continue };
            let mut undecided: Vec<Undecided> = needs_known(body, types)
                .filter_map(|(site, ty)| match ty {
                    Type::Var(v) => Some(Undecided { var: *v, site, callee: None }),
                    _ => None,
                })
                .collect();
            for (site, (callee, args)) in types.instantiations() {
                if !args.iter().any(holds_a_variable) {
                    continue;
                }
                let home = types.static_home(*site);
                let Some((target, args)) = callee_of(&units, &whole, index, callee, args, home) else {
                    continue;
                };
                let Some(needed) = known.get(&target) else { continue };
                for (_, arg) in needed.iter().zip(&args).filter(|(needed, _)| **needed) {
                    if let Type::Var(var) = arg {
                        let callee = Some(crate::traits::readable_key(callee).to_string());
                        undecided.push(Undecided { var: *var, site: body.range(*site), callee });
                    }
                }
            }
            // One report per variable, by the first call that needs it.
            undecided.sort_by_key(|u| (u.callee.is_none(), u.site.start(), u.site.end()));
            let mut told: HashSet<TypeVar> = HashSet::new();
            for one in undecided {
                if told.insert(one.var) {
                    found.push((unit.file, one.report(unit.file.text(db), body, types)));
                }
            }
        }
    }
    found
}

/// A call a generic body makes with one of its own parameters as a type
/// argument.
struct Forwarded {
    from: (usize, String),
    target: (usize, String),
    args: Vec<Type>,
}

/// Every type in `body` that code generation has to have a machine type for,
/// and where it is: a binding's, a call's result and a closure's result.
///
/// **Not the result of a call that can fail.** A fallible function answers
/// with a tag and a word whatever it returns, so `fn fail<A>() -> A raises E`
/// compiles with `A` undecided, and `if bad { fail()!; }` is how a program
/// calls one. The result is needed only by what binds or returns it, and each
/// of those is asked for itself. A callee that raises `'e` is taken to be one
/// that can fail, which misses a call that drops the result and gives `'e`
/// nothing: the build still refuses that one.
///
/// **Only these, because a variable anywhere else compiles.** A list is a
/// pointer whatever it holds, and a field that is read and dropped is never
/// given a slot. What this has to agree with is `allocate_slots`,
/// `declare_closures` and the call lowering in `khora-codegen-llvm`: an entry
/// missing here is a program that passes `check` and fails `build`, and one
/// too many refuses a program that builds.
fn needs_known<'a>(
    body: &'a Body,
    types: &'a BodyTypes,
) -> impl Iterator<Item = (TextRange, &'a Type)> {
    let locals = body.locals().map(|(id, local)| (local.range, types.local(id)));
    let results = body.exprs().filter_map(|(id, expr)| match (expr, types.of(id)) {
        (Expr::Call { callee, .. }, ty) => {
            // A method's callee has no type of its own; what the call asked
            // for says it instead.
            let may_fail = match types.of(*callee) {
                made @ Type::Fn { .. } => fails(made),
                _ => types.call_rows(*callee).is_some_and(|rows| rows.raises.is_some()),
            };
            (!may_fail).then(|| (body.range(id), ty))
        }
        (Expr::Lambda { body: inner, .. }, made @ Type::Fn { ret, .. })
            if !fails(made) || !never_answers(Some(*inner), types) =>
        {
            Some((body.range(id), &**ret))
        }
        _ => None,
    });
    locals.chain(results)
}

/// Whether a function of type `ty` can fail: [`crate::can_raise`], asked of a
/// type rather than a signature.
fn fails(ty: &Type) -> bool {
    let Type::Fn { raises, .. } = ty else { return false };
    matches!(&**raises, Type::Row { fields, tail } if !fields.is_empty() || tail.is_some())
}

/// Whether a body ending in `root` never reaches its end, as one that always
/// raises does not. A fallible one has no answer to find a machine type for;
/// `finish` in `khora-codegen-llvm` asks the same question.
fn never_answers(root: Option<ExprId>, types: &BodyTypes) -> bool {
    root.is_some_and(|root| matches!(types.of(root), Type::Never))
}

/// A type variable a build needs solved and nothing solved.
struct Undecided {
    var: TypeVar,
    /// Where it is needed.
    site: TextRange,
    /// The function that needs it, when that is a call's callee.
    callee: Option<String>,
}

impl Undecided {
    /// The refusal, at the binding or the expression an annotation settles.
    ///
    /// **Not at the call that needs the type**, when something earlier made
    /// the value: `List::length(xs)` has nowhere to write the element type,
    /// and `let xs` does.
    fn report(&self, source: &str, body: &Body, types: &BodyTypes) -> HirError {
        let bound = written_lets(source, body)
            .into_iter()
            .filter(|id| mentions(types.local(*id), self.var))
            .min_by_key(|id| body.local(*id).range.start());
        if let Some(id) = bound {
            let (name, ty) = (&body.local(id).name, types.local(id));
            return HirError {
                message: format!(
                    "nothing decides the type of `{name}`{}. Annotate the binding: \
                     `let {name}: {} = ..`",
                    self.known(ty),
                    named(ty)
                ),
                range: body.local(id).range,
            };
        }
        // The narrowest expression that has the variable in its type is the
        // one that introduced it: `Option::None` in `Option::is_none(..)`. The
        // callee is passed over: its name is narrower than its argument and
        // is not what lacks a type.
        let made = body
            .exprs()
            .filter(|(id, expr)| {
                let ty = types.of(*id);
                let names_a_function = matches!(expr, Expr::Path(_) | Expr::Field { .. })
                    && matches!(ty, Type::Fn { .. });
                !names_a_function && mentions(ty, self.var)
            })
            .min_by_key(|(id, _)| (body.range(*id).len(), body.range(*id).start()));
        let Some((id, _)) = made else {
            return HirError {
                message: "nothing decides a type this uses. Annotate the value it is given, \
                          or what it returns"
                    .to_string(),
                range: self.site,
            };
        };
        let (ty, range) = (types.of(id), body.range(id));
        HirError {
            message: format!(
                "nothing decides the type of this expression{}. Give it a binding with a \
                 type: `let value: {} = ..`",
                self.known(ty),
                named(ty)
            ),
            range,
        }
    }

    /// What inference did work out about `ty`, and what needs the rest.
    fn known(&self, ty: &Type) -> String {
        let (known, missing) = match ty {
            Type::Var(_) => (String::new(), "it"),
            _ => (format!(": all that is known is `{ty}`"), "the rest"),
        };
        match &self.callee {
            Some(callee) => format!("{known}, and `{callee}` cannot be compiled without {missing}"),
            None => known,
        }
    }
}

/// `ty` as an annotation to fill in: `List<TheType>` for `List<_>`.
fn named(ty: &Type) -> String {
    fn filled(ty: &Type) -> Type {
        let all = |items: &[Type]| items.iter().map(filled).collect();
        match ty {
            Type::Var(_) => Type::Param("TheType".to_string()),
            Type::Adt { name, home, args } => {
                Type::Adt { name: name.clone(), home: home.clone(), args: all(args) }
            }
            Type::Tuple(items) => Type::Tuple(all(items)),
            Type::Applied { head, args } => {
                Type::Applied { head: Box::new(filled(head)), args: all(args) }
            }
            // The clauses are left as they are: a row nothing solved is empty,
            // and there is no type to write in it.
            Type::Fn { params, ret, .. } => Type::Fn {
                params: all(params),
                ret: Box::new(filled(ret)),
                requires: Box::new(Type::empty_row()),
                raises: Box::new(Type::empty_row()),
            },
            Type::Int
            | Type::Fixed(_)
            | Type::Float
            | Type::Bool
            | Type::Str
            | Type::Unit
            | Type::Ptr
            | Type::Char
            | Type::Param(_)
            | Type::Const(_)
            | Type::Row { .. }
            | Type::Assoc { .. }
            | Type::Never
            | Type::Unknown => ty.clone(),
        }
    }
    filled(ty).to_string()
}

fn mentions(ty: &Type, var: TypeVar) -> bool {
    any_variable(ty, &|v| v == var)
}

fn holds_a_variable(ty: &Type) -> bool {
    any_variable(ty, &|_| true)
}

/// Whether some variable in `ty` is one `wanted` says yes to.
fn any_variable(ty: &Type, wanted: &dyn Fn(TypeVar) -> bool) -> bool {
    let any = |items: &[Type]| items.iter().any(|t| any_variable(t, wanted));
    match ty {
        Type::Var(v) => wanted(*v),
        Type::Adt { args, .. } | Type::Tuple(args) => any(args),
        Type::Applied { head, args } => any_variable(head, wanted) || any(args),
        Type::Fn { params, ret, requires, raises } => {
            any(params)
                || any_variable(ret, wanted)
                || any_variable(requires, wanted)
                || any_variable(raises, wanted)
        }
        Type::Row { fields, tail } => {
            fields.iter().any(|(_, t)| any_variable(t, wanted))
                || tail.as_deref().is_some_and(|t| any_variable(t, wanted))
        }
        Type::Assoc { owner, .. } => any_variable(owner, wanted),
        Type::Int
        | Type::Fixed(_)
        | Type::Float
        | Type::Bool
        | Type::Str
        | Type::Unit
        | Type::Ptr
        | Type::Char
        | Type::Param(_)
        | Type::Const(_)
        | Type::Never
        | Type::Unknown => false,
    }
}

/// The bindings a `let name = ..` in the source makes, which are the ones an
/// annotation can be added to.
///
/// The `let`s that lowering writes for a `for`, a `with` or a list literal
/// are left out by comparing the binding's name with the text it points at:
/// telling somebody to annotate one of those names a binding they cannot see.
fn written_lets(source: &str, body: &Body) -> Vec<LocalId> {
    let mut out = Vec::new();
    for (_, expr) in body.exprs() {
        let Expr::Block { stmts, .. } = expr else { continue };
        for stmt in stmts {
            let Stmt::Let { pat, ty: None, .. } = stmt else { continue };
            let Pat::Bind(local) = body.pat(*pat) else { continue };
            let declared = body.local(*local);
            let written = source.get(std::ops::Range::<usize>::from(declared.range));
            if written.is_some_and(|text| text.trim() == declared.name) {
                out.push(*local);
            }
        }
    }
    out
}
