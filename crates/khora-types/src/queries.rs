//! The salsa queries a caller actually asks for.
//!
//! Everything above is machinery; this is the surface. `checked` runs a file's
//! bodies and caches what they inferred, and the rest read from it — which is
//! what keeps a body edit from invalidating anything but that body.

use super::*;
use crate::check::Checker;

/// Every type the checker worked out for one body.
///
/// The checker computes these on its way to a verdict, and code generation
/// cannot work without them. Publishing them here is what stops a second
/// implementation of the same rules existing downstream and drifting.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BodyTypes {
    exprs: HashMap<ExprId, Type>,
    locals: HashMap<LocalId, Type>,
    /// Which instantiation each mention of a generic function chose.
    ///
    /// Recorded here because the checker is the only place that knows: it
    /// created the variables and solved them. Monomorphization reads it to
    /// find out which specializations a body needs.
    instantiations: HashMap<ExprId, (String, Vec<Type>)>,
    /// Bindings a lambda captures because its body uses them *implicitly*.
    ///
    /// A `with` block lowers to a block of `let`s, so a capability is an
    /// ordinary binding and a lambda that uses one captures it like any other.
    /// But nothing in the body *names* it — `report(n)` needs `ledger` without
    /// saying so — and the capture scan watches names. Which labels a call
    /// needs is the callee's row, which only the checker has read, so the
    /// answer is published here rather than guessed at twice.
    lambda_captures: HashMap<ExprId, Vec<khora_hir::body::LocalId>>,
    /// The calls whose capability, by label, comes from what an enclosing
    /// lambda is handed rather than from the binding in lexical scope.
    ///
    /// `scoped(fn () => work())` inside a function with a `scope` of its own:
    /// lowering recorded that function's `scope` as the one in scope at
    /// `work()`, and it is not the one `work` gets. Only the checker knows
    /// which lambda was handed what, so code generation reads it here rather
    /// than passing the lexical binding.
    handed: HashSet<(ExprId, String)>,
    /// What each call site asked of the function containing it.
    ///
    /// **The checker computes this and used to drop it.** Row subtraction needs
    /// the callee's `with` and `raises` at every call, so the work is already
    /// done; nothing downstream could see the answer. Three things wanted it
    /// and each was going to derive it again: inlay hints, so a reader can see
    /// what a call costs without opening the callee; `khora-lint`'s
    /// `unused_capabilities`, which goes quiet whenever a body contains a call
    /// because it cannot tell which labels were forwarded; and completion
    /// inside a `with { .. }` row.
    ///
    /// Recorded as demanded, before any `with` block or `catch` discharges it —
    /// what the *call* needs, rather than what survives to the signature.
    call_rows: HashMap<ExprId, CallRows>,
    /// The error type each named `catch` arm handles, with its arguments.
    ///
    /// **An arm names a constructor, and a constructor does not name an
    /// instantiation.** `Gx::X(s, v)` is the arm for `Gx<Int>` in one
    /// function and for `Gx<Big>` in another, and the two lay out and release
    /// differently. Code generation dispatches a raised error by its
    /// instantiated type, so it has to know which one the arm was checked
    /// against, and only the checker has unified the arm with what the
    /// operand raised.
    caught: HashMap<PatId, Type>,
    /// The operands of the `catch`es whose named arms leave nothing of what
    /// the operand raises: no label and no row tail.
    ///
    /// **Code generation seals the way on out of these.** Anything other
    /// than a cancellation or a failed assertion arriving there is an error
    /// the checker did not see, and propagating it ran a function the
    /// checker called infallible into an unhandled error: status 130 and no
    /// message. Sealed, it stops the program naming the broken rule.
    total_catches: HashSet<ExprId>,
    /// The module that declares the type a static `Type::method` call names,
    /// for the calls that go through an impl's key.
    ///
    /// **What this prevents: a call by one type's name reaching another
    /// type's body.** `Show#Vector::show` names the type by its bare head, so
    /// a program with its own `Vector` and `impl Show` beside `std`'s has two
    /// bodies under the key, and monomorphization took whichever unit came
    /// first. That depends on where the project sits on disk: with its files
    /// ahead of `std`'s, `Vector::show(v)` on `std`'s `Vector` printed the
    /// other module's answer, and `Vector::iter(v)` was invalid IR. A call
    /// through a trait key is chosen by the receiver's module already; this
    /// gives a call through an impl key the same.
    static_homes: HashMap<ExprId, khora_hir::ModulePath>,
    /// See [`BodyTypes::unused_marks`].
    unused_marks: std::collections::BTreeSet<ExprId>,
}

