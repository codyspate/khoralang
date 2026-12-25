//! Monomorphization: turning generic functions into concrete ones.
//!
//! Code generation has no representation for a type variable — there is no
//! machine type that is "some `A`". Rather than box every generic value and pay
//! for it forever, Khora emits one copy of a generic function per set of type
//! arguments it is used at, so abstraction costs nothing at runtime.
//! `docs/vision.md`.
//!
//! # How the instances are found
//!
//! Reachability, not enumeration. Starting from the functions already
//! concrete, each body says which generic functions it mentions and at what
//! arguments — recorded by the checker, the only pass that knows, since it
//! created those variables and solved them.
//!
//! Walking a generic body substitutes the instance's own arguments first, so
//! `pair<A>` calling `id<A>` from inside `pair@Int` asks for `id@Int`.
//!
//! # What is deliberately not here
//!
//! Polymorphic recursion — an `f<A>` that calls `f<List<A>>` — generates
//! instances without end, so it is rejected with a diagnostic rather than
//! hanging the compiler. That is what the depth limit is for.

use std::collections::{HashMap, HashSet};

use khora_db::{Db, SourceFile, SourceRoot};
use khora_hir::{HirError, ModulePath};
use text_size::TextRange;

use crate::traits::{self, Traits};
use crate::{unify, BodyTypes, Type, TypeMap};

/// How deep a chain of generic calls may go before we call it non-terminating.
///
/// Generous: real code nests a handful deep. Anything past this is polymorphic
/// recursion, which has no finite set of instances.
const MAX_DEPTH: usize = 64;

/// One function, specialized at one set of type arguments.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Instance {
    /// The module whose source defines this function.
    ///
    /// Part of the identity, not decoration: two modules may each declare a
    /// `helper`, and a whole-program compilation emits both.
    pub module: ModulePath,
    pub function: String,
    pub args: Vec<Type>,
}

impl Instance {
    /// The symbol this instance is emitted under: `std$core$unwrap_or$Int`.
    ///
    /// Qualified by the *defining* module so that two importers of one
    /// instantiation agree on a name and it is emitted once, and so that two
    /// modules may each declare a `helper` without colliding.
    pub fn symbol(&self) -> String {
        let mut out = String::new();
        for segment in self.module.segments() {
            out.push_str(segment);
            out.push('$');
        }
        out.push_str(&self.function);
        if !self.args.is_empty() {
            let args: Vec<String> = self.args.iter().map(mangle).collect();
            out.push('$');
            out.push_str(&args.join("$"));
        }
        out
    }
}

/// A type as it appears in a symbol name.
fn mangle(ty: &Type) -> String {
    match ty {
        Type::Int => "Int".to_string(),
        Type::Fixed(kind) => kind.name(),
        Type::Ptr => "Ptr".to_string(),
        Type::Bool => "Bool".to_string(),
        Type::Char => "Char".to_string(),
        Type::Str => "String".to_string(),
        Type::Unit => "Unit".to_string(),
        // The module is part of the name here for the reason it is part of the
        // type: two modules may each declare a `Point`, and a symbol that only
        // carried the spelling gave both instantiations one name and emitted
        // one of them. Errata 46. Segments are joined with `$` like everything
        // else in a mangled name, since `:` is not a symbol character
        // everywhere Khora will eventually link.
        Type::Adt { name, home, args } => {
            let mut mangled = match home {
                Some(home) => format!("{}${name}", home.segments().join("$")),
                None => name.clone(),
            };
            if !args.is_empty() {
                let inner: Vec<String> = args.iter().map(mangle).collect();
                mangled = format!("{mangled}${}", inner.join("$"));
            }
            mangled
        }
        Type::Tuple(items) => {
            let inner: Vec<String> = items.iter().map(mangle).collect();
            format!("Tuple{}${}", items.len(), inner.join("$"))
        }
        Type::Const(n) if *n < 0 => format!("_neg{}", -n),
        Type::Const(n) => n.to_string(),
        // An unsolved argument still has to mangle to something unique, since
        // two different variables both print as `_`.
        Type::Assoc { owner, name } => format!("_proj{}${name}", mangle(owner)),
        Type::Var(v) => format!("_var{v}"),
        // An application that survived here means `Self` was never chosen,
        // which is a bug in instance selection rather than in the program.
        Type::Applied { head, args } => {
            let inner: Vec<String> = args.iter().map(mangle).collect();
            format!("_app{}${}", mangle(head), inner.join("$"))
        }
        // Reaching here means an argument was never solved. The instance is
        // still distinct from every other, so a stable placeholder is enough to
        // keep symbols unique; the diagnostic comes from elsewhere.
        other => format!("_{other}").replace(['<', '>', ',', ' ', '?'], "_"),
    }
}

/// Turns a call through a trait into a call to the impl that answers it.
///
/// A method mention records the trait's key — `Show::show` — with `Self` as its
/// first type argument, and that argument selects the impl. Nominal resolution
/// is a name and never a shape. `docs/design/typeclasses.md`.
///
/// `None` when the mention is not a trait method, or when `Self` is unsolved:
/// the caller has nothing to emit and the diagnostic was raised elsewhere.
pub fn select_impl(types: &TypeMap, instance: &Instance) -> Option<Instance> {
    select_impl_from(&types.traits, &types.traits, instance)
}

