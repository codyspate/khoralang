//! Calls: what is being called, with what, and what comes back.
//!
//! Four shapes reach this — a plain function, a method, a trait function
//! reached without a receiver, and a call through a value — and they differ
//! mostly in how the signature is found. Once it is, `apply` is common: check
//! the arguments, instantiate the parameters, and hand the row work to
//! `effects`.

use super::*;

impl<'a> Checker<'a> {
    pub(super) fn infer_call(
        &mut self,
        callee: ExprId,
        args: &[ExprId],
        hint: Option<Type>,
        range: TextRange,
    ) -> Type {
        // Checked after the arguments, because a lambda's implicit captures are
        // only known once it has been inferred.
        let guarded = self.guarded_item(callee);
        let certifying = match self.body.expr(callee) {
            Expr::Path(khora_hir::Resolution::TraitItem { owner, name }) => {
                // `Fibers::spawn(crew, body)` starts `body` on a fiber of its
                // own, exactly as `Fiber::spawn(body)` does; only the body's
                // position differs.
                if (owner == FIBER_TYPE || owner == FIBERS_TYPE) && name == "spawn" {
                    Some(super::sharing::Crossing::Fiber)
                } else if owner == SHARED_FN_TYPE && name == "of" {
                    Some(super::sharing::Crossing::Certified)
                } else {
                    None
                }
            }
            _ => match guarded {
                Some(Guarded::Contain) => Some(super::sharing::Crossing::Contain),
                // The body (the second argument) has `contain`'s capture
                // rule, and the value is moved in. Only the standard library
                // may call it; see its definition for why.
                Some(Guarded::ContainWith) => {
                    self.refuse_contain_with_outside_std(range);
                    Some(super::sharing::Crossing::Contain)
                }
                // Called by `contain` and `contain_with` with the body they
                // were handed, and the rule was checked where *they* were
                // called.
                Some(Guarded::ContainRun) | None => None,
            },
        };
        self.called_directly.insert(callee);
        self.refuse_a_literal_limit_below_one(callee, args);
        if let Some(crossing) = certifying {
            let result = self.infer_call_inner(callee, args, hint, range);
            let body: &[ExprId] = match (self.body.expr(callee), guarded) {
                (Expr::Path(khora_hir::Resolution::TraitItem { owner, .. }), _) if owner == FIBERS_TYPE => {
                    match args.get(1) {
                        Some(&work) if self.forwards_a_nursery_spawn(work) => &[],
                        _ => args.get(1..).unwrap_or(&[]),
                    }
                }
                (_, Some(Guarded::ContainWith)) => args.get(1..).unwrap_or(&[]),
                _ => args,
            };
            self.check_spawnable(body, crossing, range);
            return result;
        }
        let result = self.infer_call_inner(callee, args, hint, range);
        // `nursery.spawn(body)`: the effect operation that starts a fiber.
        // The handler forwards `body` to `Fibers::spawn`, where it arrives
        // as a name and cannot be checked, so it is checked here, where it is
        // written.
        if let Expr::Field { base, name } = self.body.expr(callee) {
            if name == "spawn"
                && matches!(
                    self.exprs.get(base).map(|t| self.unifier.zonk(t)),
                    Some(Type::Adt { name, .. }) if name == "Nursery"
                )
            {
                self.check_spawnable(args, super::sharing::Crossing::Fiber, range);
            }
        }
        // A handoff crosses fibers without requiring `Share`, but a region or
        // lease must still remain on the fiber that opened it. Checking the
        // resolved signature covers both `Handoff::send(h, v)` and `h.send(v)`.
        // Recorded here and asked once the body's types are settled
        // ([`Checker::check_handoff_sends`]): a value whose type is still a
        // variable at the send answers "nothing fiber-bound" until then.
        if self.instantiations.get(&callee).is_some_and(|(key, _)| key == "#Handoff::send") {
            if let Some(&value) = args.last() {
                self.handoff_sends.push((value, range));
            }
        }
        result
    }

    /// Which of `std::core`'s guarded functions `callee` names, by its
    /// definition rather than its spelling.
    ///
    /// **What this prevents: a rule walked around by renaming.** The checks on
    /// `contain` and `contain_with` matched the name written at the call, so
    /// `import std::core::{contain as guard}` and then `guard(..)` was an
    /// ordinary call: no capture rule, and a closure that wrote a captured
    /// `Array` and then trapped left it half-written where the code after it
    /// read it. An import records what the defining module calls the thing,
    /// and that is what is asked here.
    pub(super) fn guarded_item(&self, callee: ExprId) -> Option<Guarded> {
        let Expr::Path(khora_hir::Resolution::Item { module, name, kind: khora_hir::ItemKind::Function }) =
            self.body.expr(callee)
        else {
            return None;
        };
        let declared = self
            .scope
            .origin(name)
            .filter(|origin| origin.module == *module)
            .map_or(name.as_str(), |origin| origin.name.as_str());
        if module.segments() != ["std", "core"] {
            return None;
        }
        match declared {
            "contain" => Some(Guarded::Contain),
            "contain_with" => Some(Guarded::ContainWith),
            "contain_run" => Some(Guarded::ContainRun),
            _ => None,
        }
    }

    /// Refuses `contain`, `contain_with` or `contain_run` named anywhere but
    /// as the callee of a call.
    ///
    /// **What this prevents: the capture rule skipped by a function value.**
    /// The rule is checked at the call, where the body is in hand. `let c =
    /// contain;` and then `c(..)`, or `run(contain, ..)`, made the call
    /// through a local the checker knows only by its type, and containment
    /// ran with no rule at all. Tracking where a function value flows would
    /// close that too, at the cost of an analysis this one rule does not
    /// need: these are called, not passed, and nothing in the standard
    /// library takes one as a value.
    pub(super) fn refuse_guarded_as_a_value(&mut self, at: ExprId) {
        if self.called_directly.contains(&at) {
            return;
        }
        let Some(which) = self.guarded_item(at) else { return };
        let name = which.name();
        self.error(
            format!(
                "`{name}` is called directly, so its body's captures can be checked; it \
                 cannot be used as a value. Call `{name}(..)` where the body is written"
            ),
            self.body.range(at),
        );
    }

    /// Refuses a call to `std::core::contain_with` from outside the standard
    /// library.
    ///
    /// **What this prevents: a contained trap leaving a value half-written
    /// where the program reads it.** `contain_with` moves its value into the
    /// body without `contain`'s capture rule, which is sound only when
    /// nothing reads that value after the call -- and the checker cannot
    /// tell whether a binding is used again. The standard library's one
    /// caller, `Router`, is argued sound at the definition; a program's call
    /// is not, so it has `contain` and its rule.
    ///
    /// "The standard library" is [`crate::standard_library::is_std_file`],
    /// the package resolver's answer: a package that names a module
    /// `std::..`, or a dependency named `std`, is refused too.
    fn refuse_contain_with_outside_std(&mut self, range: TextRange) {
        if self.in_std {
            return;
        }
        self.error(
            "`contain_with` is the standard library's own: nothing checks that the value it \
             is handed is not read after a trap left it half-written. Use `contain`, whose \
             body may capture only what a trap cannot leave half-written"
                .to_string(),
            range,
        );
    }