/// The effect rows one call site asked for.
///
/// `None` means the row was empty, which is the ordinary case and is why this
/// is two options rather than two rows: a call that needs nothing and cannot
/// fail should render as nothing at all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallRows {
    /// Capabilities the callee requires that this call still has to answer.
    ///
    /// Empty where an enclosing `with` block already supplied them, which is
    /// the right answer for checking and the wrong one for showing: at exactly
    /// the call that discharged a capability, this says nothing about it.
    pub requires: Option<Type>,
    /// Errors it may raise.
    pub raises: Option<Type>,
    /// Capabilities the callee's signature asks for, before anything in scope
    /// answered them.
    ///
    /// **The difference between the two is what the enclosing code absorbs**,
    /// which is the one thing a Khora signature never says. A row is
    /// transitive, so a function's `with` clause tells a reader everything it
    /// passes on and nothing about what it takes on itself. Subtracting
    /// `requires` from this gives the rest.
    pub declared: Option<Type>,
}

impl BodyTypes {
    /// The type of an expression. `Unknown` for anything the checker could not
    /// determine, which is also what an id it never visited reports.
    pub fn of(&self, id: ExprId) -> &Type {
        self.exprs.get(&id).unwrap_or(&Type::Unknown)
    }

    /// What the call at `id` asked for, if it asked for anything.
    pub fn call_rows(&self, id: ExprId) -> Option<&CallRows> {
        self.call_rows.get(&id)
    }