/// [`select_impl`] with the trait read from `scope`, the file the mention was
/// written in, and the impl searched for in `impls`. Both borrowed: see
/// [`select_impl_in`].
///
/// **Which trait a name means is the mention's file's answer.** Two modules
/// may each declare a `Describe`, and a program-wide table keyed by the name
/// holds one of them: asked from the other module, a search there found an
/// impl of the wrong trait for `Int` and the build called it.
fn select_impl_from(scope: &Traits, impls: &Traits, instance: &Instance) -> Option<Instance> {
    let (trait_name, method) = instance.function.split_once("::")?;
    // `#User::birthday` is already the thing to call: an inherent method has no
    // trait to resolve through and no impl to choose between.
    if trait_name.starts_with('#') {
        return None;
    }
    let def = scope.traits.get(trait_name).or_else(|| impls.traits.get(trait_name))?;
    def.method(method)?;

    let self_ty = instance.args.first()?;
    // `Self` first, then the trait's own arguments: the order the trait's
    // signature declares them in, which is the order they were instantiated.
    // These are what choose between `impl Convert<String> for Int` and
    // `impl Convert<Bool> for Int` -- a search by name alone finds both and
    // emits whichever was collected first, which is a call to the wrong body
    // with nothing anywhere reporting it.
    let trait_args: Vec<Type> =
        instance.args.iter().skip(1).take(def.type_params.len()).cloned().collect();
    let imp = impls.find_in(trait_name, def.home.as_ref(), &trait_args, self_ty)?;
    let head = imp.head()?;

    // An impl that leaves a function out is taking the trait's default, and the
    // default body is what runs. Keeping the trait's own key here is what makes
    // that work with no further machinery: the body and the signature are both
    // already recorded under it.
    //
    // **With the trait's module as the hint.** The key is `Describe::twice`
    // and names no module, so two modules that each declare a `Describe` with
    // a default `twice` record two bodies under it: asked from a module that
    // declares neither, the search took the first it found, and `b`'s
    // `Entry` ran `a`'s default with nothing reported.
    if !imp.methods.iter().any(|m| m == method) {
        let module = def.home.clone()?;
        let (function, args) = (instance.function.clone(), instance.args.clone());
        return Some(Instance { module, function, args });
    }

    // The impl's own parameters are solved from the receiver: matching
    // `Option<A>` against `Option<Int>` is what tells this instance that
    // `A = Int`.
    let mut solved = std::collections::HashMap::new();
    if !unify::match_params(&imp.self_type, self_ty, &imp.generics, &mut solved) {
        return None;
    }
    // And from the trait's arguments: in `impl<A: Show> Convert<A> for Int`
    // the receiver says nothing of `A`. Left unsolved, the impl was compiled at
    // no type at all, and the build stopped on every call to it.
    solved.extend(imp.solve(&trait_args, self_ty)?);
    let mut args: Vec<Type> = imp
        .generics
        .iter()
        .map(|g| solved.get(g).cloned().unwrap_or(Type::Unknown))
        .collect();
    // The method's own type arguments, past `Self` and the trait's. The impl
    // has already answered the trait's, so carrying them on would instantiate
    // the impl's method at arguments it does not take.
    args.extend(instance.args.iter().skip(1 + def.type_params.len()).cloned());

    // **The module is the one that wrote the impl.** A method key is
    // `Trait#Head::method` and the head is a bare name, so two modules that
    // each declare an `Entry` record two bodies under `Show#Entry::show` --
    // and the search for one of them took whichever unit came first. The
    // program then ran `demo::store`'s `show` on a `demo::main::Entry`. Errata
    // 62. The type's module stood in for it, which is wrong for an impl on a
    // builtin -- `a`'s and `b`'s `impl Describe for Int` -- and stays the
    // guess for an impl that recorded none.
    //
    // It is still a *hint*: `defining` falls back to its old search when no
    // unit there has the body.
    let module = imp
        .written_in
        .clone()
        .or_else(|| traits::home_of(&imp.self_type))
        .unwrap_or_else(|| instance.module.clone());
    Some(Instance {
        module,
        function: traits::method_key(&imp.trait_key, &head, method),
        args,
    })
}

/// [`select_impl`] against the whole program's traits, then the file's own.
///
/// The file first, so that a type with a local impl resolves to it without a
/// search; the program second, because an impl for a type this file never saw
/// is the ordinary case for anything generic in a library. The trait is the
/// file's either way.
///
/// **Borrowed, never assembled.** This ran once per trait-method mention in
/// every emitted body, and it built a `TypeMap` from a clone of the whole
/// program's impls and the file's own map to ask a question that reads only
/// the impls. The clone and its drop were over 90% of monomorphizing a
/// 3,700-line program, most of a one-line edit's rebuild.
fn select_impl_in(whole: &Traits, local: &TypeMap, mention: &Instance) -> Option<Instance> {
    select_impl_from(&local.traits, &local.traits, mention)
        .or_else(|| select_impl_from(&local.traits, whole, mention))
}

/// Whether a name refers to a trait's own function rather than to an impl's.
fn is_trait_method(traits: &Traits, name: &str) -> bool {
    match name.split_once("::") {
        Some((t, m)) => traits.traits.get(t).is_some_and(|d| d.method(m).is_some()),
        None => false,
    }
}

/// Every specialization a file needs, with the types each one is compiled at.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Instances {
    pub instances: Vec<(Instance, BodyTypes)>,
    pub errors: Vec<HirError>,
    /// The symbol each trait-method mention was resolved to.
    ///
    /// Recorded during the walk rather than recomputed at each use, so that
    /// what code generation emits and what monomorphization decided cannot
    /// drift apart.
    pub resolved: HashMap<Instance, String>,
    /// The file each emitted symbol's body lives in.
    ///
    /// Code generation cannot find it otherwise: an instance reached through
    /// an import is defined in a module the emitting file never parsed.
    pub home: HashMap<String, SourceFile>,
    /// What each call site resolves to, by `(emitting symbol, call site)`.
    ///
    /// Resolving a mention needs the *scope it was written in* to say which
    /// module defines it, which only this walk knows. Recording the answer
    /// keeps code generation from having to reconstruct it.
    pub calls: HashMap<(String, khora_hir::body::ExprId), String>,
}

impl Instances {
    pub fn get(&self, instance: &Instance) -> Option<&BodyTypes> {
        self.instances.iter().find(|(i, _)| i == instance).map(|(_, t)| t)
    }

    /// The symbol the call at `site` inside `owner` should target.
    ///
    /// `None` when the site is not a call through a signature at all.
    pub fn callee(&self, owner: &str, site: khora_hir::body::ExprId) -> Option<String> {
        self.calls.get(&(owner.to_string(), site)).cloned()
    }

    /// The file defining the body emitted under `symbol`.
    pub fn home(&self, symbol: &str) -> Option<SourceFile> {
        self.home.get(symbol).copied()
    }
}

/// Everything one compilation needs to know about a file while walking it.
pub(crate) struct Unit<'a> {
    module: ModulePath,
    pub(crate) file: SourceFile,
    pub(crate) types: &'a TypeMap,
    pub(crate) checked: &'a crate::Checked,
    scope: &'a khora_hir::FileScope,
}