    /// Refuses `bounded_nursery(0, ..)`, `Fibers::bounded(-1)`,
    /// `Router::serving_at_most(router, 0)` and `race([])`.
    ///
    /// **A limit below 1 is a bug where it is written**, so where it is an
    /// integer literal it is refused here rather than at run time. A limit
    /// computed at run time is the runtime's to refuse, with a trap that names
    /// the value. `nursery` is the unbounded one. A `race` over a literal empty
    /// list is the same bug: it would wait forever. A router's connection
    /// limit is a nursery's limit by another name, and is refused the same
    /// way; its limit is the second argument, after the router.
    fn refuse_a_literal_limit_below_one(&mut self, callee: ExprId, args: &[ExprId]) {
        let in_core = |module: &khora_hir::ModulePath| module.segments() == ["std", "core"];
        let (named, race, router) = match self.body.expr(callee) {
            Expr::Path(khora_hir::Resolution::Item { module, name, .. }) => (
                name == "bounded_nursery" && in_core(module),
                name == "race" && in_core(module),
                false,
            ),
            Expr::Path(khora_hir::Resolution::TraitItem { owner, name }) => (
                owner == FIBERS_TYPE && name == "bounded",
                false,
                owner == "Router" && name == "serving_at_most",
            ),
            _ => (false, false, false),
        };
        if !named && !race && !router {
            return;
        }
        let Some(&limit) = (if router { args.get(1) } else { args.first() }) else { return };
        if race {
            // `[]` desugars to the bare `List::Nil` path.
            if matches!(
                self.body.expr(limit),
                Expr::Path(khora_hir::Resolution::Variant { type_name, name, .. })
                    if type_name == "List" && name == "Nil"
            ) {
                self.error(
                    "`race` needs at least one branch, and this list is empty: a race with \
                     nothing in it has no answer to wait for"
                        .to_string(),
                    self.body.range(limit),
                );
            }
            return;
        }
        let Some(value) = self.integer_literal(limit) else {
            return;
        };
        if value < 1 && router {
            self.error(
                format!(
                    "`Router::serving_at_most` needs a limit of at least 1, and this one is {value}. \
                     A router serves 256 connections at once unless it is told otherwise"
                ),
                self.body.range(limit),
            );
        } else if value < 1 {
            self.error(
                format!(
                    "`bounded_nursery` needs a limit of at least 1, and this one is {value}. \
                     `nursery` is the one without a limit"
                ),
                self.body.range(limit),
            );
        }
    }

    /// The value of an integer literal, negated or not, as written.
    fn integer_literal(&self, expr: ExprId) -> Option<i128> {
        match self.body.expr(expr) {
            Expr::Literal(khora_hir::body::Literal::Int(text)) => {
                khora_syntax::number::int_literal_signed(text).ok()
            }
            Expr::Unary { op: khora_hir::body::UnOp::Neg, operand } => {
                self.integer_literal(*operand).map(|v| -v)
            }
            _ => None,
        }
    }

    /// Whether `body` is the parameter of a `handler for Nursery`'s `spawn`
    /// operation, which is the one closure value `Fibers::spawn` accepts.
    ///
    /// **Already checked where it was written.** The operation is reached only
    /// as `nursery.spawn(fn () => ..)`, and that call certifies its lambda
    /// exactly as `Fiber::spawn` does; the handler is forwarding what that
    /// check saw. Any other closure value handed to `Fibers::spawn` is refused
    /// as `Fiber::spawn` would refuse it.
    pub(super) fn forwards_a_nursery_spawn(&self, body: ExprId) -> bool {
        let Expr::Local(local) = self.body.expr(body) else { return false };
        let Some(lambda) = self.body.exprs().find_map(|(id, expr)| match expr {
            Expr::Lambda { params, .. }
                if params.iter().any(|p| {
                    matches!(self.body.pat(*p), khora_hir::body::Pat::Bind(l) if l == local)
                }) =>
            {
                Some(id)
            }
            _ => None,
        }) else {
            return false;
        };
        self.body.exprs().any(|(_, expr)| match expr {
            Expr::Record { owner: Some(owner), fields, .. } => {
                owner == "Nursery" && fields.iter().any(|(label, value)| label == "spawn" && *value == lambda)
            }
            _ => false,
        })
    }

    pub(super) fn infer_call_inner(
        &mut self,
        callee: ExprId,
        args: &[ExprId],
        hint: Option<Type>,
        range: TextRange,
    ) -> Type {
        // A constructor call builds its ADT.
        if let Expr::Path(resolution) = self.body.expr(callee).clone() {
            if let Some((home, owner, case)) = variant_case(&resolution) {
                if let Some(variant) = self.types.variant_of(home.as_ref(), &owner, &case).cloned()
                {
                    // `Port(5)` outside `Port`'s module, when it is not
                    // `= pub Int`. The arguments are still inferred, so an
                    // error inside one is not lost behind this one.
                    if self.refuse_hidden_construction(&variant, range) {
                        for arg in args {
                            self.infer(*arg);
                        }
                        return self
                            .instantiate_declared(variant.home.as_ref(), &variant.type_name)
                            .0;
                    }
                    if args.len() != variant.fields.len() {
                        self.error(
                            format!(
                                "`{}` takes {} argument(s), but {} were given",
                                variant.name,
                                variant.fields.len(),
                                args.len()
                            ),
                            range,
                        );
                    }
                    let (result, mapping) =
                        self.instantiate_declared(variant.home.as_ref(), &variant.type_name);
                    // What the constructor is *for* reaches its arguments, by
                    // way of what it builds: `let b: Option<U8> = Option::Some(200)`
                    // needs the `200` to be a `U8`, and nothing in
                    // `Some(value: A)` says so until `Option<A>` has met
                    // `Option<U8>`. The same rule a call already follows, and
                    // silent for the same reason — see `hint_at`.
                    if let Some(hint) = &hint {
                        self.hint_at(hint, &result, range);
                    }
                    let borrowed: HashMap<&str, Type> =
                        mapping.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
                    for (arg, declared) in args.iter().zip(&variant.fields) {
                        let expected = unify::substitute(declared, &borrowed);
                        self.expect(*arg, &expected, "this argument");
                    }
                    // A named payload labels its constructor exactly as a
                    // function's parameters label it; a positional one has
                    // nothing to label with.
                    let names: Vec<Option<String>> =
                        if variant.labels.len() == variant.fields.len() {
                            variant.labels.iter().cloned().map(Some).collect()
                        } else {
                            Vec::new()
                        };
                    let what = format!("`{}::{}`", variant.type_name, variant.name);
                    let unnamed = format!("{what}'s payload is positional and its fields have no names");
                    self.check_labels(callee, &names, 0, &what, &unnamed);
                    return result;
                }
            }
        }

        if let Expr::Field { base, name } = self.body.expr(callee).clone() {
            // A *field* holding a function wins over a method of the same
            // name, which is decision D2 in `docs/design/associated-items.md`:
            // `x.f()` finds a field of `x`, or an item declared against `x`'s
            // type, and the field is the more specific of the two.
            let owner = self.infer(base);
            let owner = self.unifier.shallow(&owner);
            // **A field this module cannot see is not a candidate.** D2 lets
            // a field shadow a method, and that is right while both are
            // reachable; with the field private it would make `d.year()`
            // outside `std::time` a refused read of `year` instead of a call
            // to `Date::year`, which is exactly the getter the privacy asks
            // the caller to use.
            let visible = self.record_field(&owner, &name).is_some_and(|(index, _)| {
                self.types
                    .record_of(&owner)
                    .is_none_or(|r| r.field_visible_from(index, self.types.module.as_ref()))
            });
            if visible {
                return self.apply(Some(callee), args, hint, range);
            }
            if let Some(ty) = self.infer_method_call(callee, base, &name, args, range) {
                return ty;
            }
        }

        // Resolved first: a callee's type is often a *variable solved to* a
        // function rather than a function, and matching the shape without
        // following the variable silently treats it as uncallable.
        self.apply(Some(callee), args, hint, range)
    }