    /// Every `f()!` whose operand is declared to raise nothing, and every `!`
    /// on something that is not a call, in the order lowering made them.
    ///
    /// **What it is for: a `!` believed to do something it does not.** The
    /// mark is the identity on values, so `check(input)!` on a function that
    /// answers a `Result` drops the refusal and goes on.
    ///
    /// A callee whose `raises` ends in a row variable is never here, whatever
    /// the variable was solved to at this call.
    pub fn unused_marks(&self) -> impl Iterator<Item = ExprId> + '_ {
        self.unused_marks.iter().copied()
    }

    /// Every call site that asked for something, in the order lowering made
    /// them.
    ///
    /// **Ordered here so that no caller can leak a hash order.** These maps
    /// are `HashMap`s, and walking one hands its entries out in an order that
    /// changes from run to run; what monomorphization queues, and what a
    /// caller reports, followed it. Each accessor below that walks one sorts
    /// by the expression's id, which is the order lowering made them. What it
    /// costs: a sort of one body's entries per call.
    pub fn calls_with_rows(&self) -> impl Iterator<Item = (ExprId, &CallRows)> {
        let mut out: Vec<(ExprId, &CallRows)> = self.call_rows.iter().map(|(id, rows)| (*id, rows)).collect();
        out.sort_by_key(|(id, _)| *id);
        out.into_iter()
    }

    pub fn local(&self, id: LocalId) -> &Type {
        self.locals.get(&id).unwrap_or(&Type::Unknown)
    }

    /// The generic function this expression mentions, and at what arguments.
    pub fn instantiation(&self, id: ExprId) -> Option<&(String, Vec<Type>)> {
        self.instantiations.get(&id)
    }

    /// The module whose impl a static `Type::method` call at `id` means: the
    /// module that declares `Type`. `None` for any other mention.
    pub fn static_home(&self, id: ExprId) -> Option<&khora_hir::ModulePath> {
        self.static_homes.get(&id)
    }

    /// Whether the capability `label` at the call `site` is the enclosing
    /// lambda's own, handed to it by its caller. See the field.
    pub fn is_handed(&self, site: ExprId, label: &str) -> bool {
        self.handed.contains(&(site, label.to_string()))
    }

    /// Bindings this lambda captures implicitly. See the field.
    pub fn implicit_captures(&self, id: ExprId) -> &[khora_hir::body::LocalId] {
        self.lambda_captures.get(&id).map(Vec::as_slice).unwrap_or(&[])
    }

    /// The error type a named `catch` arm handles, at its type arguments.
    /// `None` for a `_` or a bound arm, and for a pattern that is not an arm.
    pub fn caught(&self, arm: PatId) -> Option<&Type> {
        self.caught.get(&arm)
    }

    /// Every error type a named `catch` arm in this body handles, in the
    /// order lowering made the arms; see [`BodyTypes::calls_with_rows`].
    pub fn caught_types(&self) -> impl Iterator<Item = &Type> {
        let mut out: Vec<(&PatId, &Type)> = self.caught.iter().collect();
        out.sort_by_key(|(id, _)| **id);
        out.into_iter().map(|(_, ty)| ty)
    }

    /// Whether the `catch` over `operand` handles, by named arms alone,
    /// everything the operand raises. See the field.
    pub fn is_total_catch(&self, operand: ExprId) -> bool {
        self.total_catches.contains(&operand)
    }

    /// Every generic mention in this body, in the order lowering made them;
    /// see [`BodyTypes::calls_with_rows`].
    pub fn instantiations(&self) -> impl Iterator<Item = (&ExprId, &(String, Vec<Type>))> {
        let mut out: Vec<(&ExprId, &(String, Vec<Type>))> = self.instantiations.iter().collect();
        out.sort_by_key(|(id, _)| **id);
        out.into_iter()
    }

    /// Every type an expression or a binding in this body has, with
    /// repeats: the expressions', then the bindings', each in the order
    /// lowering made them.
    pub fn all_types(&self) -> impl Iterator<Item = &Type> {
        let mut exprs: Vec<(&ExprId, &Type)> = self.exprs.iter().collect();
        exprs.sort_by_key(|(id, _)| **id);
        let mut locals: Vec<(&LocalId, &Type)> = self.locals.iter().collect();
        locals.sort_by_key(|(id, _)| **id);
        exprs.into_iter().map(|(_, ty)| ty).chain(locals.into_iter().map(|(_, ty)| ty))
    }

    /// The types of a [`khora_hir::body::Body::forwarding`] body, given the
    /// function type it was made for.
    ///
    /// Not inferred, because there is nothing to infer: the use site already
    /// has a concrete `Type::Fn` for the value, and the forwarder's every
    /// expression is a parameter, the callee, the call or its `!`. So each is
    /// written down from that type directly. Anything else in `body` is left
    /// `Unknown`, which code generation refuses rather than guesses at.
    pub fn forwarding(body: &khora_hir::body::Body, shape: &Type) -> BodyTypes {
        use khora_hir::body::Expr;
        let mut out = BodyTypes::default();
        let Type::Fn { params, ret, .. } = shape else { return out };
        for (local, _) in body.locals() {
            if let Some(ty) = params.get(local.index()) {
                out.locals.insert(local, ty.clone());
            }
        }
        for (id, expr) in body.exprs() {
            let ty = match expr {
                Expr::Local(local) => params.get(local.index()).cloned(),
                Expr::Path(_) => Some(shape.clone()),
                Expr::Call { .. } | Expr::Try(_) | Expr::Block { .. } => Some((**ret).clone()),
                _ => None,
            };
            if let Some(ty) = ty {
                out.exprs.insert(id, ty);
            }
        }
        out
    }

    /// This body's types with `mapping` applied, which is one specialization.
    ///
    /// **And projections resolved, which substituting cannot do.** `I := Counted`
    /// turns `I::Item` into `Counted::Item` and no further, because a mapping is
    /// all `substitute` has; resolving it needs the impl that binds `Item`. The
    /// checker normalizes through `Unifier::with_assoc` and a specialization has
    /// to do the same, or the backend is handed `Counted::Item` and cannot lay it
    /// out -- which is what every generic adapter over `Iterator` produced, since
    /// `Mapped<I, B>`'s `next` is written in terms of `I::Item`.
    pub fn specialized(
        &self,
        mapping: &HashMap<&str, Type>,
        assoc: &[unify::AssocBinding],
    ) -> BodyTypes {
        let settle = |t: &Type| unify::normalize_projections(&unify::substitute(t, mapping), assoc);
        BodyTypes {
            exprs: self.exprs.iter().map(|(k, v)| (*k, settle(v))).collect(),
            locals: self.locals.iter().map(|(k, v)| (*k, settle(v))).collect(),
            instantiations: self
                .instantiations
                .iter()
                .map(|(k, (name, args))| {
                    let args = args.iter().map(&settle).collect();
                    (*k, (name.clone(), args))
                })
                .collect(),
            // Bindings, not types: a specialization captures the same ones the
            // generic body does, and there is nothing in a `LocalId` to
            // substitute.
            lambda_captures: self.lambda_captures.clone(),
            handed: self.handed.clone(),
            call_rows: self.call_rows.clone(),
            caught: self.caught.iter().map(|(k, v)| (*k, settle(v))).collect(),
            total_catches: self.total_catches.clone(),
            static_homes: self.static_homes.clone(),
            unused_marks: self.unused_marks.clone(),
        }
    }
}

/// The result of checking one file: the verdict, and the working.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Checked {
    pub errors: Vec<HirError>,
    /// Per function, in declaration order, and then per constant another
    /// module may use: what [`khora_hir::body::emitted_bodies`] lists, less
    /// a constant with an entry in [`Checked::unusable_constants`].
    pub bodies: Vec<(String, BodyTypes)>,
    /// Each constant another module may import whose value cannot be made as
    /// a function of its own, and the first reason.
    ///
    /// **Not in [`Checked::errors`], because the declaration is not always
    /// wrong.** `pub const NOW: Int = f()!;` is fine named in this file from
    /// a function that raises what `f` does, and has no such function around
    /// it when another module names it. So the mention over there is what is
    /// refused: see `crate::constants`.
    pub unusable_constants: Vec<(String, HirError)>,
}