/// One [`Unit`] per file, in the order given.
pub(crate) fn units<'a>(db: &'a dyn Db, files: &[SourceFile]) -> Vec<Unit<'a>> {
    files
        .iter()
        .map(|f| Unit {
            module: khora_hir::item_map(db, *f)
                .module
                .clone()
                .unwrap_or_else(|| ModulePath::new(Vec::new())),
            file: *f,
            types: crate::type_map(db, *f),
            checked: crate::checked(db, *f),
            scope: khora_hir::file_scope(db, *f),
        })
        .collect()
}

/// Every trait and impl in the program, for choosing the impl a call runs.
pub(crate) fn whole_traits(units: &[Unit<'_>]) -> Traits {
    let mut whole = Traits::default();
    for unit in units {
        for (name, def) in &unit.types.traits.traits {
            whole.traits.entry(name.clone()).or_insert_with(|| def.clone());
        }
        whole.impls.extend(unit.types.traits.impls.iter().cloned());
        whole.inherent.extend(unit.types.traits.inherent.iter().cloned());
    }
    whole
}

/// The body a mention of `callee` in the unit at `from` runs, by unit and
/// name, with the type arguments it gets; `None` when nothing in Khora
/// defines it.
///
/// The choice [`walk`] makes, asked of a body before it is specialized: an
/// argument may still be one of that body's own parameters. A trait method on
/// such a parameter has no impl to choose yet, and is answered with the
/// trait's default body or not at all.
pub(crate) fn callee_of(
    units: &[Unit<'_>],
    whole: &Traits,
    from: usize,
    callee: &str,
    args: &[Type],
    home: Option<&ModulePath>,
) -> Option<((usize, String), Vec<Type>)> {
    let mention = Instance {
        module: units[from].module.clone(),
        function: callee.to_string(),
        args: args.to_vec(),
    };
    let (name, args, wrote_it) = match select_impl_in(whole, units[from].types, &mention) {
        Some(chosen) => (chosen.function, chosen.args, Some(chosen.module)),
        None => (mention.function, mention.args, home.cloned()),
    };
    Some((defining_in(units, from, &name, wrote_it.as_ref())?, args))
}

impl Unit<'_> {
    fn body(&self, name: &str) -> Option<&BodyTypes> {
        self.checked.bodies.iter().find(|(n, _)| n == name).map(|(_, t)| t)
    }
}

/// Computes the specializations a single file needs.
///
/// Kept for callers that check one file in isolation. A whole compilation goes
/// through [`program_instances`], which is the same walk over every module.
#[salsa::tracked(returns(ref))]
pub fn instances(db: &dyn Db, file: SourceFile) -> Instances {
    walk(db, &[file], Roots::Every, None)
}

/// Computes the specializations a whole program needs.
///
/// **Whole-program, not per-file.** A generic function is compiled by
/// substituting its type arguments into its body, so the body has to be
/// available wherever it is instantiated — a module importing `Option` gets
/// `unwrap_or` specialized from `std::core`'s source, not from an object file.
/// That is the constraint C++ templates and Rust generics have too, and it is
/// why a symbol carries the module that *defines* it: two importers of one
/// instantiation must agree on a symbol so it is emitted once.
///
/// Seeded from [`Roots::Every`]: every concrete function in every module,
/// which is what checking that code generation works for all of `std` needs.
/// A build that produces a program asks [`reached_instances`] instead.
#[salsa::tracked(returns(ref))]
pub fn program_instances(db: &dyn Db, root: SourceRoot) -> Instances {
    walk(db, root.files(db), Roots::Every, None)
}

/// The functions a walk starts from, and so the only ones emitted along with
/// everything they reach.
///
/// **What this prevents: every build compiling all of `std`.** Seeding from
/// every concrete function made a three-line hello world emit 1178 functions,
/// 1029 of them `std`'s, and call two; monomorphizing and encoding the rest was
/// over 80% of its build time. A root here is a function something outside the
/// program's own call graph enters by name:
///
/// - the entry point a build was asked for (`main`, the `test` or `bench`
///   blocks), which the generated C `main` calls;
/// - every `pub extern fn` with a body, in every build, because its address is
///   published and a C caller -- a linked library, a host loading the shared
///   object -- reaches it with no Khora call in between;
/// - in a program that has a `Raised` anywhere, the `Show` of each
///   non-generic error type it can raise, which code generation's describer
///   calls by symbol and otherwise silently replaces with the type's name.
///   `walk` adds these in rounds after the others, since which errors can be
///   raised is known only from what was reached.
///
/// Nothing else is. The runtime archive calls no Khora symbol by name: the
/// archive's undefined symbols are all libc's, and every Khora function the
/// runtime does call (a test body, a fiber's body, a finalizer, drop glue) is
/// handed to it as a pointer from generated code, which is a reference the walk
/// follows.
///
/// **What it costs: code generation never sees unreachable code, so it cannot
/// refuse it.** A concrete function nothing reaches, written with something the
/// backend cannot lower, builds clean. The checker's refusals run over every
/// body whatever the roots, so this narrows only what the backend alone
/// refuses, and `khora check` already does not run the backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Roots {
    /// Every concrete function in every module.
    Every,
    /// `main`, and the published symbols.
    Main,
    /// The `test` blocks, and the published symbols.
    Tests,
    /// The `bench` blocks, and the published symbols.
    Benches,
    /// The published symbols alone.
    Library,
}

/// Computes the specializations a build reachable from `roots` needs.
///
/// Not a salsa query: each command builds once per database, so a memo would
/// never be read, and an enum argument would have to be interned for nothing.
pub fn reached_instances(db: &dyn Db, root: SourceRoot, roots: Roots) -> Instances {
    walk(db, root.files(db), roots, None)
}

/// [`reached_instances`], with the `test` and `bench` roots taken only from
/// the files in `own`, when it is given.
///
/// **What this prevents: a dependency's tests running in its dependent's
/// suite**, under the dependent's manifest. Every file is still walked, so a
/// dependency's code is compiled wherever the package's own tests reach it;
/// only where the walk *starts* is narrowed. `main` and the published symbols
/// are roots wherever they are written, because a build needs them from
/// every module.
pub fn reached_instances_from(
    db: &dyn Db,
    root: SourceRoot,
    roots: Roots,
    own: Option<&[SourceFile]>,
) -> Instances {
    walk(db, root.files(db), roots, own)
}

/// Whether the body `name` in `file` is a `main` a program can start at.
///
/// **Not by name alone, because a constant has a body too**: `pub const main:
/// Int = 3;` compiled into a program that exits with 3.
pub fn is_main(db: &dyn Db, file: SourceFile, name: &str) -> bool {
    name == "main"
        && khora_hir::item_map(db, file)
            .item(name)
            .is_some_and(|item| item.kind == khora_hir::ItemKind::Function)
}