    /// Why a call's callee is not a function.
    ///
    /// **The interesting case is a capability with a function's name.**
    /// `fn f() -> () with { nursery: Nursery }` binds `nursery` in the body,
    /// and it shadows `std::core`'s `nursery` exactly as any other binding of
    /// that name would. So the body's `nursery(..)` calls the capability,
    /// which is a record of operations and not a function, and the message
    /// said only ``Nursery` is not a function` -- true, unhelpful, and about a
    /// type the reader never wrote.
    ///
    /// The guide warns about this for lambdas. It happens for a declared
    /// capability row too, and it happens to the names most likely to collide,
    /// because a capability is usually called after the function that installs
    /// it.
    fn not_callable(&self, callee: Option<ExprId>, zonked: &Type) -> String {
        let named = callee.and_then(|id| match self.body.expr(id) {
            khora_hir::body::Expr::Local(local) => Some(self.body.local(*local).name.clone()),
            _ => None,
        });
        let head = traits::head_of(zonked);
        let is_effect = head.as_deref().is_some_and(|h| self.types.effects.contains(h));
        match (named, is_effect) {
            (Some(name), true) => format!(
                "`{name}` here is the capability this function requires, of type `{zonked}`, \
                 and it shadows any function of the same name. Call one of its operations \
                 (`{name}.something(..)`), or give the capability another name"
            ),
            _ => format!("`{zonked}` is not a function, so it cannot be called"),
        }
    }

    /// Checks the labels written at a direct call against the names the
    /// callee declares.
    ///
    /// **A label is a check, never a reordering.** `f(1, verbose: true)` is
    /// `f(1, true)` plus the claim that the second parameter is called
    /// `verbose`, and the claim is compared with the declaration at that
    /// position. Nothing moves, so arguments run in the order written because
    /// there is no other order they could run in, and no pass after this one
    /// has anything to read.
    ///
    /// `names` is empty for a callee whose parameter names are not known --
    /// a function value, a closure, anything reached through a type rather
    /// than a declaration -- and every label there is refused, because a
    /// function type has no names to check against.
    ///
    /// **`self:` is refused wherever it is written.** `self` is the name of a
    /// method's first parameter, so `Conn::reply(self: c, ..)` would pass the
    /// check below, and the receiver would have a third spelling beside
    /// `c.reply(..)` and `Conn::reply(c, ..)` that says nothing either of
    /// them does not.
    pub(super) fn check_labels(
        &mut self,
        callee: ExprId,
        names: &[Option<String>],
        skip: usize,
        what: &str,
        unnamed: &str,
    ) {
        let Some(labels) = self.body.labels.get(&callee).cloned() else { return };
        if names.is_empty() {
            for (_, label, at) in labels {
                self.error(format!("`{label}:` labels an argument, but {unnamed}; drop the label"), at);
            }
            return;
        }
        for (position, label, at) in labels {
            if label == "self" {
                self.error(
                    "`self:` cannot label the receiver: write `x.method(..)` or \
                     `Type::method(x, ..)` with the receiver unlabeled"
                        .to_string(),
                    at,
                );
                continue;
            }
            let index = position + skip;
            match names.get(index) {
                Some(Some(name)) if *name == label => {}
                Some(Some(name)) => {
                    let elsewhere = names.iter().position(|n| n.as_deref() == Some(label.as_str()));
                    let hint = match elsewhere {
                        Some(i) => format!(
                            "; `{label}` is parameter {}, and a label does not move an argument",
                            i + 1
                        ),
                        None => String::new(),
                    };
                    self.error(
                        format!(
                            "`{label}:` does not name this argument: parameter {} of {what} is `{name}`{hint}",
                            index + 1
                        ),
                        at,
                    );
                }
                Some(None) => self.error(
                    format!("parameter {} of {what} is `_`, which has no name to label it with", index + 1),
                    at,
                ),
                // Past the end: the arity check has already said so.
                None => {}
            }
        }
    }

    /// The parameter names of whatever `callee` resolved to, read from the
    /// signature the checker instantiated for it. Empty for a value.
    ///
    /// A trait impl's signature already carries the *trait's* names -- see
    /// `map::trait_names_on_impls` -- so `Show::show(x)`, `Int::show(x)` and
    /// `x.show()` are labeled alike however the impl named its parameters.
    pub(super) fn names_of_callee(&self, callee: ExprId) -> Vec<Option<String>> {
        let Some((key, _)) = self.instantiations.get(&callee) else { return Vec::new() };
        // The namesake's own, for a method whose key two `Entry`s share.
        self.types
            .method_signature_in(key, self.static_homes.get(&callee))
            .map(|s| s.names.clone())
            .unwrap_or_default()
    }

    /// Checks a call whose callee is an ordinary value of function type.
    ///
    /// This is also where a call is charged to the enclosing function. The
    /// rows come from the callee's *type*, not from a signature looked up by
    /// name, which is what makes calling an effectful function through a
    /// variable — or a parameter, or a field — check the same as calling it
    /// directly.
    pub(super) fn apply(
        &mut self,
        callee: Option<ExprId>,
        args: &[ExprId],
        hint: Option<Type>,
        range: TextRange,
    ) -> Type {
        let inferred = match callee {
            Some(callee) => self.infer(callee),
            None => Type::Unknown,
        };
        let callee_ty = self.unifier.shallow(&inferred);
        let Type::Fn { params, ret, requires, raises } = callee_ty else {
            for arg in args {
                self.infer(*arg);
            }
            // Silent for a type that is not known yet: `Unknown` is downstream
            // of an error already reported, and a variable may still turn out
            // to be a function. Anything else is a real mistake, and one that
            // became reachable the moment functions became values.
            if !matches!(callee_ty, Type::Unknown | Type::Var(_) | Type::Never) {
                let zonked = self.unifier.zonk(&callee_ty);
                self.error(self.not_callable(callee, &zonked), range);
            }
            return Type::Unknown;
        };

        if args.len() < params.len() {
            self.too_few_arguments(callee, args, &params, range);
            if let Some(callee) = callee {
                let label = self.callee_label(callee);
                self.demand_rows(&requires, &raises, &label, Some(callee), range);
            }
            return *ret;
        }
        if args.len() != params.len() {
            self.error(
                format!("this call takes {} argument(s), but {} were given", params.len(), args.len()),
                range,
            );
        }
        // What the call is *for* reaches its arguments, by way of its result.
        // `let cells: Array<U8> = Array::new(4, 0)` needs the `0` to be a `U8`,
        // and nothing in `Array::new(length, fill)` says so until `Array<A>` has
        // met `Array<U8>`. Solving the return first is what carries it.
        //
        // Silently, because a hint that does not fit is not itself the error —
        // whoever wrote the annotation is about to be told about it by the
        // `require` that asked for the hint, and reporting it twice, once here
        // against the wrong range, is worse than not reporting it at all.
        //
        // **But when the hint is a closure's expected result, an argument
        // that is a plain local goes first.** That hint is inferred from the
        // function the closure was passed to, not written by anybody, and
        // what a local says about the parameters is a fact next to it. Hint
        // first, `Region::defer(r, fn () => Shared::update(state, fn s => ..))`
        // let `defer`'s `()` decide `update`'s `A`, and then told `state` --
        // the one thing on the line that was right -- that it should have
        // been a `Shared<()>`, and `s` that `()` has no `Show`. With `state`
        // first, `A` is `String`, the hint simply does not fit, and the
        // closure's result is what gets reported, by the closure (see
        // `closure_for`).
        //
        // **A hint somebody wrote keeps its place.** In
        // `let total: Int = first(names, 0)` the annotation is the intent and
        // `names` the mistake; locals first blamed the `0`, which was right,
        // and then the annotation. Whether the hint came from a closure is
        // read off its identity: a closure body is checked against the fresh
        // result variable of the innermost lambda, and nothing else is.
        //
        // Only a local: its type is what it is whenever it is read, so moving
        // it changes nothing when the program is right. A field read is not
        // moved, because it needs its base's type known at the moment it is
        // read, and an earlier argument may be what decides that.
        //
        // **A local that does not fit is reported after the hint, not
        // before.** The hint is still information for the message: in
        // `matmul(a, b)` returning `Matrix<2, 5>`, the declared result is what
        // says `N` is 5, and the reader is better served by ``expected
        // `Matrix<3, 5>``` than by `Matrix<3, _>`. So the first pass only
        // decides types; a mismatch it finds is dropped and asked again once
        // the hint is in, where it fails the same way and says more.
        let inferred_hint = match (&hint, self.lambdas.last()) {
            (Some(hint), Some(Type::Fn { ret, .. })) => **ret == *hint,
            _ => false,
        };
        let pairs: Vec<(ExprId, Type, bool)> = args
            .iter()
            .zip(&params)
            .map(|(arg, expected)| {
                let settled = inferred_hint && matches!(self.body.expr(*arg), Expr::Local(_));
                (*arg, expected.clone(), settled)
            })
            .collect();
        let mut again: Vec<(ExprId, Type, Type)> = Vec::new();
        for (arg, expected, _) in pairs.iter().filter(|(_, _, settled)| *settled) {
            let before = self.errors.len();
            let actual = self.expect(*arg, expected, "this argument");
            if self.errors.len() > before {
                self.errors.truncate(before);
                again.push((*arg, expected.clone(), actual));
            }
        }
        if let Some(hint) = &hint {
            self.hint_at(hint, &ret, range);
        }
        for (arg, expected, actual) in again {
            let at = self.body.range(arg);
            self.require(&expected, &actual, "this argument", at);
        }

        let label = callee.map(|c| self.callee_label(c));
        for (arg, expected, _) in pairs.iter().filter(|(_, _, settled)| !*settled) {
            if matches!(self.body.expr(*arg), Expr::Lambda { .. }) {
                self.closure_for = label.clone();
            }
            self.expect(*arg, expected, "this argument");
        }

        if let Some(callee) = callee {
            let names = self.names_of_callee(callee);
            let what = format!("`{}`", self.callee_label(callee));
            let unnamed = format!(
                "{what} is a value, and a function type has no parameter names to check a label against"
            );
            self.check_labels(callee, &names, 0, &what, &unnamed);
        }
        let label = callee.map(|c| self.callee_label(c)).unwrap_or_else(|| "this call".into());
        self.demand_rows(&requires, &raises, &label, callee, range);
        *ret
    }