/// What one of the bodies [`checked`] goes through is being checked as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Checking {
    /// A function, method, test or bench.
    Function,
    /// A constant's initializer, for what [`Checker::kept`] allows.
    Initializer,
    /// A constant another module may use, as the function it will call.
    Exported,
}

/// Checks a file, keeping both the diagnostics and the types.
///
/// One query rather than two so the work is done once; the accessors below are
/// what callers normally want.
#[salsa::tracked(returns(ref))]
pub fn checked(db: &dyn Db, file: SourceFile) -> Checked {
    let types = type_map(db, file);
    let mut out = Checked::default();
    // Derived bodies whose `derive` was already refused. They are still
    // inferred — code generation needs the types, and an unpredicted failure
    // in one is a bug in the expander that has to stay visible — but what they
    // have to say is dropped: `derive_report` has said it at the same place,
    // naming the field instead of the expression the field turned into.
    let refused = &derive::derive_report(db, file).refused;
    // A file that did not parse has holes in it, and a hole is an `Unknown`
    // that nothing in *this* pass reported. The syntax error is the message
    // worth reading; see `Checker::check_unknowns`.
    let parsed = khora_db::parse(db, file).errors().is_empty();
    // **A written type that names no type is a hole of the same kind, in the
    // one function that wrote it.** A trait in a parameter's type, or a `+`
    // union outside a row, becomes `Unknown` so that it says nothing at its
    // uses, and `crate::unresolved` has already said what is wrong with it
    // where it was written; auditing that function would report its first use
    // again as a type "never worked out". Per function, not per file: a file
    // gate hid a genuine "never worked out" in an unrelated function until
    // the trait was fixed.
    //
    // **The hole travels with the name of what holds it.** `fn mk() -> Map<..>`
    // with `Map` unresolved hands its caller an `Unknown`, and auditing the
    // caller blamed a method call on it for something only `mk` got wrong. So
    // a body that mentions a declaration with a hole in it is skipped too: by
    // name, which over-skips a body that merely shares a spelling, and that is
    // the cheap side to be wrong on -- the hole's own error is still reported.
    let unnamed: Vec<TextRange> =
        crate::unresolved::unresolved_type_errors(db, file).iter().map(|e| e.range).collect();
    let syntax = khora_db::parse(db, file).syntax();
    let holds_a_hole =
        |node: &khora_syntax::SyntaxNode| unnamed.iter().any(|r| node.text_range().contains_range(*r));
    let holed: HashSet<String> = if unnamed.is_empty() {
        HashSet::new()
    } else {
        syntax
            .children()
            .filter(|decl| holds_a_hole(decl))
            .filter_map(|decl| {
                decl.children()
                    .find(|n| n.kind() == khora_syntax::SyntaxKind::NAME)?
                    .first_token()
                    .map(|t| t.text().to_string())
            })
            .collect()
    };
    let writes_a_hole = |body: &khora_hir::body::Body| -> bool {
        if unnamed.is_empty() {
            return false;
        }
        let Some(root) = body.root else { return false };
        let at = body.range(root);
        // The declaration whose body this is: the innermost function, test
        // or bench around the root block. Its signature is where a hole
        // would have been written.
        let start = match syntax.covering_element(at) {
            khora_syntax::SyntaxElement::Node(node) => node,
            khora_syntax::SyntaxElement::Token(token) => match token.parent() {
                Some(parent) => parent,
                None => return false,
            },
        };
        let Some(decl) = start.ancestors().find(|n| {
            matches!(
                n.kind(),
                khora_syntax::SyntaxKind::FN_DECL
                    | khora_syntax::SyntaxKind::TEST_DECL
                    | khora_syntax::SyntaxKind::BENCH_DECL
            )
        }) else {
            // No declaration to blame it on (a derived body, whose ranges
            // all point at its `derive`): keep the cautious file-wide answer.
            return true;
        };
        holds_a_hole(&decl)
            || decl.descendants_with_tokens().filter_map(|e| e.into_token()).any(|t| {
                t.kind() == khora_syntax::SyntaxKind::IDENT && holed.contains(t.text())
            })
    };

    // **Every constant's initializer, at its declaration**, mentioned or not:
    // a constant nobody named was never checked. What its declaration may
    // report is narrow, and `Checker::kept` says what and why; the rest is
    // the business of each function naming it, which checks the initializer
    // as part of its own body. See `const_bodies`.
    //
    // Its rows are open both ways, as a test's error row is, and its return
    // type is nobody's: the errors that depend on them are not kept.
    let constants = khora_hir::body::const_bodies(db, file);
    let in_std = crate::standard_library::is_std_file(db, file);
    let functions = khora_hir::body::bodies(db, file);
    // And those another module may use a second time, as the functions that
    // module will call: at their annotation, and with nothing around them.
    let exported = khora_hir::body::emitted_bodies(db, file).skip(functions.len());
    let all = functions
        .iter()
        .map(|b| (b, Checking::Function))
        .chain(constants.iter().map(|b| (b, Checking::Initializer)))
        .chain(exported.map(|b| (b, Checking::Exported)));
    for ((name, body), checking) in all {
        let initializer = checking == Checking::Initializer;
        let mut unifier = Unifier::new().with_assoc(types.traits.assoc_bindings());
        let mut signature = match initializer {
            true => Signature {
                is_extern: false,
                generics: Vec::new(),
                bounds: Vec::new(),
                requires: Type::row(Vec::new(), Some(unifier.fresh())),
                raises: Type::row(Vec::new(), Some(unifier.fresh())),
                params: Vec::new(),
                ret: Type::Unit,
                names: Vec::new(),
            },
            false => types.signatures.get(name).cloned().unwrap_or(Signature {
                is_extern: false,
                generics: Vec::new(),
                bounds: Vec::new(),
                requires: Type::empty_row(),
                raises: Type::empty_row(),
                params: Vec::new(),
                ret: Type::Unknown,
                names: Vec::new(),
            }),
        };
        // A test's error row is open: an error escaping a test is a *failing
        // test*, not a program that does not compile. Opened here rather than
        // in the signature because only a unifier can make a flexible tail,
        // and a rigid one would reject the very thing this is for.
        if name.starts_with(khora_hir::TEST_PREFIX) {
            signature.raises = Type::row(Vec::new(), Some(unifier.fresh()));
        }
        let mut checker = Checker {
            db,
            file,
            name,
            types,
            body,
            signature: &signature,
            scope: khora_hir::file_scope(db, file),
            in_std,
            called_directly: HashSet::new(),
            locals: HashMap::new(),
            exprs: HashMap::new(),
            instantiations: HashMap::new(),
            unifier,
            lambdas: Vec::new(),
            demanded: Vec::new(),
            projections: Vec::new(),
            literal_pats: Vec::new(),
            coverage: Vec::new(),
            lets: Vec::new(),
            broken_pats: HashSet::new(),
            bare_names: Vec::new(),
            enclosing_lambdas: Vec::new(),
            lambda_captures: HashMap::new(),
            capture_uses: HashMap::new(),
            source: file.text(db),
            handed: HashSet::new(),
            unsettled_captures: Vec::new(),
            handoff_sends: Vec::new(),
            unsettled_raises: Vec::new(),
            call_rows: HashMap::new(),
            caught: HashMap::new(),
            opaque_arms: Vec::new(),
            late_arms: Vec::new(),
            forgotten_tails: Vec::new(),
            raised_raises: HashSet::new(),
            total_catches: HashSet::new(),
            static_homes: HashMap::new(),
            installed: Vec::new(),
            binding: Vec::new(),
            loops: Vec::new(),
            open_raises: Vec::new(),
            open_requires: Vec::new(),
            missing_labels: Vec::new(),
            closure_for: None,
            hint: None,
            marked: Vec::new(),
            raises_nothing: HashSet::new(),
            unused_marks: std::collections::BTreeSet::new(),
            catching: 0,
            pending_raises: Vec::new(),
            derived_tails: Vec::new(),
            owner_rows: Vec::new(),
            named_late: Vec::new(),
            pending_updates: Vec::new(),
            errors: Vec::new(),
            // The initializer is the root block's one `let`: see
            // `const_bodies`.
            initializer: match (initializer, body.root.map(|r| body.expr(r))) {
                (true, Some(khora_hir::body::Expr::Block { stmts, .. })) => match stmts.as_slice() {
                    [khora_hir::body::Stmt::Let { init, .. }] => *init,
                    _ => None,
                },
                _ => None,
            },
            kept: Vec::new(),
        };
        checker.check_function();
        // First after the body: checking an update's fields constrains their
        // values, and the raises, rows and projections settled below may
        // depend on those.
        checker.settle_updates();
        // Before the rows are closed: what a raise not yet typed leaves over
        // is a tail of its own, and closing it is what says it left nothing.
        checker.settle_raises();
        checker.check_late_named_arms();
        checker.close_open_rows();
        checker.check_bounds();
        checker.check_unsettled_captures();
        checker.check_handoff_sends();
        checker.check_unsettled_raises();
        checker.settle_projections();
        checker.settle_literal_patterns();
        // Before coverage: a bare case name is reported as what it is, and
        // the pattern it sits in is then not asked about coverage. After the
        // projections, for the same reason coverage is.
        let root = khora_db::source_root(db);
        let declared_elsewhere =
            |home: &khora_hir::ModulePath, owner: &str| -> Vec<crate::VariantInfo> {
                let Some(root) = root else { return Vec::new() };
                let Some(source) = khora_hir::module_graph(db, root).file(home) else {
                    return Vec::new();
                };
                type_map(db, source).variants_of(Some(home), owner).into_iter().cloned().collect()
            };
        // A2's message adds the guard that compares against a `const`, and
        // needs to know whether the name is one: declared here, or imported.
        let is_const = |name: &str| -> bool {
            let here = khora_hir::item_map(db, file).item(name).map(|item| item.kind);
            let resolved = match (here, root) {
                (Some(kind), _) => Some(kind),
                (None, Some(root)) => {
                    match khora_hir::resolve_path(db, root, file, &[name.to_string()]) {
                        Ok(khora_hir::Resolution::Item { kind, .. }) => Some(kind),
                        Ok(_) | Err(_) => None,
                    }
                }
                (None, None) => None,
            };
            resolved == Some(khora_hir::ItemKind::Const)
        };
        checker.settle_bare_names(&declared_elsewhere, &is_const);
        // After the projections, so that a scrutinee whose type came through
        // one is settled too.
        checker.settle_coverage();
        checker.check_effects();
        checker.refuse_bare_opaque();
        // Not for a constant: a type nothing in the initializer decides --
        // an empty list's element, a closure's parameter -- is decided by
        // each mention, and audited in the function that has one.
        if parsed && !initializer && !writes_a_hole(body) {
            checker.check_unknowns();
        }
        let mut reported = std::mem::take(&mut checker.errors);
        // A constant's declaration reports only what `Checker::kept` allows;
        // everything else is its mention's, and is checked there.
        if initializer {
            let kept = std::mem::take(&mut checker.kept);
            out.errors.extend(kept.into_iter().filter_map(|at| reported.get(at).cloned()));
            continue;
        }
        // A label a lambda named and nothing offers, which lowering deferred
        // to the checker (`invented_capability`). Said the way lowering says
        // it outside a lambda, when the program knows it as a capability.
        let missing = std::mem::take(&mut checker.missing_labels);
        // With the names lowering reported on first, so that a row shown here
        // has theirs too and a name it has explained is not explained again.
        let mut mentions: Vec<khora_hir::Mention> = body.mentions().cloned().collect();
        let of_lowering = mentions.len();
        mentions.extend(missing.iter().map(|(label, pat, _)| khora_hir::Mention {
            label: label.clone(),
            receiver: body.receiver(*pat).cloned(),
            near_local: body.near_name(*pat).is_some(),
            near_constant: body.near_constant(*pat).is_some(),
        }));
        let said = match missing.is_empty() {
            true => Vec::new(),
            false => khora_hir::unasked(db, file, name, &mentions),
        };
        let mut told_already: Vec<usize> = Vec::new();
        for ((label, pat, at), said) in missing.into_iter().zip(said.into_iter().skip(of_lowering)) {
            match said {
                khora_hir::Said::Message(message) => {
                    reported[at].message = message;
                    continue;
                }
                khora_hir::Said::Already => {
                    told_already.push(at);
                    continue;
                }
                khora_hir::Said::Nothing if body.near_name(pat).is_some() => continue,
                khora_hir::Said::Nothing => {}
            }
            let site = khora_hir::site_of(db, file, name);
            if let Some(better) = khora_hir::missing_capability(db, file, &label, site) {
                reported[at].message = better;
            } else if let Some(better) = body
                .receiver(pat)
                .is_none()
                .then(|| khora_hir::bare_operation(db, file, name, &label))
                .flatten()
            {
                reported[at].message = better;
            } else if let Some(from) =
                khora_hir::import_from(db, file, &label, khora_hir::Position::Value)
            {
                // A function's name, not a capability's: `fn () => print(x)`.
                // Over the message rather than after it, which may end in a
                // constant spelled nearly the same.
                reported[at].message = format!("cannot find `{label}` in this scope; import it from {from}");
            }
        }
        let mut index = 0;
        reported.retain(|_| {
            index += 1;
            !told_already.contains(&(index - 1))
        });
        if checking == Checking::Exported {
            // Lowering's errors first: they are reported at the declaration
            // already, and leave the checker nothing sound to say.
            if let Some(why) = body.errors.iter().chain(&reported).next() {
                out.unusable_constants.push((name.clone(), why.clone()));
                continue;
            }
        } else if !refused.contains(name) {
            out.errors.extend(reported);
        }
        // Published types are zonked: a consumer should never see a variable,
        // and code generation cannot do anything with one.
        let exprs = checker.exprs.iter().map(|(k, v)| (*k, checker.unifier.zonk(v))).collect();
        let locals = checker.locals.iter().map(|(k, v)| (*k, checker.unifier.zonk(v))).collect();
        let instantiations = checker
            .instantiations
            .iter()
            .map(|(k, (n, args))| {
                let args = args.iter().map(|a| checker.unifier.zonk(a)).collect();
                (*k, (n.clone(), args))
            })
            .collect();
        let lambda_captures = std::mem::take(&mut checker.lambda_captures);
        let handed = std::mem::take(&mut checker.handed);
        let call_rows = std::mem::take(&mut checker.call_rows);
        let caught = checker.caught.iter().map(|(k, v)| (*k, checker.unifier.zonk(v))).collect();
        let total_catches = std::mem::take(&mut checker.total_catches);
        let static_homes = std::mem::take(&mut checker.static_homes);
        let unused_marks = std::mem::take(&mut checker.unused_marks);
        out.bodies.push((
            name.clone(),
            BodyTypes {
                exprs,
                locals,
                instantiations,
                lambda_captures,
                handed,
                call_rows,
                caught,
                total_catches,
                static_homes,
                unused_marks,
            },
        ));
    }
    out
}