/// Whether the concrete function `name`, a body in `unit`, starts a walk.
fn is_root(db: &dyn Db, unit: &Unit<'_>, name: &str, roots: Roots, own: Option<&[SourceFile]>) -> bool {
    // Published, in every build: see `Roots`. An `extern fn` without a body is
    // an import and has nothing to emit.
    let published = unit.types.signatures.get(name).is_some_and(|s| s.is_extern)
        && khora_hir::body::bodies(db, unit.file)
            .iter()
            .any(|(n, body)| n == name && body.root.is_some());
    if published {
        return true;
    }
    let block = |kind: khora_hir::TestKind| {
        own.is_none_or(|own| own.contains(&unit.file))
            && khora_hir::item_map(db, unit.file).tests.iter().any(|t| t.kind == kind && t.key == name)
    };
    match roots {
        Roots::Every => true,
        // Every `main`, not the first: two of them is an error the backend
        // reports, and it can only see the second if it was emitted.
        Roots::Main => is_main(db, unit.file, name),
        Roots::Tests => block(khora_hir::TestKind::Test),
        Roots::Benches => block(khora_hir::TestKind::Bench),
        Roots::Library => false,
    }
}

fn walk(db: &dyn Db, files: &[SourceFile], roots: Roots, own: Option<&[SourceFile]>) -> Instances {
    let units = units(db, files);

    // **Which impl a call resolves to is a whole-program question.** A generic
    // is compiled once per type it is used at, and that type's impls are often
    // in a module the generic has never heard of: `std::ai`'s
    // `extract<A: Extract>` is specialized at an `AnalysisReport` the
    // application declared, which `std::ai` cannot see.
    //
    // Merged rather than searched unit by unit, because a trait's declaration
    // and its impls are routinely in different files and `select_impl` needs
    // both at once.
    let whole = whole_traits(&units);
    // **Once per walk, not once per instance.** `whole` does not change while
    // the walk runs, and rebuilding the bindings for each of a program's
    // seven hundred instances cloned every impl's associated types seven
    // hundred times.
    let assoc = whole.assoc_bindings();

    let mut out = Instances::default();
    let mut seen: HashSet<Instance> = HashSet::new();

    // Roots: the concrete functions `roots` names, in every module. A function
    // nothing reaches from one has no instance, generic or not -- there is
    // nothing to emit for a function nobody calls.
    let mut queue: Vec<(Instance, usize, usize)> = Vec::new();
    for (index, unit) in units.iter().enumerate() {
        for (name, _) in &unit.checked.bodies {
            if is_trait_method(&unit.types.traits, name) {
                continue;
            }
            if unit.types.signatures.get(name.as_str()).is_some_and(|s| !s.generics.is_empty()) {
                continue;
            }
            if !is_root(db, unit, name, roots, own) {
                continue;
            }
            queue.push((
                Instance {
                    module: unit.module.clone(),
                    function: name.clone(),
                    args: Vec::new(),
                },
                index,
                0,
            ));
        }
    }

    let mut raised = RaisedErrors::default();
    // **The `Show` of each error `main` says it raises is a root**, in a
    // build whose entry is `main`. The entry point prints an error that
    // reaches it through that `Show` (`Backend::say_what_escaped`), by
    // symbol and only if the walk emitted it, and a program that never
    // shows its own error never calls it. Missed, the line names the type
    // and not the value: `SocketError` for a refused port, a host that did
    // not resolve and a denied grant alike. Costs one `show` per error type
    // in `main`'s `raises` row; a `main` that raises nothing costs nothing.
    if roots == Roots::Main {
        for unit in &units {
            if !is_root(db, unit, "main", roots, own) {
                continue;
            }
            if let Some(Type::Row { fields, .. }) =
                unit.types.signatures.get("main").map(|s| &s.raises)
            {
                for (_, ty) in fields {
                    raised.note_entry(ty);
                }
            }
        }
    }
    loop {
    while let Some((instance, index, depth)) = queue.pop() {
        if !seen.insert(instance.clone()) {
            continue;
        }
        let unit = &units[index];
        if depth > MAX_DEPTH {
            out.errors.push(HirError {
                message: format!(
                    "`{}` needs endlessly many specializations; a generic function \
                     that calls itself at a larger type cannot be compiled",
                    instance.function
                ),
                range: TextRange::empty(0.into()),
            });
            continue;
        }

        let Some(generic) = unit.body(&instance.function) else { continue };
        let generics = unit
            .types
            .signatures
            .get(instance.function.as_str())
            .map(|s| s.generics.clone())
            .unwrap_or_default();

        // The body's own parameters, bound to what this instance was asked for.
        let mapping: HashMap<&str, Type> = generics
            .iter()
            .zip(&instance.args)
            .map(|(g, a)| (g.as_str(), a.clone()))
            .collect();
        // **Whole-program, for the reason `select_impl_in` is.** A generic is
        // compiled once per type it is used at, and that type's impl is often
        // in a module the generic has never heard of: `Mapped<I, B>`'s `next`
        // lives in `std::core` and is specialized at an iterator the
        // application declared, whose `type Item` `std::core` cannot see. The
        // unit's own bindings resolve `Range::Item` and leave `Ticks::Item`
        // for the backend to trip over.
        let specialized = generic.specialized(&mapping, &assoc);
        let owner = instance.symbol();

        for (site, (callee, args)) in specialized.instantiations() {
            let resolved: Vec<Type> = args
                .iter()
                .map(|a| unify::normalize_projections(&unify::substitute(a, &mapping), &assoc))
                .collect();

            // A call written against a trait is emitted as a call to the impl.
            let mention = Instance {
                module: unit.module.clone(),
                function: callee.clone(),
                args: resolved.clone(),
            };
            let (name, args, wrote_it) = match select_impl_in(&whole, unit.types, &mention) {
                Some(chosen) => (chosen.function, chosen.args, Some(chosen.module)),
                // A static `Type::method` call names the impl's key already;
                // the type's module says which impl, as the receiver's does
                // for a trait call. See `BodyTypes::static_home`.
                None => (callee.clone(), resolved, specialized.static_home(*site).cloned()),
            };

            // Which module defines it decides the symbol, and a name reached
            // through an import is defined somewhere this file never parsed.
            match defining_in(&units, index, &name, wrote_it.as_ref()) {
                Some((home, original)) => {
                    let target =
                        Instance { module: units[home].module.clone(), function: original, args };
                    out.calls.insert((owner.clone(), *site), target.symbol());
                    out.resolved.insert(mention, target.symbol());
                    queue.push((target, home, depth + 1));
                }
                // Nothing defines it in Khora, so it is a C symbol the file
                // declared — the runtime's `print`, say — called by its own
                // name.
                None => {
                    out.calls.insert((owner.clone(), *site), name);
                }
            }
        }

        out.home.insert(owner, unit.file);
        if let Some(hir) = khora_hir::body::emitted_body(db, unit.file, &instance.function) {
            errors_of(hir, &specialized, &mut raised);
        }
        out.instances.push((instance, specialized));
        }

        // **The `Show` of every error a `Raised` can carry is a root**, once
        // something in the program is a `Raised`. Code generation's describer
        // (`describe_error`, which prints a failure's context and answers
        // `Raised::describe`) calls each error type's `Show::show` by symbol,
        // after this walk, and only if the walk emitted it: nothing else in
        // the program calls it. Missed, the describer falls back to the
        // type's name, and `syncing 0: Inv::Out(sku-0)` prints as
        // `syncing 0: Inv` with no error anywhere. The set is a superset of
        // the describer's -- every raised operand, every `Raised` row field
        // and every `catch` arm's type -- and costs one `show` per error type
        // a program that uses `Raised` raises. Looped, because a `show` can
        // itself raise a type not yet seen. The error types `main` raises
        // are seeded once whether or not anything is a `Raised`; see above.
        let wanted: Vec<Type> = if raised.uses_raised {
            let mut all = std::mem::take(&mut raised.pending);
            all.append(&mut raised.entry);
            all
        } else {
            std::mem::take(&mut raised.entry)
        };
        let before = queue.len();
        for ty in wanted {
            if !raised.seeded.insert(ty.clone()) {
                continue;
            }
            if let Some(target) = show_of(&units, &ty) {
                queue.push(target);
            }
        }
        if queue.len() == before {
            break;
        }
    }

    // Deterministic order: the same source must produce the same object file.
    out.instances.sort_by_key(|(i, _)| i.symbol());
    out
}