    /// Reports a call with arguments missing, naming the ones that are where
    /// the types of the others say which.
    ///
    /// **What this prevents: the right argument reported as wrong.**
    /// `Router::listen(router, 8080)` leaves out the address, which comes
    /// before the port. Matching what was written to the parameters in order
    /// said "expected `String`, found `Int`" about the port, beside a count
    /// that named nothing.
    ///
    /// Named only where there is one way to fit the arguments to the
    /// parameters in order. Where there are several, or none, the count is all
    /// that is known. Either way it is the one error: against parameters that
    /// may be shifted, "expected this, found that" is a guess.
    fn too_few_arguments(
        &mut self,
        callee: Option<ExprId>,
        args: &[ExprId],
        params: &[Type],
        range: TextRange,
    ) {
        // A closure is typed from the parameter it lands on, so until that is
        // known it is only "some function".
        let given: Vec<Option<Type>> = args
            .iter()
            .map(|arg| match self.body.expr(*arg) {
                Expr::Lambda { .. } => None,
                _ => {
                    let ty = self.infer(*arg);
                    Some(self.unifier.zonk(&ty))
                }
            })
            .collect();
        let wanted: Vec<Type> = params.iter().map(|p| self.unifier.zonk(p)).collect();
        let fits = |arg: usize, param: usize| match &given[arg] {
            None => matches!(wanted[param], Type::Fn { .. } | Type::Var(_)),
            Some(ty) => could_be(ty, &wanted[param]),
        };
        let placed = only_placement(args.len(), params.len(), &fits);

        let names = callee.map(|c| self.names_of_callee(c)).unwrap_or_default();
        let named: Option<Vec<String>> = names.iter().cloned().collect();
        let message = match (&placed, callee, named) {
            (Some(placed), Some(callee), Some(names)) if names.len() == params.len() => {
                let missing: Vec<String> = (0..params.len())
                    .filter(|i| !placed.contains(i))
                    .map(|i| match &wanted[i] {
                        // A type with holes, or as long as a function's, says
                        // less than the name alone.
                        ty if undetermined(ty) || matches!(ty, Type::Fn { .. }) => {
                            format!("`{}`", names[i])
                        }
                        ty => format!("`{}: {ty}`", names[i]),
                    })
                    .collect();
                let order: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
                format!(
                    "`{}` was not given {}; it takes {}, in that order",
                    self.callee_label(callee),
                    missing.join(" or "),
                    order.join(", ")
                )
            }
            _ => format!(
                "this call takes {} argument(s), but {} were given",
                params.len(),
                args.len()
            ),
        };
        // At the callee when it is what the message is about: a piped call's
        // own range starts at the value piped in.
        let at = match (&placed, callee) {
            (Some(_), Some(callee)) => self.body.range(callee),
            _ => range,
        };
        self.error(message, at);

        // **A function left out raises nothing.** With its row open, the call
        // was also told to wear a `!` for errors nobody has written.
        for (i, param) in wanted.iter().enumerate() {
            if let (Type::Fn { requires, raises, .. }, Some(placed)) = (param, &placed) {
                if !placed.contains(&i) {
                    let _ = self.unifier.unify(requires, &Type::empty_row());
                    let _ = self.unifier.unify(raises, &Type::empty_row());
                }
            }
        }

        // The arguments still decide the call's type parameters, and with
        // them what it returns and raises. Quietly: see above.
        for (i, arg) in args.iter().enumerate() {
            let param = &params[placed.as_ref().map_or(i, |placed| placed[i])];
            match &given[i] {
                Some(ty) => {
                    let _ = self.unifier.unify(param, ty);
                }
                // With no place for it, checked against nothing: its body can
                // still hold a mistake of its own.
                None if placed.is_none() => {
                    self.infer(*arg);
                }
                None => {
                    self.expect(*arg, param, "this argument");
                }
            }
        }
    }

    /// The binding label `std` (or any callee) actually declares for an effect.
    ///
    /// **The label belongs to the function being called, not to the effect's
    /// type.** `std::fs` requires `FsRead` under the label `reads`, so
    /// lowercasing the type name and suggesting `fsRead` sends the reader to
    /// write a `with { .. }` clause that `read_text` will then reject.
    /// `reference/capabilities.md` puts it plainly: the label "is chosen by the
    /// function you are calling, not by you", and the labels "are effectively
    /// part of `std`'s public API".
    ///
    /// Every signature in scope is searched for a requires-row field carrying
    /// this effect, and the first label found wins -- first by key, so that
    /// where two callees disagree the suggestion is the same on every run;
    /// `signatures` is a `HashMap`, and walked as it is it named either. A
    /// suggestion that names one real label beats one that names no real
    /// label, and `std` is consistent within an effect.
    ///
    /// Falls back to [`lowercase_start`] when nothing in scope requires the
    /// effect at all, which is the only case where there is no declared label
    /// to read.
    fn label_for(&self, effect: &str) -> String {
        let mut keys: Vec<&String> = self.types.signatures.keys().collect();
        keys.sort();
        keys.into_iter()
            .find_map(|key| label_in_row(&self.types.signatures[key].requires, effect))
            .unwrap_or_else(|| lowercase_start(effect))
    }