/// The type of every expression and binding, per function.
pub fn body_types(db: &dyn Db, file: SourceFile) -> &Vec<(String, BodyTypes)> {
    &checked(db, file).bodies
}

/// Type errors for one file, and nothing else.
///
/// Kept separate from lowering errors so "does this type-check" stays a
/// question with its own answer; [`diagnostics`] is what a driver wants.
pub fn check_file(db: &dyn Db, file: SourceFile) -> &Vec<HirError> {
    &checked(db, file).errors
}

/// Everything wrong with the traits and impls a file declares.
///
/// Separate from `check_file` because none of it depends on a function body:
/// an impl is well-formed or it is not, whatever any caller does with it.
#[salsa::tracked(returns(ref))]
pub fn trait_errors(db: &dyn Db, file: SourceFile) -> Vec<HirError> {
    let types = type_map(db, file);
    // **Asked of the file, then of the program.** An impl reaches a file with
    // its trait or its type, and the supertrait of an imported trait need be
    // neither: `impl Over for Int` where another module has `trait Over:
    // Base` and `impl Base for Int`. The program is only read for a promise
    // this file cannot see kept.
    let lacks = |def: &traits::TraitDef, wanted: &str, imp: &traits::ImplDef, given: &dyn Fn(&str, &str) -> bool| {
        let ty = &imp.self_type;
        // `derive_report` asks this of a `derive`, and says it of the clause.
        let derived = &khora_hir::derive::derived(db, file).impls;
        if derived.iter().any(|d| d.trait_name == imp.trait_name && imp.head().as_ref() == Some(&d.type_name)) {
            return None;
        }
        // A bound of the impl's gives its supertraits, and the traits between
        // need not be imported either: `impl<A: Tall> Over for Box<A>` where
        // another module has `trait Tall: Mid` and `trait Mid: Base`.
        let given = |param: &str, of: &str| {
            given(param, of)
                || imp.bounds.iter().filter(|(p, _)| p == param).flat_map(|(_, names)| names).any(|bound| {
                    supertraits_in_the_program(db, file, bound).contains(of)
                })
        };
        // Answered by looking at the type, impl or no impl.
        let shareable = |ty: &Type| {
            let shared: Vec<String> = imp.generics.iter().filter(|p| given(p, crate::SHARE)).cloned().collect();
            types.is_shareable(ty, &shared)
        };
        if wanted == crate::SHARE {
            return (!shareable(ty)).then(|| wanted.to_string());
        }
        let root = khora_db::source_root(db);
        // The supertrait's name means what it does beside the trait, which may
        // have imported it under another. One that means nothing there is
        // reported there.
        let (home, declared) = match (&def.home, root) {
            (Some(module), Some(root)) => {
                let source = khora_hir::module_graph(db, root).file(module);
                match source.and_then(|source| crate::type_homes(db, source).of(wanted)) {
                    Some((home, declared)) => (Some(home), declared),
                    None => return None,
                }
            }
            _ if types.traits.traits.contains_key(wanted) => (types.traits.home_of_trait(wanted), wanted.to_string()),
            _ => return None,
        };
        let known = |ty: &Type, of: &str| match ty {
            Type::Param(param) => Some(given(param, of)),
            ty if of == crate::SHARE => Some(shareable(ty)),
            _ => None,
        };
        // An impl is filed under the name its own file writes, which may be
        // the one the trait's file gave the supertrait.
        let has = |traits: &traits::Traits| {
            [&*declared, wanted].iter().any(|name| traits.satisfies_given(name, home.as_ref(), &[], ty, &known))
        };
        let kept = has(&types.traits) || root.is_some_and(|root| has(&crate::program_types(db, root).traits));
        (!kept).then_some(declared)
    };
    traits::check(
        &types.traits,
        &types.kinds,
        &types.signatures,
        &|ty| types.may_vouch_for(ty),
        &|ty| types.declares(ty),
        &lacks,
    )
}