/// The error types the emitted bodies can hand a `Raised`, gathered for
/// `walk`'s second round. See the comment there.
#[derive(Default)]
struct RaisedErrors {
    /// Whether any emitted body has a `Raised` in a type at all. A program
    /// without one has no describer, and pays nothing.
    uses_raised: bool,
    /// Seen, and not yet seeded.
    pending: Vec<Type>,
    /// The error types `main` raises, not yet seeded. Apart from `pending`
    /// because these are seeded in a program with no `Raised` as well.
    entry: Vec<Type>,
    /// Already seeded, or already pending.
    seeded: HashSet<Type>,
}

impl RaisedErrors {
    /// Notes an error type `main` raises, for the entry point's report.
    ///
    /// A generic one is described by name, as in [`RaisedErrors::note`].
    fn note_entry(&mut self, ty: &Type) {
        if let Type::Adt { args, .. } = ty {
            if args.is_empty() && !self.entry.contains(ty) {
                self.entry.push(ty.clone());
            }
        }
    }
    fn note(&mut self, ty: &Type) {
        if let Type::Adt { args, .. } = ty {
            // The describer shows a non-generic type through its own `Show`,
            // and a generic one by name; see `emit_describe_error`.
            if args.is_empty() && !self.seeded.contains(ty) && !self.pending.contains(ty) {
                self.pending.push(ty.clone());
            }
        }
    }
}

/// Every error type in one emitted body that code generation can give an
/// id: a `raise`'s operand, a `catch` arm's type, and each field of a
/// `Raised` row anywhere in the body's types.
fn errors_of(hir: &khora_hir::body::Body, types: &BodyTypes, into: &mut RaisedErrors) {
    for (_, expr) in hir.exprs() {
        if let khora_hir::body::Expr::Raise(operand) = expr {
            into.note(types.of(*operand));
        }
    }
    for ty in types.caught_types() {
        into.note(ty);
    }
    for ty in types.all_types() {
        raised_rows_in(ty, into);
    }
}

/// Notes the fields of every `Raised` row inside `ty`, at any depth: a
/// `Result<Int, Raised<'er>>` carries one as surely as a `Raised` does.
///
/// Exhaustive, so a new type form has to say whether it can hold one.
fn raised_rows_in(ty: &Type, into: &mut RaisedErrors) {
    if let Some(row) = crate::raised_row(ty) {
        into.uses_raised = true;
        if let Type::Row { fields, .. } = row {
            for (_, field) in fields {
                into.note(field);
            }
        }
    }
    match ty {
        Type::Adt { args, .. } => args.iter().for_each(|a| raised_rows_in(a, into)),
        Type::Tuple(items) => items.iter().for_each(|a| raised_rows_in(a, into)),
        Type::Fn { params, ret, requires, raises } => {
            params.iter().for_each(|a| raised_rows_in(a, into));
            raised_rows_in(ret, into);
            raised_rows_in(requires, into);
            raised_rows_in(raises, into);
        }
        Type::Applied { head, args } => {
            raised_rows_in(head, into);
            args.iter().for_each(|a| raised_rows_in(a, into));
        }
        Type::Row { fields, tail } => {
            fields.iter().for_each(|(_, a)| raised_rows_in(a, into));
            if let Some(tail) = tail {
                raised_rows_in(tail, into);
            }
        }
        Type::Assoc { owner, .. } => raised_rows_in(owner, into),
        Type::Int
        | Type::Fixed(_)
        | Type::Float
        | Type::Bool
        | Type::Str
        | Type::Unit
        | Type::Ptr
        | Type::Char
        | Type::Var(_)
        | Type::Param(_)
        | Type::Const(_)
        | Type::Never
        | Type::Unknown => {}
    }
}