    /// What to call the callee in a diagnostic.
    ///
    /// A name when there is one, and otherwise a description: `(f(x))(y)` has
    /// no name for its callee, and "this call" beats inventing one.
    pub(super) fn callee_label(&self, callee: ExprId) -> String {
        match self.body.expr(callee) {
            Expr::Path(khora_hir::Resolution::Item { name, .. }) => as_written(name),
            Expr::Path(khora_hir::Resolution::Variant { type_name, name, .. }) => {
                format!("{type_name}::{name}")
            }
            Expr::Path(khora_hir::Resolution::TraitItem { owner, name }) => {
                format!("{owner}::{name}")
            }
            Expr::Local(local) => self.body.local(*local).name.clone(),
            Expr::Field { name, .. } => name.clone(),
            _ => "this call".to_string(),
        }
    }

    /// Why a method was not found, which is two different situations.
    ///
    /// ``Nursery has no method `adopt` `` was said to somebody who had
    /// imported `nursery` and not `Nursery`, and it is false twice over:
    /// `Nursery` has that operation, and nothing was misspelled. The
    /// capability's *type* arrived from `std::core`'s signature without
    /// anybody naming it, and a trait's methods need the trait in scope --
    /// Rust's rule, and a defensible one, but not one the message mentioned.
    ///
    /// So: nothing known about the head at all means nothing was imported and
    /// the fix is an import line. A head that is known without this method is
    /// a spelling mistake, and the original message is right about it.
    fn no_such_method(&self, self_ty: &Type, method: &str) -> String {
        let head = traits::head_of(self_ty);
        // **An effect is imported into `effects`, not into the trait table**,
        // so asking the traits alone said `Nursery` was unimported when it was
        // right there and `adpot` was a spelling mistake. Both halves, or the
        // message is wrong in exactly the case it was written for.
        let unimported = head.as_deref().is_some_and(|h| {
            !self.types.traits.knows(h) && !self.types.effects.contains(h)
        });
        match (unimported, head, traits::home_of(self_ty)) {
            (true, Some(name), Some(home)) => format!(
                "`{name}` is not imported here, so `{method}` cannot be found. Write \
                 `import {}::{{{name}}};` — a capability arrives with its type without \
                 the name being in scope, and calling a method on it needs the name",
                home.segments().join("::")
            ),
            (true, Some(name), None) => format!(
                "`{name}` is not imported here, so `{method}` cannot be found — a \
                 capability arrives with its type without the name being in scope, and \
                 calling a method on it needs the name"
            ),
            _ => format!("`{self_ty}` has no method `{method}`"),
        }
    }

    /// Why a trait's method found no impl -- which is two situations, and only
    /// one of them is a fact about the type.
    ///
    /// ``TreeIter<Int>` does not implement `Iterator`` was said about a type
    /// whose module writes `impl<A> Iterator for TreeIter<A>` on the page. The
    /// statement is flatly false. What was true is that the file writing
    /// `for item in numbers.iter()` had imported `Iterator` and `Step` but not
    /// `TreeIter`, and an impl reaches a file with *its type* -- so nothing
    /// about `TreeIter` had arrived, including its impls.
    ///
    /// That rule is real and worth keeping; the message just never mentioned
    /// it, and a reader who believes a false sentence goes looking in the
    /// wrong module. Said the way [`Self::no_such_method`] and `why_no_field`
    /// say the same thing: name the type, say what is not known about it
    /// because it is absent, and give the import.
    ///
    /// A head this file *does* know is the ordinary case, and the original
    /// message is right about it: the impl really is not there.
    fn no_impl_here(&self, self_ty: &Type, method: &str, owners: &[String]) -> String {
        let head = traits::head_of(self_ty);
        // `undeclared_adt` rather than `Traits::knows`: `knows` answers "did
        // any *impl* for this head arrive", which is false for a type that is
        // imported and simply has no impl -- the ordinary case this must not
        // steal. The declaration is the right question, and it is the same one
        // `why_no_field` asks before saying a type's fields are unknown.
        let unimported = self.undeclared_adt(self_ty).is_some()
            && !head.as_deref().is_some_and(|h| self.types.effects.contains(h));
        let wanted = owners.join("` or `");
        match (unimported, head, traits::home_of(self_ty)) {
            (true, Some(name), Some(home)) => format!(
                "`{name}` is not in scope here, so nothing is known about its impls, \
                 including whether it implements `{wanted}` — an impl reaches a file with \
                 its type. Write `import {}::{{{name}}};`",
                home.segments().join("::")
            ),
            // No home means nothing to import: `Bool` and the other builtins
            // are never "in scope" in the sense above, and telling somebody to
            // import one would be a worse sentence than the false one this
            // replaced. For those the original message is the true one.
            _ => format!(
                "`{self_ty}` does not implement `{wanted}`, which is where `{method}` comes from"
            ),
        }
    }

    /// Resolves `receiver.method(args)` through the traits in scope.
    ///
    /// Returns `None` when the receiver has a *field* of that name, so a record
    /// holding a function keeps working — the field reading is the more
    /// specific one and wins, exactly as it does in Rust.
    pub(super) fn infer_method_call(
        &mut self,
        callee: ExprId,
        receiver: ExprId,
        method: &str,
        args: &[ExprId],
        range: TextRange,
    ) -> Option<Type> {
        let inferred = self.infer(receiver);
        let self_ty = self.unifier.zonk(&inferred);

        // A receiver whose type is still open cannot select an impl. Saying so
        // is better than picking one and being wrong about it later.
        if matches!(self_ty, Type::Unknown | Type::Var(_) | Type::Never) {
            return None;
        }

        // A type's own method wins over a trait's. Adding a trait to a program
        // must not silently change what an existing call does.
        if let Some(own) = self.types.traits.inherent_method(&self_ty, method) {
            let key = traits::method_key("", &own.head, method);
            // **Which module's body, for code generation.** The key names the
            // type by its bare name, and two modules' `Entry`s each have a
            // `tag` under it: without the type's module the build took
            // whichever unit came first. See `BodyTypes::static_home`.
            if let Some(home) = traits::home_of(&self_ty) {
                self.static_homes.insert(callee, home);
            }
            return Some(self.call_signature(callee, &key, &self_ty, args, range));
        }
        // There, and not for this file. Reported here rather than falling
        // through to "has no method", which would send the reader looking for
        // a spelling mistake instead of at a missing keyword.
        if let Some(hidden) = self.types.traits.inherent_hidden(&self_ty, method) {
            // The head rather than `self_ty`: the advice is to write a keyword
            // in `impl<A> Option<A>`, and `Option<Int>::unwrap_or` points at a
            // block that does not exist.
            let owner = hidden.head.clone();
            for arg in args {
                self.infer(*arg);
            }
            self.error(self.not_exported(&owner, method), range);
            return Some(Type::Unknown);
        }

        // Inside a generic function the receiver is rigid, and the only methods
        // it has are the ones its bounds promise. `F<B>` counts: the methods
        // available on it are the ones `F`'s bounds promise, which is what makes
        // `f(v).map(..)` work inside a `traverse`.
        let rigid = match &self_ty {
            Type::Param(p) => Some(p.clone()),
            Type::Applied { head, .. } => match &**head {
                Type::Param(p) => Some(p.clone()),
                _ => None,
            },
            _ => None,
        };
        if let Some(param) = rigid {
            let bounds = self.bounds_on(&param);
            return Some(self.infer_via_bounds(callee, &bounds, &self_ty, method, args, range));
        }

        // A projection is rigid too: `Self::Key` is whichever type the impl
        // will choose, and the only methods it has are the ones the associated
        // type's own bounds promise. Without this it fell through to impl
        // search, which found no impl — for a type nobody has chosen yet —
        // and said so about the bound the line above had just declared.
        if let Type::Assoc { owner, name } = &self_ty {
            let bounds = self.assoc_bounds(owner, name);
            return Some(self.infer_via_bounds(callee, &bounds, &self_ty, method, args, range));
        }

        let (def, imp) = match traits::method_source(&self.types.traits, &self_ty, method) {
            Ok(found) => found,
            // Records do not exist yet, so there is no field that could hold a
            // function and no other reading of `x.f()`. When they land, the
            // field is checked before this and only reaches here if absent.
            Err(traits::MethodError::Unknown) => {
                for arg in args {
                    self.infer(*arg);
                }
                self.error(self.no_such_method(&self_ty, method), range);
                return Some(Type::Unknown);
            }
            Err(traits::MethodError::NotImplemented(owners)) => {
                self.error(self.no_impl_here(&self_ty, method, &owners), range);
                return Some(Type::Unknown);
            }
            Err(traits::MethodError::Ambiguous(names)) => {
                self.error(
                    format!(
                        "`{method}` is declared by `{}`, and `{self_ty}` implements more than one",
                        names.join("` and `")
                    ),
                    range,
                );
                return Some(Type::Unknown);
            }
        };

        let key = format!("{}::{method}", def.name);
        let _ = imp;
        Some(self.call_signature(callee, &key, &self_ty, args, range))
    }