/// The trait `file` calls `name` and every supertrait above it, by the names
/// they were declared under, each read beside the trait that lists it.
///
/// [`traits::with_supertraits`] stops at a trait the file did not import.
pub(crate) fn supertraits_in_the_program(db: &dyn Db, file: SourceFile, name: &str) -> HashSet<String> {
    let mut found = HashSet::new();
    let Some(root) = khora_db::source_root(db) else { return found };
    let mut queue = vec![(file, name.to_string())];
    let mut seen = HashSet::new();
    while let Some((source, written)) = queue.pop() {
        let Some((home, declared)) = crate::type_homes(db, source).of(&written) else { continue };
        if !seen.insert((home.clone(), declared.clone())) {
            continue;
        }
        if let Some(beside) = khora_hir::module_graph(db, root).file(&home) {
            let above = type_map(db, beside).traits.traits.get(&declared).map(|def| def.supertraits.clone());
            queue.extend(above.unwrap_or_default().into_iter().map(|above| (beside, above)));
        }
        found.insert(declared);
    }
    found
}

/// Which file keeps each `impl Trait for Type` in the program.
///
/// **Coherence is a property of the program and was being checked per file.**
/// `traits::check` refuses two `impl Label for Int` in one file, correctly.
/// `type_map` is per-file by design -- that is what keeps a body edit in one
/// module from invalidating another -- so two modules of the *same package*
/// each saw only their own, `khora check` said `no errors`, and the program
/// silently took whichever impl was merged first. D6 says "Rust's coherence
/// rules" and `associated-items.md` rests `Schema::Spec` resolution on one
/// impl per (trait, head); neither holds across a file boundary. Roadmap 16.3.
///
/// **Package identity (10.2) does not fix it.** The two impls are in one
/// package, so nothing about a package boundary is what is missing; what is
/// missing is a check over the program's own modules, which is this.
///
/// The winner is the file whose path sorts first, so which of the two is
/// reported does not depend on the order the files were read in.
#[salsa::tracked(returns(ref))]
pub fn impl_homes(
    db: &dyn Db,
    root: khora_db::SourceRoot,
) -> HashMap<(String, Option<khora_hir::ModulePath>, String, Option<khora_hir::ModulePath>), SourceFile> {
    // Keyed by the trait *as written* -- `Convert<String>`, not `Convert`.
    // `impl Convert<String> for Int` and `impl Convert<Bool> for Int` are two
    // impls a program is entitled to both of, and keying by the trait's name
    // alone reported the second as a duplicate of the first. Two impls at the
    // same arguments share a key and still collide, which is the case this
    // check exists for. And by the trait's module: `a`'s `impl Describe for
    // Int` and `b`'s, of two traits each called `Describe`, were reported as
    // one trait implemented twice.
    let mut files: Vec<SourceFile> = root.files(db).to_vec();
    files.sort_by_key(|file| file.path(db).clone());
    let mut homes = HashMap::new();
    for file in files {
        for imp in type_map(db, file).traits.impls.iter().filter(|imp| imp.local) {
            let Some((head, home)) = imp.target() else { continue };
            homes.entry((imp.trait_key.clone(), imp.trait_home.clone(), head, home)).or_insert(file);
        }
    }
    homes
}

/// The impls this file writes that another module already wrote.
///
/// Reported here, per file, so the error renders against the module it is in.
/// See [`impl_homes`] for why the check cannot live in `traits::check`.
#[salsa::tracked(returns(ref))]
pub fn coherence_errors(db: &dyn Db, file: SourceFile) -> Vec<HirError> {
    // A single file checked in isolation -- which is most of the type tests --
    // never builds a root, and has nothing to disagree with.
    let Some(root) = khora_db::source_root(db) else { return Vec::new() };
    let homes = impl_homes(db, root);
    let mut errors = Vec::new();
    for imp in type_map(db, file).traits.impls.iter().filter(|imp| imp.local) {
        let Some((head, home)) = imp.target() else { continue };
        let key = (imp.trait_key.clone(), imp.trait_home.clone(), head.clone(), home);
        let Some(kept) = homes.get(&key) else { continue };
        if *kept == file {
            continue;
        }
        let there = khora_hir::item_map(db, *kept)
            .module
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| kept.path(db).display().to_string());
        errors.push(HirError {
            message: format!(
                "`{}` is already implemented for `{head}` in `{there}`; there can be only \
                 one impl of a trait for a type in a program",
                imp.trait_key
            ),
            range: imp.range,
        });
    }
    errors
}