/// The instance `emit_describe_error` calls for a non-generic error type:
/// `Show#Name::show` in the type's own module, with its unit, as a root.
///
/// The type's home first, because that is the symbol the describer forms;
/// any unit with the body when the home is unknown, which emits at worst a
/// `show` nothing calls.
fn show_of(units: &[Unit<'_>], ty: &Type) -> Option<(Instance, usize, usize)> {
    let Type::Adt { name, home, .. } = ty else { return None };
    let function = crate::traits::method_key("Show", name, "show");
    let index = units.iter().position(|u| {
        home.as_ref().is_none_or(|h| &u.module == h) && u.body(&function).is_some()
    })?;
    Some((Instance { module: units[index].module.clone(), function, args: Vec::new() }, index, 0))
}

/// The calls in `file` that hand a `Region`, a `Scope` or a `Db` to a generic
/// function which gives it to `Handoff::send`.
///
/// **What this prevents: `send_generic<A>(pipe: Handoff<A>, value: A)` called
/// with a record holding a region**, which compiled and then stopped the
/// receiving fiber at status 134. The checker refuses a send whose value's
/// type it can see; inside `send_generic` that type is `A`, which says
/// nothing. The call that chooses `A` is where the region is visible, so that
/// call is what is refused.
///
/// Per file, so the error renders against the module the call is in and
/// `khora check` reports it -- which never monomorphizes. Each call, in any
/// body, generic or not, is asked against [`handoff_reach`]'s summary of its
/// callee: a type argument that holds something fiber-bound, in a position
/// the summary says reaches a send, is refused. A call through a trait method
/// is not followed (the runtime's walk refuses a region this misses, with a
/// `false` answer from the send).
pub fn handoff_errors(db: &dyn Db, file: SourceFile) -> Vec<HirError> {
    let reach = match khora_db::source_root(db) {
        Some(root) => handoff_reach(db, root),
        None => return Vec::new(),
    };
    let module =
        khora_hir::item_map(db, file).module.clone().unwrap_or_else(|| ModulePath::new(Vec::new()));
    let types = crate::type_map(db, file);
    let checked = crate::checked(db, file);
    let hir_bodies = khora_hir::body::bodies(db, file);
    let mut errors = Vec::new();
    for (name, body_types) in &checked.bodies {
        let Some((_, hir)) = hir_bodies.iter().find(|(n, _)| n == name) else { continue };
        for (site, (callee, args)) in body_types.instantiations() {
            // The send itself is the checker's; this is for what reaches one.
            if callee == HANDOFF_SEND {
                continue;
            }
            let Some(reaching) = reach.callees.get(&(module.clone(), callee.clone())) else {
                continue;
            };
            let found = reaching
                .iter()
                .zip(args)
                .filter(|(reaches, _)| **reaches)
                .find_map(|(_, a)| types.fiber_bound_inside(a).map(|b| (a.clone(), b)));
            let Some((sent, (bound, subject))) = found else { continue };
            let why = crate::map::stays_on_its_fiber_because(bound, &subject);
            errors.push(HirError {
                message: format!(
                    "`{callee}` gives its argument to `Handoff::send`, and `{sent}` cannot be \
                     handed to another fiber: {why}"
                ),
                range: hir.range(*site),
            });
        }
    }
    errors
}

/// The key an inherent `Handoff::send` call is recorded under.
const HANDOFF_SEND: &str = "#Handoff::send";

/// Which type parameters of each generic function reach `Handoff::send`,
/// keyed the way a call names its callee from the calling module.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HandoffReach {
    /// `(calling module, callee as written there)` -> one flag per type
    /// parameter of the callee, in its signature's order: whether a value of
    /// that type can reach a `Handoff::send`. Only callees with a flag set.
    pub callees: HashMap<(ModulePath, String), Vec<bool>>,
}

/// Which type parameters of each generic function reach `Handoff::send`.
///
/// **What this prevents: a check that grows with the type space rather than
/// the program.** The first version followed each call into the generic body
/// at its concrete type arguments. Polymorphic recursion that branches --
/// `grow<A>` calling `grow<Option<A>>` and `grow<(A, Int)>` -- makes 2^depth
/// distinct instantiations, and `khora check` on a ten-line program ran out
/// of memory. Whether `grow`'s `A` reaches a send is a property of `grow`,
/// not of any one `A`, so it is computed once per function:
///
/// - `A` reaches a send if the body sends a type that holds `A` where
///   [`TypeMap::fiber_bound_inside`] looks (a tuple, an applied type, an
///   ADT's arguments), or
/// - passes such a type, in a parameter position that reaches a send, to
///   another generic function.
///
/// A least fixed point over the whole program's call graph: every flag starts
/// false and only ever turns true, so it ends after at most one round per
/// type parameter in the program, each round linear in the program's size.
/// Recursion, polymorphic or mutual, is a cycle in that graph and needs
/// nothing special.
///
/// The answer is about positions, not types, so it is exact for what the
/// first version found: a fiber-bound type argument at a reaching position
/// is fiber-bound at the send, because every step from the call to the send
/// only wraps it in more type structure.
#[salsa::tracked(returns(ref))]
pub fn handoff_reach(db: &dyn Db, root: SourceRoot) -> HandoffReach {
    let units = units(db, root.files(db));

    // Every generic body, by (unit, name), with its parameters and flags.
    let mut flags: HashMap<(usize, String), Vec<bool>> = HashMap::new();
    let mut generics_of: HashMap<(usize, String), Vec<String>> = HashMap::new();
    for (index, unit) in units.iter().enumerate() {
        for (name, _) in &unit.checked.bodies {
            let generics =
                unit.types.signatures.get(name.as_str()).map(|s| s.generics.clone()).unwrap_or_default();
            if generics.is_empty() {
                continue;
            }
            flags.insert((index, name.clone()), vec![false; generics.len()]);
            generics_of.insert((index, name.clone()), generics);
        }
    }

    // Each generic body's calls, resolved once: (callee's key, or None for a
    // send) and the type arguments as written in the caller.
    type Call<'a> = (Option<(usize, String)>, &'a [Type]);
    let mut calls: HashMap<(usize, String), Vec<Call<'_>>> = HashMap::new();
    for key in generics_of.keys() {
        let (index, name) = key;
        let Some(body) = units[*index].body(name) else { continue };
        let mut out = Vec::new();
        for (_, (callee, args)) in body.instantiations() {
            if callee == HANDOFF_SEND {
                out.push((None, args.as_slice()));
            } else if let Some(target) = defining(&units, *index, callee) {
                if flags.contains_key(&target) {
                    out.push((Some(target), args.as_slice()));
                }
            }
        }
        calls.insert(key.clone(), out);
    }

    let mut changed = true;
    while changed {
        changed = false;
        for (key, generics) in &generics_of {
            for (position, param) in generics.iter().enumerate() {
                if flags[key][position] {
                    continue;
                }
                let reaches = calls[key].iter().any(|(target, args)| match target {
                    None => args.iter().any(|a| holds_param_visibly(a, param)),
                    Some(target) => flags[target]
                        .iter()
                        .zip(args.iter())
                        .any(|(r, a)| *r && holds_param_visibly(a, param)),
                });
                if reaches {
                    flags.get_mut(key).expect("a generic body")[position] = true;
                    changed = true;
                }
            }
        }
    }

    // Keyed as callers name their callees: each unit's own generics, and
    // every name a call in it resolves to.
    let mut out = HandoffReach::default();
    for (index, unit) in units.iter().enumerate() {
        for (_, body) in &unit.checked.bodies {
            for (_, (callee, _)) in body.instantiations() {
                let key = (unit.module.clone(), callee.clone());
                if callee == HANDOFF_SEND || out.callees.contains_key(&key) {
                    continue;
                }
                let Some(target) = defining(&units, index, callee) else { continue };
                if let Some(reaching) = flags.get(&target).filter(|f| f.iter().any(|r| *r)) {
                    out.callees.insert(key, reaching.clone());
                }
            }
        }
    }
    out
}