    /// A method reached through a bound rather than through an impl.
    ///
    /// `fn f<T: Eq>(a: T, b: T) { a.eq(b) }` has no impl to select — `T` is
    /// whatever the caller passes — so the *trait's* signature is used, and
    /// which impl runs is settled by monomorphization.
    pub(super) fn infer_via_bounds(
        &mut self,
        callee: ExprId,
        bounds: &[Bound],
        receiver: &Type,
        method: &str,
        args: &[ExprId],
        range: TextRange,
    ) -> Type {
        // What the message calls the receiver. The *head* of an application,
        // because the bounds are `F`'s and the advice is to write one on `F`:
        // `F<B>` names nothing anybody can add a bound to.
        let subject = match receiver {
            Type::Applied { head, .. } => head.to_string(),
            other => other.to_string(),
        };
        let declared: Vec<String> = bounds.iter().map(|b| b.name.clone()).collect();
        let available = traits::with_supertraits(&self.types.traits, &declared);
        let found = available.iter().find_map(|name| {
            let def = self.types.traits.traits.get(name)?;
            def.method(method).map(|m| (def.name.clone(), m.signature.clone()))
        });

        let Some((trait_name, _)) = found else {
            for arg in args {
                self.infer(*arg);
            }
            self.error(
                if declared.is_empty() {
                    match receiver {
                        // The fix is in the *declaration*. `A::Key: Show` is
                        // not a bound this grammar has and there are no
                        // `where` clauses, so the trait's own `type Key` is
                        // the one place it can be written — telling the caller
                        // to add a bound here is advice that cannot be taken.
                        Type::Assoc { name, .. } => format!(
                            "`{subject}` is an associated type with no bounds, so it has no \
                             method `{method}`; bound it where it is declared, as \
                             `type {name}: Trait`"
                        ),
                        _ => format!(
                            "`{subject}` is a type the caller chooses and has no bounds, so it \
                             has no method `{method}`; add one, as `{subject}: Trait`"
                        ),
                    }
                } else {
                    // The bounds as written, arguments included: `Convert` and
                    // `Convert<String>` send a reader to different lines.
                    let spelled: Vec<String> = bounds.iter().map(Bound::to_string).collect();
                    format!(
                        "no method `{method}` on `{subject}`, whose bounds are `{}`",
                        spelled.join("` + `")
                    )
                },
                range,
            );
            return Type::Unknown;
        };

        let key = format!("{trait_name}::{method}");
        self.call_signature(callee, &key, receiver, args, range)
    }

    /// Checks a call against `key`'s signature with `Self` bound to `self_ty`.
    pub(super) fn call_signature(
        &mut self,
        callee: ExprId,
        key: &str,
        self_ty: &Type,
        args: &[ExprId],
        range: TextRange,
    ) -> Type {
        let Some(signature) = self.signature_for(key, self_ty) else {
            for arg in args {
                self.infer(*arg);
            }
            return Type::Unknown;
        };

        // `Self` is the method's first type argument, so a call through a
        // trait carries the one fact that decides which impl runs. It reaches
        // monomorphization the same way every other type argument does.
        let (ty, type_args) =
            self.unifier.instantiate_with(&signature.generics, &signature.as_fn());
        self.demand(&signature, &type_args, key, callee, range);
        self.instantiations.insert(callee, (key.to_string(), type_args));
        let Type::Fn { params, ret, .. } = ty else { return Type::Unknown };

        // Bind `Self` by unifying the *receiver parameter* with the receiver,
        // not by assigning the receiver's type to `Self` directly. For `Eq` the
        // parameter is `Self` and the two are the same thing; for `Functor` it
        // is `Self<A>`, and only unifying through it decides `Self := Option`
        // and `A := Int` rather than the nonsense `Self := Option<Int>`.
        //
        // **Reported here, where the two types are still in hand.** Discarding
        // this failure left `Self` unsolved and no error said so, and the
        // program was refused two hundred lines later by the generic
        // undetermined-instantiation check -- which names `Iterator::next`, a
        // function the author never wrote, and advises an annotation that
        // cannot be written. The receiver and the parameter it would not match
        // are exactly what a reader needs, and this is the only place that has
        // both.
        if let Some(receiver) = params.first() {
            if let Err(mismatch) = self.unifier.unify(receiver, self_ty) {
                let shown = self.unifier.zonk(self_ty);
                // **A receiver whose type never resolved is the missing
                // import again, once per call.** `counts: Map<String, Int>`
                // in a file that never imported `Map` is a `Map` with no
                // home, and every `counts.len()` met the real one here: about
                // sixty ``cannot be the receiver of `#Map::len`: expected
                // `Map<_, _>`, found `Map<String, Int>`` in one program, each
                // reading as two real types disagreeing. The name is reported
                // where it is written; nothing here is new.
                if !is_an_unimported_name(&mismatch) {
                    self.error(
                        format!("`{shown}` cannot be the receiver of `{key}`: {mismatch}"),
                        range,
                    );
                }
                return Type::Unknown;
            }
        }

        // The receiver is the first parameter, and it is already checked: it is
        // what selected this signature. Only the written arguments remain.
        let expected = params.get(1..).unwrap_or(&[]);
        if args.len() != expected.len() {
            self.error(
                format!(
                    "`{key}` takes {} argument(s) after the receiver, but {} were given",
                    expected.len(),
                    args.len()
                ),
                range,
            );
        }
        for (arg, want) in args.iter().zip(expected) {
            self.expect(*arg, want, "this argument");
        }
        // The receiver is parameter 1 and is never written in the list, so
        // the written arguments' labels start at parameter 2.
        let names = self.names_of_callee(callee);
        let what = format!("`{}`", traits::readable_key(key));
        self.check_labels(callee, &names, 1, &what, "this method's parameters have no names");
        *ret
    }

    pub(super) fn signature_for(&self, key: &str, self_ty: &Type) -> Option<Signature> {
        self.types.method_signature(key, self_ty).cloned()
    }