/// Whether `param` appears in `ty` where [`TypeMap::fiber_bound_inside`]
/// looks: so that a fiber-bound type put there makes `ty` fiber-bound too.
/// Not inside a function type, which that answers no for whatever it holds.
fn holds_param_visibly(ty: &Type, param: &str) -> bool {
    match ty {
        Type::Param(p) => p == param,
        Type::Adt { args, .. } | Type::Tuple(args) => {
            args.iter().any(|a| holds_param_visibly(a, param))
        }
        Type::Applied { head, args } => {
            holds_param_visibly(head, param) || args.iter().any(|a| holds_param_visibly(a, param))
        }
        _ => false,
    }
}

/// [`defining`], with the module that wrote the impl as a first guess.
///
/// **A method key does not name a module, and two modules may answer to it.**
/// `Show#Entry::show` is the key for `impl Show for Entry` wherever `Entry` was
/// declared, so a program with two `Entry`s has two bodies under one name and
/// the search below returns whichever unit is earlier in the list. Selection
/// had already worked out *which* impl this call wants; this is how that
/// answer survives the lookup. Errata 62.
fn defining_in(
    units: &[Unit<'_>],
    from: usize,
    name: &str,
    wrote_it: Option<&ModulePath>,
) -> Option<(usize, String)> {
    if let Some(home) = wrote_it {
        if let Some(index) = units.iter().position(|u| &u.module == home) {
            if units[index].body(name).is_some() {
                return Some((index, name.to_string()));
            }
        }
    }
    defining(units, from, name)
}

/// Which unit defines `name`, as seen from the unit at `from`, and what that
/// module calls it.
///
/// The second half matters because of aliases: `import lib::{double as twice}`
/// records mentions under `twice`, and the body is `double`.
fn defining(units: &[Unit<'_>], from: usize, name: &str) -> Option<(usize, String)> {
    if units[from].body(name).is_some() {
        return Some((from, name.to_string()));
    }

    // A name the file imported, under whatever it calls it. The body lives
    // under the *defining* module's spelling, which an alias changes.
    if let Some(origin) = units[from].scope.origin(name) {
        if let Some(home) = units.iter().position(|u| u.module == origin.module) {
            if units[home].body(&origin.name).is_some() {
                return Some((home, origin.name.clone()));
            }
        }
    }

    // A trait or impl method carries a compound key — `Show#Int::show`, or
    // `#Int::show` for an inherent one — which no import names. It traveled in
    // with its trait, so look for the key itself in the other modules.
    //
    // **Only for compound keys.** Searching every unit for any name binds a
    // name the calling file neither defines nor imported to whatever module
    // declares one first, and an `extern fn` is exactly that: a declaration
    // with no body. `extern fn close(handle: I32) -> I32` in `socket_linux.kh`
    // bound to the private `close(file: Ptr)` in `std::fs`, and every POSIX
    // build emitted `call void @kh$std$fs$close(i32 %handle)` for LLVM to
    // reject. Windows hid it, spelling the same call `closesocket`;
    // `tests/portability.rs` is what makes that class of bug visible from any
    // host.
    //
    // A bare name this file neither defines nor imports is a C symbol it
    // declared, and the caller's `None` branch handles it.
    // **A trait's *default* method is `Iterator::count`: `::` but no `#`.**
    // `select_impl` returns `None` for a method an impl leaves to the trait and
    // keeps the trait's own key, so no impl head is in the name. It traveled
    // in with its trait exactly as a compound key does, and searching for it is
    // safe for the same reason the `#` case is: the name resolves to a trait
    // this file can see, which an `extern fn` somebody declared never does.
    //
    // Without this a default body worked in the module that declared the trait
    // and nowhere else -- `Iterator::count has no body, so there is nothing to
    // call`, about a body that is sitting in `std::core`. Nothing had noticed
    // because no `std` trait had a default body until `Iterator` grew its
    // combinators.
    let names_a_trait_method = name.split_once("::").is_some_and(|(owner, method)| {
        units[from].types.traits.traits.get(owner).is_some_and(|d| d.method(method).is_some())
    });
    if !name.contains('#') && !names_a_trait_method {
        return None;
    }

    units
        .iter()
        .enumerate()
        .find(|(index, unit)| *index != from && unit.body(name).is_some())
        .map(|(index, _)| (index, name.to_string()))
}

/// The element types each generic `Array::with_data` is asked to lend, by the
/// specializations the program's concrete functions make of it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LendReach {
    /// `(file, body, call site, element)`: the lend in `body` of `file`, at
    /// `site`, is reached with elements of this settled type.
    pub lends: Vec<(SourceFile, String, khora_hir::body::ExprId, Type)>,
}

/// How many element types one generic function is followed with before the
/// rest are dropped, and how deeply nested one may be.
///
/// **What these prevent: `khora check` hanging where it did not before.**
/// A function that calls itself at `Option<A>` and at `(A, Int)` has as many
/// element types as the nesting allows, and a walk that followed them all
/// would run as long as monomorphizing that program does -- which does not
/// finish, so neither does its build. What it costs: a lend reached only
/// past these bounds is not refused by `khora check`, in a program no build
/// completes.
const MAX_LEND_TEMPLATES: usize = 64;
const MAX_LEND_DEPTH: usize = 16;

/// Which element types each generic lend is reached with.
///
/// **What this prevents: a check that hangs on polymorphic recursion.**
/// Asking each lend at every specialization the program makes means
/// monomorphizing it, and a function that recurses at `Option<A>` and at
/// `(A, Int)` makes 2^depth of them: `khora build` never finishes such a
/// program, and `khora check` did, before it asked. So this follows only the
/// type parameters that reach a lend, the way [`handoff_reach`] follows the
/// ones that reach a send, carrying the element types as types in each
/// function's own parameters:
///
/// - a generic body lends its parameters' arrays (`count<A>` lends `A`);
/// - a call to a generic function that lends `T` lends `T` with the call's
///   type arguments put in (`wrapped<A>` calling `count<Option<A>>` lends
///   `Option<A>`);
/// - a call from a function with no type parameters settles them, and that is
///   what the lend is asked at.
///
/// Every concrete function is a root, not only what `main` reaches: like the
/// checker's other rules, a lend that only dead code asks for is refused too.
/// A call through a trait method is not followed.
#[salsa::tracked(returns(ref))]
pub fn lend_reach(db: &dyn Db, root: SourceRoot) -> LendReach {
    let units = units(db, root.files(db));

    // Where a lend is, and the element it lends there.
    type Origin = (usize, String, khora_hir::body::ExprId);
    let mut generics_of: HashMap<(usize, String), Vec<String>> = HashMap::new();
    let mut templates: HashMap<(usize, String), Vec<(Origin, Type)>> = HashMap::new();
    for (index, unit) in units.iter().enumerate() {
        let hir = khora_hir::body::bodies(db, unit.file);
        for (name, types) in &unit.checked.bodies {
            let generics =
                unit.types.signatures.get(name.as_str()).map(|s| s.generics.clone()).unwrap_or_default();
            if generics.is_empty() {
                continue;
            }
            let mut own = Vec::new();
            if let Some((_, body)) = hir.iter().find(|(n, _)| n == name) {
                for (site, subject) in crate::lending::sites(body) {
                    if let Some(element) = crate::lending::element(types, subject) {
                        if !crate::lending::settled(&element) {
                            own.push(((index, name.clone(), site), element));
                        }
                    }
                }
            }
            templates.insert((index, name.clone()), own);
            generics_of.insert((index, name.clone()), generics);
        }
    }

    // Each generic body's calls into other generic bodies.
    type Call<'a> = ((usize, String), &'a [Type]);
    let mut calls: HashMap<(usize, String), Vec<Call<'_>>> = HashMap::new();
    for key in generics_of.keys() {
        let (index, name) = key;
        let Some(body) = units[*index].body(name) else { continue };
        let mut out = Vec::new();
        for (_, (callee, args)) in body.instantiations() {
            if let Some(target) = defining(&units, *index, callee) {
                if generics_of.contains_key(&target) {
                    out.push((target, args.as_slice()));
                }
            }
        }
        calls.insert(key.clone(), out);
    }

    let put_in = |template: &Type, target: &(usize, String), args: &[Type]| {
        let mapping: HashMap<&str, Type> =
            generics_of[target].iter().map(String::as_str).zip(args.iter().cloned()).collect();
        unify::substitute(template, &mapping)
    };

    // In a fixed order: a body's templates stop growing at
    // `MAX_LEND_TEMPLATES`, so which ones it keeps depends on the order its
    // callees are visited in, and `calls` is a `HashMap`: walked as it was, a
    // program past the bound could be refused on one run and not the next.
    let mut order: Vec<(usize, String)> = calls.keys().cloned().collect();
    order.sort();
    let mut changed = true;
    while changed {
        changed = false;
        for key in &order {
            for (target, args) in &calls[key] {
                let found: Vec<(Origin, Type)> = templates[target]
                    .iter()
                    .map(|(origin, t)| (origin.clone(), put_in(t, target, args)))
                    .collect();
                let mine = templates.get_mut(key).expect("a generic body");
                for (origin, t) in found {
                    if mine.len() >= MAX_LEND_TEMPLATES || depth(&t) > MAX_LEND_DEPTH {
                        continue;
                    }
                    if !mine.iter().any(|(o, u)| *o == origin && *u == t) {
                        mine.push((origin, t));
                        changed = true;
                    }
                }
            }
        }
    }

    // Settled where a function with no type parameters of its own calls in.
    let mut out = LendReach::default();
    for (index, unit) in units.iter().enumerate() {
        for (name, body) in &unit.checked.bodies {
            if generics_of.contains_key(&(index, name.clone())) {
                continue;
            }
            for (_, (callee, args)) in body.instantiations() {
                let Some(target) = defining(&units, index, callee) else { continue };
                let Some(reached) = templates.get(&target) else { continue };
                for ((at, owner, site), t) in reached {
                    let element = put_in(t, &target, args);
                    if !crate::lending::settled(&element) {
                        continue;
                    }
                    let entry = (units[*at].file, owner.clone(), *site, element);
                    if !out.lends.contains(&entry) {
                        out.lends.push(entry);
                    }
                }
            }
        }
    }
    out
}

/// How deeply `ty` nests.
fn depth(ty: &Type) -> usize {
    let inner = |items: &[Type]| items.iter().map(depth).max().unwrap_or(0);
    match ty {
        Type::Adt { args, .. } | Type::Tuple(args) => 1 + inner(args),
        Type::Applied { head, args } => 1 + depth(head).max(inner(args)),
        Type::Fn { params, ret, requires, raises } => {
            1 + inner(params).max(depth(ret)).max(depth(requires)).max(depth(raises))
        }
        Type::Row { fields, tail } => {
            let fields = fields.iter().map(|(_, t)| depth(t)).max().unwrap_or(0);
            1 + fields.max(tail.as_deref().map_or(0, depth))
        }
        Type::Assoc { owner, .. } => 1 + depth(owner),
        Type::Int
        | Type::Fixed(_)
        | Type::Float
        | Type::Bool
        | Type::Str
        | Type::Unit
        | Type::Ptr
        | Type::Char
        | Type::Var(_)
        | Type::Param(_)
        | Type::Const(_)
        | Type::Never
        | Type::Unknown => 0,
    }
}