    /// What to say about a method that exists and is not this file's to call.
    ///
    /// Names the fix, because it is one word in a file the reader may not have
    /// thought to open — and because the *other* fix is real too: a helper
    /// that only its own module should reach is a method whose caller should
    /// be somewhere else.
    pub(super) fn not_exported(&self, owner: &str, method: &str) -> String {
        format!(
            "`{owner}::{method}` is not exported, so only the module that declares it may call it. Write `pub fn {method}` there if it is part of the type's interface — otherwise this call belongs inside that module"
        )
    }

    /// The type of `Owner::name`, where `Owner` is a trait or a bounded type
    /// parameter and `name` is one of the trait's functions.
    ///
    /// `Self` is left as a fresh variable when the owner is a trait, so the
    /// expected type decides which impl runs — `Applicative::pure(x)` in a
    /// position wanting `Option<Int>` resolves to `Option`'s. When the owner is
    /// a type parameter, `Self` is that parameter and the choice is the
    /// caller's.
    pub(super) fn type_of_trait_item(&mut self, at: ExprId, owner: &str, name: &str) -> Type {
        // A type's own function comes first, for the same reason its own
        // method beats a trait's: adding a trait must not silently change what
        // an existing call does.
        // `Type::adt` for a builtin gives an ADT that shares its name, which
        // is all `inherent_method` looks at — it compares head constructors,
        // and `Int`'s is `Int` however the type was spelled.
        //
        // **A declared type is the declaration the name means here**, with
        // its module: `AEntry` imported as `a::{Entry as AEntry}` is `a`'s
        // `Entry`, whose impls are filed under `Entry`, and beside `b`'s
        // `Entry` the name alone is two types. Looked up as written,
        // `AEntry::describe(x)` found nothing at all.
        let self_ty = match owner {
            "Int" | "I64" => Type::Int,
            "Float" => Type::Float,
            "Bool" => Type::Bool,
            "String" => Type::Str,
            "Ptr" => Type::Ptr,
            other => match IntKind::parse(other) {
                Some(kind) => Type::Fixed(kind),
                None => match self.types.homes.of(other) {
                    Some((home, declared)) if !self.types.homes.is_trait(other) => {
                        Type::Adt { name: declared, home: Some(home), args: Vec::new() }
                    }
                    _ => Type::adt(other),
                },
            },
        };
        if self.types.traits.inherent_hidden(&self_ty, name).is_some() {
            let range = self.body.range(at);
            self.error(self.not_exported(owner, name), range);
            return Type::Unknown;
        }
        if let Some(own) = self.types.traits.inherent_method(&self_ty, name) {
            let key = traits::method_key("", &own.head, name);
            let Some(signature) = self.types.method_signature(&key, &self_ty).cloned() else {
                return Type::Unknown;
            };
            // No demand here: the rows are in the type now, and are charged
            // where the function is *called* rather than where it is named.
            let (ty, type_args) =
                self.unifier.instantiate_with(&signature.generics, &signature.as_fn());
            self.instantiations.insert(at, (key, type_args));
            if let Some(home) = traits::home_of(&self_ty) {
                self.static_homes.insert(at, home);
            }
            return ty;
        }

        // `Num::spec()` where `spec` belongs to a trait `Num` implements. The
        // owner names the *impl* rather than the trait, which is the reading a
        // caller with a concrete type in hand wants: they know what they have,
        // not which trait declared the function.
        //
        // **Asked of any owner, not only a declared one.** This used to be
        // gated on `types.adts`, which holds the types the program *declares*
        // -- so `Decimal::show(x)` resolved and `Int::show(x)` did not, with
        // the same impl written the same way three hundred lines apart in the
        // same file. `Int`, `Bool`, `String` and the fixed-width integers have
        // no declaration to be in that map, and a caller has no way to know
        // which side of the line a type falls on. The search itself is by the
        // impl's own head, so an owner with no impls simply finds nothing and
        // falls through to the trait lookup below, which is what `Show::show`
        // and a bounded type parameter both need.
        {
            let head = traits::head_of(&self_ty);
            let wanted = traits::home_of(&self_ty);
            // By the type the owner names, module included: `a`'s and `b`'s
            // `Entry` each have a `describe` under the head `Entry`.
            let names_it = |i: &&traits::ImplDef| {
                traits::head_of(&i.self_type) == head
                    && match (traits::home_of(&i.self_type), &wanted) {
                        (Some(theirs), Some(wanted)) => &theirs == wanted,
                        _ => true,
                    }
                    && i.methods.iter().any(|m| m == name)
            };
            let mut found: Vec<&traits::ImplDef> =
                self.types.traits.impls.iter().filter(names_it).collect();
            // `std::core`'s impl of a trait this module has a namesake of
            // still answers for the type it is written for: `Int::cmp` in a
            // module with its own `Ord`. See `TypeMap::shadowed_core_impls`.
            if found.is_empty() {
                found = self.types.shadowed_core_impls.iter().filter(names_it).collect();
            }

            // **A type may implement one generic trait several times.** This
            // search is by the type and the method name only, so
            // `impl Convert<String> for Int` and `impl Convert<Bool> for Int`
            // both answer for `Int::convert` -- and taking the first meant the
            // call resolved to whichever impl was collected first, then
            // disagreed with the caller about its own return type. The trait
            // form has somewhere for the answer to come from, since the
            // arguments are inferred there, so that is what to point at.
            let mut spellings: Vec<&str> = Vec::new();
            for imp in &found {
                if !spellings.contains(&imp.trait_key.as_str()) {
                    spellings.push(&imp.trait_key);
                }
            }
            if spellings.len() > 1 {
                let names: Vec<String> = spellings.iter().map(|s| format!("`{s}`")).collect();
                let through = found[0].trait_name.clone();
                let range = self.body.range(at);
                self.error(
                    format!(
                        "`{owner}` implements `{name}` at more than one argument ({}), so naming the type does not say which; call it through the trait, as `{through}::{name}(..)`, where the result decides",
                        names.join(" and ")
                    ),
                    range,
                );
                return Type::Unknown;
            }

            if let Some(chosen) = found.first() {
                // The trait *as the impl wrote it*: `Convert<String>#Int::convert`
                // is the key its body and signature are recorded under.
                let head = chosen.head().unwrap_or_else(|| owner.to_string());
                let key = traits::method_key(&chosen.trait_key, &head, name);
                let Some(signature) = self.types.method_signature(&key, &self_ty).cloned() else {
                    return Type::Unknown;
                };
                let (ty, type_args) =
                    self.unifier.instantiate_with(&signature.generics, &signature.as_fn());
                self.instantiations.insert(at, (key, type_args));
                // **And the module that wrote the impl.** The key names the
                // type by its bare head, and two modules may each declare a
                // `Vector` with an `impl Show` -- so the key is the name of
                // two bodies, and code generation took whichever unit came
                // first. With a project's files ahead of `std`'s,
                // `Vector::show(v)` on `std`'s `Vector` printed the other
                // module's answer, and `Vector::iter(v)` was invalid IR.
                if let Some(home) = chosen
                    .written_in
                    .clone()
                    .or_else(|| self.types.homes.of(owner).map(|(home, _)| home))
                {
                    self.static_homes.insert(at, home);
                }
                return ty;
            }
        }

        let bounds = self.bound_names_on(owner);
        let candidates: Vec<String> = if bounds.is_empty() {
            vec![owner.to_string()]
        } else {
            traits::with_supertraits(&self.types.traits, &bounds)
        };

        let found = candidates.iter().find_map(|t| {
            let def = self.types.traits.traits.get(t)?;
            def.method(name).map(|_| t.clone())
        });
        let Some(trait_name) = found else {
            let range = self.body.range(at);
            self.error(
                if self.types.effects.contains(owner) {
                    // **An operation is called on the binding, not on the
                    // effect.** `Env::arguments()` is the shape every generated
                    // API page invites -- it lists `arguments` under
                    // `pub effect Env` and the binding's name appears nowhere
                    // on it -- and the message here used to be
                    // "`Env` has no constructor or function named `arguments`",
                    // which is true and tells nobody what to write instead.
                    // Every other "you wrote it wrong" message in this compiler
                    // names the fix.
                    //
                    // **The label has to be the one `std` declares, not one
                    // derived from the type.** Lowercasing the effect's name
                    // gives `fsRead` for `FsRead`, and `std::fs` spells that
                    // binding `reads` -- so a newcomer who followed this
                    // message wrote `with { fsRead: FsRead::real() }` and then
                    // found `read_text` would not accept it. The label is
                    // chosen by the callee and `reference/capabilities.md`
                    // calls it "effectively part of `std`'s public API", so
                    // guessing it is guessing at somebody else's API.
                    // `label_for` reads it off a real signature and only falls
                    // back to the lowercased name when nothing in scope
                    // requires this effect.
                    let label = self.label_for(owner);
                    format!(
                        "`{owner}` is an effect, and `{name}` is reached through the \
                         binding that supplies it rather than through the type: write \
                         `{label}.{name}(..)` inside a \
                         `with {{ {label}: {owner}::real() }}`, or take \
                         `with {{ {label}: {owner} }}` in this function's signature"
                    )
                } else if self.types.adts.contains_key(owner) {
                    // `Fruit::Red` where `Red` is `Color`'s is the common way
                    // to get here, and naming the type that does have it is
                    // the whole of the fix.
                    match self.types.variants.iter().find(|v| v.name == name) {
                        Some(elsewhere) => format!(
                            "`{owner}` has no `{name}`; `{}::{name}` is `{}`'s",
                            elsewhere.type_name, elsewhere.type_name
                        ),
                        None => format!(
                            "`{owner}` has no constructor or function named `{name}`"
                        ),
                    }
                } else if bounds.is_empty() && self.names_a_type(owner) {
                    // A type asked for a function it has not got. Saying it
                    // "is not a trait" answers a question the caller did not
                    // ask -- and for a builtin it is the only thing they were
                    // told.
                    format!("`{owner}` has no function named `{name}`")
                } else if bounds.is_empty() {
                    format!("`{owner}` is not a trait with a function named `{name}`")
                } else {
                    format!(
                        "no function `{name}` on `{owner}`, whose bounds are `{}`",
                        bounds.join("` + `")
                    )
                },
                range,
            );
            return Type::Unknown;
        };

        let key = format!("{trait_name}::{name}");
        let Some(signature) = self.types.signatures.get(key.as_str()).cloned() else {
            return Type::Unknown;
        };
        let (ty, type_args) =
            self.unifier.instantiate_with(&signature.generics, &signature.as_fn());

        // A type parameter names itself as `Self`; a trait leaves it open for
        // the surrounding expression to decide.
        if !bounds.is_empty() {
            if let Some(chosen) = type_args.first() {
                let _ = self.unifier.unify(chosen, &Type::Param(owner.to_string()));
            }
        }
        self.instantiations.insert(at, (key, type_args));
        ty
    }

    pub(super) fn type_of_resolution(&mut self, at: ExprId, resolution: &khora_hir::Resolution) -> Type {
        match resolution {
            khora_hir::Resolution::TraitItem { owner, name } => {
                let (owner, name) = (owner.clone(), name.clone());
                self.type_of_trait_item(at, &owner, &name)
            }
            khora_hir::Resolution::Item { name, .. } => {
                self.refuse_guarded_as_a_value(at);
                // Each mention gets its own copy of the signature, so two calls
                // to the same generic function do not constrain each other.
                match self.types.signatures.get(name).cloned() {
                    Some(sig) => {
                        let (ty, args) =
                            self.unifier.instantiate_with(&sig.generics, &sig.as_fn());
                        self.instantiations.insert(at, (name.clone(), args));
                        ty
                    }
                    None => Type::Unknown,
                }
            }
            khora_hir::Resolution::Variant { module, type_name, name } => {
                // A nullary constructor is a value; one with a payload is
                // reached through a call, handled in `infer_call`.
                match self.types.variant_of(Some(module), type_name, name).map(|v| v.home.clone()) {
                    Some(home) => self.instantiate_declared(home.as_ref(), type_name).0,
                    None => Type::Unknown,
                }
            }
            khora_hir::Resolution::Unsupported(_) => Type::Unknown,
        }
    }
}

/// The functions of `std::core` whose rules are checked where they are
/// called: see [`Checker::guarded_item`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Guarded {
    Contain,
    ContainWith,
    ContainRun,
}

impl Guarded {
    fn name(self) -> &'static str {
        match self {
            Guarded::Contain => "contain",
            Guarded::ContainWith => "contain_with",
            Guarded::ContainRun => "contain_run",
        }
    }
}

/// The label a requires-row gives to a field of this effect's type.
///
/// A capability row is `{ reads: FsRead | 'e }` -- the label on the left is the
/// binding name the callee chose, and the head of the type on the right is the
/// effect. Matching on the head rather than on equality means a parameterized
/// effect still answers.
fn label_in_row(row: &Type, effect: &str) -> Option<String> {
    let Type::Row { fields, .. } = row else {
        return None;
    };
    fields.iter().find_map(|(label, ty)| {
        (traits::head_of(ty).as_deref() == Some(effect)).then(|| label.clone())
    })
}

/// A capability's conventional binding label: the effect's name, lowercased.
///
/// Only for a suggestion, so being wrong about an unusual spelling costs a
/// slightly-off example rather than a wrong compile. `Env` gives `env`,
/// `HttpClient` gives `httpClient` -- which nobody writes, so the first letter
/// is all that is touched and the rest is left as the author wrote it.
///
/// **Prefer [`Check::label_for`], which asks the signatures first.** This is
/// the fallback for an effect nothing in scope requires, where there is no
/// declared label to read.
fn lowercase_start(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Whether a receiver mismatch is a name that never resolved meeting the
/// declaration it was meant to name: the same spelling, one side with no home.
///
/// Narrower than "the type mentions an unresolved name", on purpose: a file
/// with no `module` line declares homeless types of its own, and a genuine
/// mismatch between two of them must still be reported.
fn is_an_unimported_name(mismatch: &crate::unify::Mismatch) -> bool {
    match mismatch {
        crate::unify::Mismatch::Types { expected, found } => {
            crate::unify::unresolved_against_resolved(expected, found).is_some()
        }
        _ => false,
    }
}

/// The one way to give each of `args` arguments a parameter of its own, in
/// order, with every pair fitting; `None` when there is no way or several.
fn only_placement(
    args: usize,
    params: usize,
    fits: &dyn Fn(usize, usize) -> bool,
) -> Option<Vec<usize>> {
    /// Extends `so_far` every way it can be, stopping at a second answer.
    fn place(
        so_far: &mut Vec<usize>,
        (args, params): (usize, usize),
        fits: &dyn Fn(usize, usize) -> bool,
        found: &mut Vec<Vec<usize>>,
    ) {
        let arg = so_far.len();
        if arg == args {
            found.push(so_far.clone());
            return;
        }
        let first = so_far.last().map_or(0, |last| last + 1);
        // The arguments after this one need a parameter each.
        for param in first..=params - (args - arg) {
            if found.len() < 2 && fits(arg, param) {
                so_far.push(param);
                place(so_far, (args, params), fits, found);
                so_far.pop();
            }
        }
    }
    let mut found = Vec::new();
    place(&mut Vec::new(), (args, params), fits, &mut found);
    if found.len() == 1 { found.pop() } else { None }
}
