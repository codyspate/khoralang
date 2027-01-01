//! Inferring an expression's type, one form at a time.
//!
//! `infer` memoizes and `infer_uncached` does the work, so every arm below can
//! recurse freely without the cost showing up quadratically. What is *not* here
//! is calls — they are big enough and different enough to be `calls`, and rows
//! travel with them.

use super::*;

impl<'a> Checker<'a> {
    pub(super) fn infer(&mut self, id: ExprId) -> Type {
        let ty = self.infer_uncached(id);
        self.exprs.insert(id, ty.clone());
        ty
    }

    pub(super) fn infer_uncached(&mut self, id: ExprId) -> Type {
        let range = self.body.range(id);
        let hint = self.hint.take();
        match self.body.expr(id).clone() {
            Expr::Missing | Expr::Unresolved(_) => Type::Unknown,
            Expr::Unit => Type::Unit,
            Expr::Literal(lit) => match lit {
                // An integer literal is an `Int` unless something is asking
                // for a narrower one, in which case it is that — and has to
                // fit it. There is no widening anywhere else in the language,
                // so this is the only way to write a `U8` that is not a
                // conversion, and without it every byte in a table would be
                // `Int::to_u8(65)`.
                Literal::Int(text) => match hint {
                    Some(Type::Fixed(kind)) => {
                        self.check_literal_fits(&text, kind, range);
                        Type::Fixed(kind)
                    }
                    // **A literal too wide for an `Int` is caught here now.**
                    // `check_literal_fits` says "the `Int` path reports its own
                    // version of this" and there was no such path: a bare
                    // literal of twenty-three digits type-checked, and the
                    // code generator refused it at `khora build` with a
                    // message no editor could show.
                    _ => {
                        self.check_int_literal(&text, range);
                        Type::Int
                    }
                },
                Literal::Float(_) => Type::Float,
                Literal::Str(_) => Type::Str,
                Literal::Char(_) => Type::Char,
                Literal::Bool(_) => Type::Bool,
            },
            Expr::Local(local) => {
                self.note_capture_use(local, range);
                self.locals.get(&local).cloned().unwrap_or(Type::Unknown)
            }
            Expr::Path(resolution) => self.type_of_resolution(id, &resolution),
            Expr::Field { base, name } => self.infer_field(base, &name, range, "read"),
            Expr::Unary { op, operand } => match op {
                UnOp::Neg => self.infer_negation(id, operand, hint, range),
                UnOp::Not => self.expect(operand, &Type::Bool, "`!`"),
            },
            Expr::Binary { op, lhs, rhs } => self.infer_binary(id, op, lhs, rhs, hint),
            Expr::Assign { target, value } => {
                // Only the outermost projection is the write: `a.b.c = x`
                // reads `a.b` and assigns `c`, and a private `b` is refused
                // as a read.
                let target_ty = match self.body.expr(target).clone() {
                    Expr::Field { base, name } => {
                        let at = self.body.range(target);
                        let ty = self.infer_field(base, &name, at, "assign to");
                        self.exprs.insert(target, ty.clone());
                        ty
                    }
                    _ => self.infer(target),
                };
                self.check_writable(target, range);
                self.expect(value, &target_ty, "this assignment");
                Type::Unit
            }
            Expr::Call { callee, args } => self.infer_call(callee, &args, hint, range),
            Expr::Block { stmts, tail } => {
                // A `with` block lowered to an ordinary one, and its labels
                // are supplied to what comes after each is bound: the rest of
                // its bindings, then the body.
                let supplied = self.body.installs.get(&id).cloned().unwrap_or_default();
                let depth = self.installed.len();
                self.hint = hint;
                let ty = self.infer_block(&stmts, tail, &supplied);
                self.installed.truncate(depth);
                ty
            }
            Expr::If { condition, then_branch, else_branch } => {
                self.expect(condition, &Type::Bool, "an `if` condition");
                self.hint = hint.clone();
                let then_ty = self.infer(then_branch);
                match else_branch {
                    Some(else_id) => {
                        self.hint = hint;
                        let else_ty = self.infer(else_id);
                        if !self.require(&then_ty, &else_ty, "`if` branches disagree", range) {
                            self.blame_lost_value(then_branch, &else_ty, &then_ty);
                            self.blame_lost_value(else_id, &then_ty, &else_ty);
                            return Type::Unknown;
                        }
                        if matches!(then_ty, Type::Never) { else_ty } else { then_ty }
                    }
                    // Without an `else`, the branch is only well typed if it
                    // produces nothing — the same rule `match` follows.
                    None => {
                        let fits = self.require(
                            &Type::Unit,
                            &then_ty,
                            "an `if` without `else` must produce `()`",
                            range,
                        );
                        if fits {
                            return Type::Unit;
                        }
                        let advice = if self.body.element_ifs.contains(&id) {
                            "; inside `[..]`, an element that is only sometimes there is \
                             written `if c => x`"
                        } else {
                            ". Add an `else` that gives a value too, or end the branch with \
                             `;` to drop this one"
                        };
                        if let Some(said) = self.errors.last_mut() {
                            said.message.push_str(advice);
                        }
                        // Not `()`: whatever wanted a value here would then
                        // report the same missing `else` in other words.
                        Type::Unknown
                    }
                }
            }
            Expr::While { condition, body } => {
                self.expect(condition, &Type::Bool, "a `while` condition");
                self.infer(body);
                Type::Unit
            }
            Expr::Loop { body } => {
                // A `loop` yields whatever its `break`s carry. Left as
                // `Unknown` through phase 2 rather than guessed — which was
                // fine until `Unknown` stopped being allowed to mean "not
                // worked out", because `Unknown` unifies with everything and so
                // `let n: Bool = loop { break 1 };` was accepted.
                let answer = self.unifier.fresh();
                self.loops.push((answer.clone(), false, false));
                self.infer(body);
                let (answer, carried, broke) = self.loops.pop().expect("just pushed");
                match (carried, broke) {
                    // What the `break`s carry.
                    (true, _) => answer,
                    // A `break` with no value: the loop ends and produces
                    // nothing.
                    (false, true) => Type::Unit,
                    // **No way out, so no value.** `Never` discharges any type,
                    // which is what lets a `loop` be the whole body of a
                    // function that returns something and never returns.
                    (false, false) => Type::Never,
                }
            }
            Expr::Break(value) => {
                // **Recorded whether or not it carries anything.** A bare
                // `break` is still a way out, and a loop that has one finishes
                // -- which is the difference between `()` and `Never`.
                //
                // A `break` outside a loop is reported by HIR lowering, which
                // knows the nesting; nothing to add here.
                if let Some(last) = self.loops.last_mut() {
                    last.2 = true;
                }
                if let Some(v) = value {
                    let carried = self.infer(v);
                    if let Some((answer, _, _)) = self.loops.last().cloned() {
                        self.require(&answer, &carried, "`break` values disagree", range);
                        if let Some(last) = self.loops.last_mut() {
                            last.1 = true;
                        }
                    }
                }
                Type::Never
            }
            Expr::Continue => Type::Never,
            // **A `${..}` hole, shown.** The desugaring wrote this; nobody
            // spells it. `Show` is resolved against the value's type rather
            // than through the names in scope, because interpolating something
            // should not require importing the trait that prints it -- see
            // `khora_hir::body::Expr::Shown`.
            Expr::Shown(value) => self.shown(id, value, range),
            // **What a `for` walks.** Its operand, or a cursor over it, by the
            // operand's type -- see `khora_hir::body::Expr::Walked`.
            Expr::Walked(value) => self.walked(id, value, range),
            Expr::Return(value) => {
                // **A `return` inside a lambda leaves the lambda.** Lowering
                // and code generation have always treated it so; the checker
                // compared it with the enclosing *function*'s return type, so
                // a closure that returned early from a body whose type was not
                // the function's was refused for disagreeing with a signature
                // it never answered to.
                let expected = match self.lambdas.last() {
                    Some(Type::Fn { ret, .. }) => (**ret).clone(),
                    _ => self.signature.ret.clone(),
                };
                match value {
                    Some(v) => {
                        self.expect(v, &expected, "this `return`");
                    }
                    None => {
                        if self.unifier.unify(&expected, &Type::Unit).is_err() {
                            self.error(
                                format!("this function returns `{expected}`, so `return` needs a value"),
                                range,
                            );
                        }
                    }
                }
                Type::Never
            }
            Expr::Tuple(items) => {
                let types: Vec<Type> = items.iter().map(|i| self.infer(*i)).collect();
                if types.is_empty() { Type::Unit } else { Type::Tuple(types) }
            }
            Expr::Match { scrutinee, arms } => {
                self.hint = hint;
                self.infer_match(scrutinee, &arms, range)
            }
            Expr::Record { owner, fields, base } => {
                self.infer_record(owner, &fields, base, hint, range)
            }

            // `raise e` leaves the function, so it stands wherever an
            // expression can and its type constrains nothing.
            Expr::Raise(error) => {
                let ty = self.infer(error);
                let ty = self.unifier.zonk(&ty);
                // **Only a declared type can be raised, and this used to be
                // the code generator's rule alone.** `raises String` passed
                // `khora check` and every editor, and failed at `khora build`
                // with a message nobody working in a file could see -- because
                // the LSP publishes what the parser, the checker and the lints
                // say, and the rule lived below all three.
                //
                // A rule the editor cannot show is a rule somebody meets at
                // the end of the loop rather than while writing the line, so
                // it belongs here and the backend keeps its copy as an
                // assertion about what reaches it.
                //
                // `Param` is allowed: a generic `raises E` is settled by the
                // caller, and monomorphization hands the backend the concrete
                // type. A variable or an unknown is not yet decided, and
                // guessing at one is how a checker invents an error about a
                // program that has none.
                if !matches!(
                    ty,
                    Type::Unknown | Type::Var(_) | Type::Adt { .. } | Type::Param(_) | Type::Never
                ) {
                    self.error(
                        format!(
                            "`{ty}` is not an error type, so it cannot be raised: \
                             an error type is one a `type` declaration names"
                        ),
                        range,
                    );
                }
                if let Some(row) = crate::raised_row(&ty) {
                    // **Raising a failure value sends on what it holds**, as
                    // whichever type that was: the demand is the row in its
                    // type, tail and all, not an entry labeled `Raised`.
                    self.raised_raises.insert(range);
                    self.demanded.push(Demand {
                        fallible: false,
                        clause: Clause::Raises,
                        row: row.clone(),
                        range,
                        callee: "raise".to_string(),
                        site: None,
                    });
                } else if !matches!(ty, Type::Unknown | Type::Var(_)) {
                    self.demanded.push(Demand {
                        // A `raise` is the mark: there is no call to write `!`
                        // on, and `site: None` already says the check does not
                        // apply here.
                        fallible: false,
                        clause: Clause::Raises,
                        row: Type::row(vec![(label_of(&ty), ty)], None),
                        range,
                        callee: "raise".to_string(),
                        site: None,
                    });
                } else if matches!(ty, Type::Var(_)) {
                    // **Not yet known is not nothing.** A demand whose row
                    // is only a variable is carried like any other -- through
                    // the `catch`es around it, into a closure's row -- and
                    // `settle_raises` solves the variable to what is left of
                    // the raise once its type is known.
                    let tail = self.unifier.fresh();
                    self.pending_raises.push(PendingRaise {
                        ty: ty.clone(),
                        tail: tail.clone(),
                        range,
                        depth: self.lambdas.len(),
                        handlers: Vec::new(),
                    });
                    self.demanded.push(Demand {
                        fallible: false,
                        clause: Clause::Raises,
                        row: Type::row(Vec::new(), Some(tail)),
                        range,
                        callee: "raise".to_string(),
                        site: None,
                    });
                }
                Type::Never
            }

            // `f()!` is the identity on types. What it does is mark, and the
            // mark is what excuses the call from needing one.
            Expr::Try(inner) => {
                // A demand is recorded against the *callee*, since that is
                // what carries the signature, so the mark has to reach it too:
                // `f()!` marks the call and the `f` inside it.
                self.marked.push(inner);
                if let Expr::Call { callee, .. } = self.body.expr(inner) {
                    self.marked.push(*callee);
                }
                let ty = self.infer(inner);
                let unused = match self.body.expr(inner) {
                    Expr::Call { callee, .. } => {
                        self.raises_nothing.contains(callee)
                            || matches!(self.body.expr(*callee), Expr::Path(khora_hir::Resolution::Variant { .. }))
                    }
                    // Already reported, and what it would raise is unknown.
                    Expr::Missing | Expr::Unresolved(_) => false,
                    // The mark is for a call. A call inside a block, an `if` or
                    // an operand needs its own, and is refused without it.
                    _ => true,
                };
                if unused && !matches!(ty, Type::Unknown) {
                    self.unused_marks.insert(id);
                }
                ty
            }
            Expr::Catch { inner, arms } => self.infer_catch(inner, &arms, range),
            Expr::Lambda { evidence, params, param_types, body, .. } => {
                // Taken first, so a closure nested inside this one's body is
                // not credited to the same call.
                let passed_to = self.closure_for.take();
                // A parameter with no annotation gets a variable, so its type
                // is settled by how the lambda is used: `map(xs, (x) => x + 1)`
                // learns `x: Int` from `map`'s signature.
                //
                // **And one with an annotation gets the annotation**, which
                // reads as too obvious to write down and is not: a lambda in a
                // `let`, with no call yet to hint from, has its annotation as
                // the only source of truth, and dropping it in lowering means
                // `fn (s: String) => s + "b"` is checked as though `String` had
                // never been said.
                let types: Vec<Type> = params
                    .iter()
                    .enumerate()
                    .map(|(i, _)| match param_types.get(i).and_then(|t| t.as_ref()) {
                        Some(written) => {
                            type_of_ref(written, &self.signature.generics, &self.types.homes)
                        }
                        None => self.unifier.fresh(),
                    })
                    .collect();
                let result = self.unifier.fresh();

                // **Solved from the expected type before the patterns are
                // bound, and long before the body is inferred.** `expect`
                // already knows what this argument has to be; using it only in
                // the `require` at the end is too late for anything inside.
                //
                // Without it, a `match` in the body destructures a parameter
                // whose type is still a variable, `bind_pattern` cannot take
                // that apart, and the binding and every field read off it get
                // `Unknown` — silently, because an unsolved owner is exactly
                // the case a field read declines to complain about. The failure
                // surfaces in the `Unknown` audit at the end, blaming a line
                // with nothing wrong with it.
                //
                // Silent unification, for the reason `hint_at` is: a hint that
                // does not fit is not itself the error, and the `require` below
                // reports it against the right range.
                if let Some(Type::Fn { params: wanted, ret: wanted_ret, .. }) =
                    hint.as_ref().map(|h| self.unifier.shallow(h))
                {
                    for (mine, theirs) in types.iter().zip(&wanted) {
                        let _ = self.unifier.unify(mine, theirs);
                    }
                    let _ = self.unifier.unify(&result, &wanted_ret);
                }

                for (pat, ty) in params.iter().zip(&types) {
                    self.bind_pattern(*pat, ty);
                }

                // **A capability the body named and could not resolve.**
                //
                // Lowering bound it rather than reporting it, because only
                // this point knows what the lambda is *expected* to require:
                // `bounded_nursery`'s parameter says `with { 'ef | nursery:
                // Nursery }`, so a body that writes `nursery.adopt(f)` is
                // naming that label and nothing else could have been meant.
                //
                // A label the expected row does not name is the typo lowering
                // deferred, and gets the message lowering would have given.
                // Nothing is lost by having moved it; `capability-passing.md`
                // §"The limit" declined this on the grounds that the message
                // would disappear, and it does not.
                let expected_row = hint
                    .as_ref()
                    .map(|h| self.unifier.shallow(h))
                    .and_then(|h| match h {
                        Type::Fn { requires, .. } => Some(self.unifier.zonk(&requires)),
                        _ => None,
                    });
                let offered: Vec<(String, Type)> = match &expected_row {
                    Some(Type::Row { fields, .. }) => fields.clone(),
                    _ => Vec::new(),
                };
                let mut required: Vec<(String, Type)> = Vec::new();
                for (label, pat) in &evidence {
                    match offered.iter().find(|(l, _)| l == label) {
                        Some((_, ty)) => {
                            self.bind_pattern(*pat, ty);
                            if !required.iter().any(|(l, _)| l == label) {
                                required.push((label.clone(), ty.clone()));
                            }
                        }
                        None => {
                            // A label the `with` this closure is part of a
                            // value for binds after it is that, whatever is
                            // spelled near it. Otherwise a close name in reach
                            // is what was meant: say so, and do not offer it
                            // as a capability.
                            // And a label the callee hands this closure is a
                            // capability by itself, so a name close to one is
                            // not asked about any further.
                            let handed =
                                khora_hir::did_you_mean(label, offered.iter().map(|(l, _)| l.as_str()));
                            let message = match (self.body.bound_later(*pat), handed, self.body.near_name(*pat)) {
                                (Some(binding), _, _) => {
                                    khora_hir::bound_later(binding, std::slice::from_ref(label))
                                }
                                (None, Some(handed), _) => {
                                    format!("cannot find `{label}` in this scope; did you mean `{handed}`?")
                                }
                                (None, None, near) => {
                                    // Index first: `missing_labels` points into
                                    // `errors`, and nothing removes an error
                                    // that was there before this one.
                                    self.missing_labels.push((label.clone(), *pat, self.errors.len()));
                                    match near.or(self.body.near_constant(*pat)) {
                                        Some(near) => format!(
                                            "cannot find `{label}` in this scope; did you mean `{near}`?"
                                        ),
                                        None => format!("cannot find `{label}` in this scope"),
                                    }
                                }
                            };
                            self.error(message, self.body.pat_range(*pat));
                            self.bind_pattern(*pat, &Type::Unknown);
                        }
                    }
                }

                // The whole type exists before the body is checked, because a
                // recursive closure mentions itself inside it. The result is a
                // variable the body then solves, and so is the error row.
                let raises = self.unifier.fresh();
                let requires = self.unifier.fresh();
                let whole = Type::Fn {
                    params: types,
                    ret: Box::new(result.clone()),
                    // A variable, solved below by what the body turned out to
                    // need and could not reach. Usually that is nothing: a
                    // capability in scope is *captured*, because a `with` block
                    // is a block of `let`s and a closure captures the bindings
                    // it reads. What is left over is a capability that does not
                    // exist yet where the lambda is written, which is the whole
                    // of `docs/design/capability-passing.md`.
                    requires: Box::new(requires.clone()),
                    raises: Box::new(raises.clone()),
                };
                self.lambdas.push(whole.clone());
                let handed = offered.iter().map(|(label, _)| label.clone()).collect();
                self.enclosing_lambdas.push((id, handed, Vec::new()));

                let before = self.demanded.len();
                // **The body is checked against what the lambda returns.**
                // `result` has already been unified with the expected return
                // type above, so a record literal in tail position knows which
                // record it is rather than having to be found by its labels —
                // which is how `Shared::modify`'s closure could write a
                // `Changed` without importing the name.
                self.hint = Some(result.clone());
                // A `catch` around the closure is not around its body: the body
                // is emitted as a function of its own, with no handler on its
                // stack.
                let catching = std::mem::take(&mut self.catching);
                let ret = self.infer(body);
                self.catching = catching;
                let needs = self.absorb_requires(before);
                // The labels the body *named* go in alongside the ones its
                // calls asked for. Sorted with them, because code generation
                // appends a parameter per label in this order and only one
                // side should be deciding it.
                let needs = match needs {
                    Type::Row { mut fields, tail } => {
                        for (label, ty) in required {
                            if !fields.iter().any(|(l, _)| *l == label) {
                                fields.push((label, ty));
                            }
                        }
                        Type::row(fields, tail.map(|t| *t))
                    }
                    other => other,
                };
                // **Left open, for the reason the error row below is.** A
                // closed row here cannot absorb a label the caller offers and
                // the body does not want, so `nursery(fn () => 1)` was refused
                // with ``nursery: Nursery is required here but not provided``
                // -- about a nursery that was being provided. Every parameter
                // written `with { 'ef | cap: Cap }` had the same effect: the
                // capability was not offered to the callback, it was demanded
                // of it.
                let needs = match needs {
                    Type::Row { fields, tail: None } => {
                        let rest = self.unifier.fresh();
                        self.open_requires.push(rest.clone());
                        Type::row(fields, Some(rest))
                    }
                    already_open => already_open,
                };
                let _ = self.unifier.unify(&requires, &needs);
                let mine = self.absorb_raises(before);
                // Left open, because what the body raises is a lower bound
                // rather than the answer — see `open_raises`. A closed row here
                // is what made a mock that cannot fail unusable as an operation
                // declared to fail.
                let mine = match mine {
                    Type::Row { fields, tail: None } => {
                        let rest = self.unifier.fresh();
                        self.open_raises.push(rest.clone());
                        Type::row(fields, Some(rest))
                    }
                    already_open => already_open,
                };
                let _ = self.unifier.unify(&raises, &mine);

                if let Some((_, _, found)) = self.enclosing_lambdas.pop() {
                    self.lambda_captures.insert(id, found);
                }
                self.lambdas.pop();

                // **Said as the callee's demand, at the body.** The plain
                // "this closure's body: expected `()`, found `String`" was
                // right, but pointed at the whole closure and named nobody.
                // When the closure is an argument the reader needs whose rule
                // it is, the part they can change, and -- for a closure that
                // must return `()` -- how to throw a value away.
                match &passed_to {
                    None => {
                        self.require(&result, &ret, "this closure's body", range);
                    }
                    Some(callee) => {
                        let context = format!("what the closure passed to `{callee}` returns");
                        let at = self.body.range(body);
                        if !self.require(&result, &ret, &context, at)
                            && matches!(self.unifier.zonk(&result), Type::Unit)
                        {
                            if let Some(said) = self.errors.last_mut() {
                                said.message.push_str(
                                    "; to call something for its effect and drop its value, \
                                     write the body as a block: `fn () => { let _ = ..; }`",
                                );
                            }
                        }
                    }
                }
                whole
            }
            // Inside its own body, a closure's name is the closure.
            Expr::LambdaSelf => {
                self.lambdas.last().cloned().unwrap_or(Type::Unknown)
            }
        }
    }

    /// `-x`, over any number.
    ///
    /// The type is whatever is being negated rather than always `Int`, so
    /// `-1.5` is a `Float` and `-b` on a `U8` is refused for the better reason.
    ///
    /// And a negated *literal* is one number rather than a negation applied to
    /// another: `-128` is an `I8` even though `128` is not, and there is no
    /// other way to write that type's smallest value. The same holds for
    /// `Int`: the digits of `-9223372036854775808` are one past `Int::MAX`,
    /// in either base, and only the whole is an `Int`. The code generator
    /// emits the folded constant rather than negating it at run time.
    pub(super) fn infer_negation(
        &mut self,
        negation_site: ExprId,
        operand: ExprId,
        hint: Option<Type>,
        range: TextRange,
    ) -> Type {
        if let Expr::Literal(Literal::Int(text)) = self.body.expr(operand).clone() {
            let negated = format!("-{text}");
            let ty = match hint {
                Some(Type::Fixed(kind)) => {
                    self.check_literal_fits(&negated, kind, range);
                    Type::Fixed(kind)
                }
                // Whatever else was hinted, an integer literal with no
                // fixed width is an `Int`, as it is unnegated; a hint it
                // cannot meet is reported where the hint came from.
                _ => {
                    self.check_int_literal(&negated, range);
                    Type::Int
                }
            };
            self.exprs.insert(operand, ty.clone());
            return ty;
        }

        self.hint = hint;
        let inner = self.infer(operand);
        let inner = self.unifier.zonk(&inner);
        // `-amount` is `Decimal::negate(amount)`: see `decimal_arithmetic`.
        if is_std_decimal(&inner) {
            self.decimal_method(negation_site, "negate");
            return inner;
        }
        // An unsolved variable becomes `Int`, which is what a bare `-x` in a
        // generic position has always meant.
        let expected = match inner {
            Type::Float => Type::Float,
            Type::Fixed(kind) => Type::Fixed(kind),
            _ => Type::Int,
        };
        self.require(&expected, &inner, "negation", self.body.range(operand));
        expected
    }

    pub(super) fn infer_binary(
        &mut self,
        site: ExprId,
        op: BinOp,
        lhs: ExprId,
        rhs: ExprId,
        hint: Option<Type>,
    ) -> Type {
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                // The left operand decides which arithmetic this is, so the
                // hint goes to it and to nothing else: `let b: U8 = 1 + 2`
                // needs the `1` to know, and once it does the `2` is told by
                // the `expect` below rather than by guessing again.
                if matches!(hint, Some(Type::Fixed(_))) {
                    self.hint = hint;
                }
                // **Zonk before asking what the left operand is.** `infer`
                // hands back whatever variable the operand was given, and
                // inside a closure a `String` parameter *is* a variable bound
                // to `Str` rather than `Str` itself — so the raw type answers
                // "not a string" for every concatenation that is not two
                // literals, and the arithmetic branch below then reports
                // `expected Int, found String`.
                let lhs_range = self.body.range(lhs);
                let left = self.infer(lhs);
                let left = self.unifier.zonk(&left);
                // `+` is also string concatenation, which the reference
                // program relies on.
                if op == BinOp::Add && matches!(left, Type::Str) {
                    self.expect(rhs, &Type::Str, "string concatenation");
                    return Type::Str;
                }
                if is_std_decimal(&left) {
                    let right = self.infer(rhs);
                    return self.decimal_arithmetic(site, op, rhs, right, &left);
                }
                // **The left operand decides only when it knows something.**
                // Where it is still a variable — an unannotated closure
                // parameter whose call site comes later — the right operand is
                // the only evidence there is. A `String` there can only be
                // concatenation, since no `Int + String` exists to be ambiguous
                // with; a `Decimal`, a `Float` or a sized integer can only be
                // that arithmetic, since none mixes with another. Defaulting
                // to `Int` instead blamed the right operand for a line with
                // nothing wrong in it: `fn x => x + 1.5d` was "expected `Int`,
                // found `Decimal`". A right operand that is a variable too, or
                // an `Int`, leaves the default as it was: `fn x => x + 1` is
                // an `Int` function.
                // An operand nothing is known about, because of a name that did
                // not resolve, decides nothing: taken for an `Int`, it made the
                // `String` a function returns a second error about the first.
                if matches!(left, Type::Unknown) && self.has_a_reported_hole(lhs) {
                    let right = self.infer(rhs);
                    return self.unifier.zonk(&right);
                }
                if matches!(left, Type::Var(_)) {
                    let right = self.infer(rhs);
                    let right = self.unifier.zonk(&right);
                    if op == BinOp::Add && matches!(right, Type::Str) {
                        self.require(&Type::Str, &left, "string concatenation", lhs_range);
                        return Type::Str;
                    }
                    if is_std_decimal(&right) {
                        self.require(&right, &left, "`Decimal` arithmetic", lhs_range);
                        return self.decimal_arithmetic(site, op, rhs, right.clone(), &right);
                    }
                    // Inferred once and reused: the arithmetic below requires
                    // rather than expects, so `rhs` is not visited twice.
                    let expected = match (self.unifier.zonk(&left), &right) {
                        (Type::Float, _) | (_, Type::Float) => Type::Float,
                        (Type::Fixed(kind), _) => Type::Fixed(kind),
                        (_, Type::Fixed(kind)) => Type::Fixed(*kind),
                        _ => Type::Int,
                    };
                    self.require(&expected, &left, "arithmetic", lhs_range);
                    self.require(&expected, &right, "arithmetic", self.body.range(rhs));
                    return expected;
                }
                // Arithmetic is over `Int` or over `Float`, and the left
                // operand says which. No mixing and no promotion: `1 + 2.0` is
                // an error rather than a silent conversion, which is what Go
                // and Rust both do and what stops a rounding surprise from
                // being invisible.
                let expected = match left {
                    Type::Float => Type::Float,
                    Type::Fixed(kind) => Type::Fixed(kind),
                    _ => Type::Int,
                };
                self.require(&expected, &left, "arithmetic", lhs_range);
                let right = self.expect(rhs, &expected, "arithmetic");
                // `1 + price`: the left operand chose `Int` arithmetic and the
                // mismatch above says so, but not how to get the `Decimal`
                // sum that was meant.
                if is_std_decimal(&self.unifier.zonk(&right)) {
                    if let Some(said) = self.errors.last_mut() {
                        said.message.push_str(
                            "; to mix a whole number into `Decimal` arithmetic, make it one \
                             with `Decimal::of_int(n)`",
                        );
                    }
                }
                expected
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => {
                let left = self.infer(lhs);
                self.expect(rhs, &left, "this comparison");
                let zonked = self.unifier.zonk(&left);
                let asks = match op {
                    BinOp::Eq | BinOp::Ne => needs_an_eq_impl(&zonked),
                    _ => needs_an_ord_impl(&zonked),
                };
                if asks {
                    let range = self.body.range(site);
                    let written = match op {
                        BinOp::Eq => "==",
                        BinOp::Ne => "!=",
                        BinOp::Lt => "<",
                        BinOp::Gt => ">",
                        BinOp::Le => "<=",
                        _ => ">=",
                    };
                    match op {
                        BinOp::Eq | BinOp::Ne => {
                            self.require_comparison(site, "Eq", "eq", written, &zonked, range)
                        }
                        // Ordering is `Ord::cmp`, for the same reason equality
                        // is `Eq::eq`: what "less than" means for a type is the
                        // type's answer, and `Ord: Eq` is the trait saying the
                        // two have to agree.
                        _ => self.require_comparison(site, "Ord", "cmp", written, &zonked, range),
                    }
                }
                Type::Bool
            }
            BinOp::And | BinOp::Or => {
                self.expect(lhs, &Type::Bool, "a logical operator");
                self.expect(rhs, &Type::Bool, "a logical operator");
                Type::Bool
            }
        }
    }

    /// `a + b`, `a - b` and `a * b` on `Decimal`, and the refusal of `/` and
    /// `%`.
    ///
    /// **Special-cased to the methods, not a trait per operator.** A sum and
    /// a product of amounts were `Decimal::add(Decimal::mul(price, count),
    /// shipping)`, and an operator spelled the same thing in a third of the
    /// text with no way to write it wrongly: the operator *is* the method,
    /// recorded at the operator as the instantiation a written
    /// `Decimal::add(a, b)` records at its path, so monomorphization emits it
    /// and the code generator calls it. Same answer, same scale, same trap.
    ///
    /// What it costs: `Decimal` is the one library type an operator knows by
    /// name, which a general `Add` trait would not need. That trait is a
    /// language change with its own questions -- what `Int + Decimal` means,
    /// what a generic `T: Add` costs in a monomorphizing compiler -- and one
    /// type did not justify answering them.
    ///
    /// `/` is refused: a quotient usually has no exact decimal form, so it
    /// needs a scale and a rounding, which an operator has nowhere to write.
    fn decimal_arithmetic(
        &mut self,
        site: ExprId,
        op: BinOp,
        rhs: ExprId,
        right: Type,
        decimal: &Type,
    ) -> Type {
        let method = match op {
            BinOp::Add => "add",
            BinOp::Sub => "sub",
            BinOp::Mul => "mul",
            BinOp::Div | BinOp::Rem => {
                let written = if op == BinOp::Div { "/" } else { "%" };
                self.error(
                    format!(
                        "`{written}` is not defined on `Decimal`: a quotient usually has no exact \
                         decimal form, so it needs the scale to answer at and a rounding for \
                         what is left over. Write `Decimal::divide(a, b, scale, rounding)`, \
                         which answers `None` for a zero divisor"
                    ),
                    self.body.range(site),
                );
                return decimal.clone();
            }
            // Not arithmetic: `infer_binary` sends only the five above here.
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::And | BinOp::Or => {
                unreachable!("`decimal_arithmetic` is called for arithmetic operators")
            }
        };
        let right = self.unifier.zonk(&right);
        if !matches!(right, Type::Unknown) && self.unifier.unify(decimal, &right).is_err() {
            let right = self.unifier.zonk(&right);
            self.error(
                format!(
                    "`Decimal` arithmetic takes two `Decimal`s: found `{right}`. Make a whole \
                     number one with `Decimal::of_int(n)`, or write the literal with a `d`, \
                     as `2d` or `0.5d`"
                ),
                self.body.range(rhs),
            );
        }
        self.decimal_method(site, method);
        decimal.clone()
    }

    /// Records `Decimal::{method}` as what the operator at `site` calls.
    ///
    /// The same key and the same instantiation a written `Decimal::add`
    /// records at its path, so nothing downstream can tell the two apart.
    fn decimal_method(&mut self, site: ExprId, method: &str) {
        let key = traits::method_key("", "Decimal", method);
        let Some(signature) = self.types.signatures.get(key.as_str()).cloned() else {
            // `std::decimal` declares all four, and `is_std_decimal` admits
            // only that module's type. Reported rather than assumed, so a
            // `std` that lost one says which.
            self.error(
                format!("`Decimal::{method}` is not declared, so the operator has nothing to call"),
                self.body.range(site),
            );
            return;
        };
        let (_, type_args) =
            self.unifier.instantiate_with(&signature.generics, &signature.as_fn());
        self.instantiations.insert(site, (key, type_args));
    }

    /// Resolves the impl that a comparison operator on this type will call.
    ///
    /// **`==` on a scalar is a machine instruction; on anything else it is
    /// `Eq::eq`, and `<` is `Ord::cmp`.** So a type decides what equality and
    /// order mean for it, in Khora, in a function a reader can go and look at.
    /// `impl Eq for Int` is written *in terms of* `==` rather than the other way
    /// round, which is what stops the rule being circular — and why `Float` can
    /// have the operators without the traits.
    ///
    /// Recorded as an instantiation, so monomorphization emits the impl and the
    /// code generator can find it, exactly as a written `a.eq(b)` would.
    /// `written` is the operator as the source spells it, for the refusal.
    pub(super) fn require_comparison(
        &mut self,
        site: ExprId,
        trait_name: &str,
        method: &str,
        written: &str,
        ty: &Type,
        range: TextRange,
    ) {
        let key = format!("{trait_name}::{method}");

        // **The operator calls `Eq::eq` or `Ord::cmp` by that name**, so in a
        // file whose `Eq` is its own it calls that trait: see
        // `operand_trait_refusal`.
        let answered = match ty {
            Type::Param(param) => self.bounds_on(param).iter().any(|b| b.name == trait_name),
            other => self.types.traits.find(trait_name, other).is_some(),
        };
        let lead = format!("`{written}` compares `{ty}`");
        if let Some(message) = self.operand_trait_refusal(trait_name, method, &lead, ty, answered)
        {
            self.error(message, range);
            return;
        }
        // Inside a generic function the operand is *rigid*, and the only
        // comparison it has is the one its bounds promise. Which impl runs is
        // decided when the function is specialized, exactly as it is for a
        // written `a.cmp(b)` on a bounded parameter.
        let available = match ty {
            Type::Param(param) => self.bounds_on(param).iter().any(|b| b.name == trait_name),
            other => self.types.traits.find(trait_name, other).is_some(),
        };
        if !available {
            // **A type that is not in scope has no impls *here*, whatever it
            // has where it was declared.** Telling the reader to write one is
            // the worst answer this compiler gives: a `Money` that derives `Eq`
            // and is merely unimported produced `Write \`impl Eq for Money\``,
            // which would have them hand-write a duplicate impl for a type
            // their module does not own. An evaluator hit exactly that and
            // called it the worst diagnostic in the toolchain, in the tone the
            // good ones had earned trust with.
            //
            // The same test `why_no_field` uses: the name is an `Adt` and
            // nothing here declares it.
            let missing = self.undeclared_adt(ty).is_some();
            let advice = match (self.under_a_second_name(ty), ty) {
                (Some((whose, instead)), _) => {
                    format!("`{whose}` is not in scope here, so nothing is known about its impls: {instead}")
                }
                (None, _) if missing => format!(
                    "`{ty}` is not in scope here, so nothing is known about its impls — add it \
                     to an `import`. If it really has none, write `impl {trait_name} for {ty}` \
                     where it is declared"
                ),
                (None, Type::Param(param)) => format!("Add the bound, as `{param}: {trait_name}`"),
                (None, other) => format!("Write `impl {trait_name} for {other}`"),
            };
            let operators = if trait_name == "Eq" {
                "`==` and `!=` have"
            } else {
                "`<`, `>`, `<=` and `>=` have"
            };
            self.error(
                format!("`{ty}` has no `{trait_name}` impl, so {operators} nothing to call. {advice}"),
                range,
            );
            return;
        }
        // Reported whether or not the trait is in this file's scope. "There is
        // no impl" is true either way, and staying quiet here is what let the
        // reference application reach the code generator before anybody
        // mentioned that `RiskLevel` could not be compared.
        let Some(signature) = self.types.signatures.get(key.as_str()).cloned() else { return };

        // `Self` is the method's first type argument — the same fact
        // `call_signature` relies on — and binding it is what tells
        // monomorphization which impl to emit.
        let (_, type_args) =
            self.unifier.instantiate_with(&signature.generics, &signature.as_fn());
        if let Some(self_arg) = type_args.first() {
            let _ = self.unifier.unify(self_arg, ty);
        }
        self.instantiations.insert(site, (key, type_args));
    }

    /// The type of a block: its tail, or `Never` if anything in it diverges.
    ///
    /// A statement that diverges makes the whole block diverge — `{ return 0; }`
    /// has type `Never`, not `()`, or an `if` whose branch returns would
    /// wrongly disagree with the other branch.
    ///
    /// `installs` are the labels the block binds when it is a `with`'s, in
    /// order. Each is installed once its own value is made, not before: an
    /// earlier binding's value is made without the later ones, as the
    /// generated code makes it. See [`Checker::binding`].
    fn infer_block(&mut self, stmts: &[Stmt], tail: Option<ExprId>, installs: &[String]) -> Type {
        // **The hint describes the block's value, which is its tail.** Held
        // here so the statements cannot consume it: `self.hint` is taken by
        // the first `infer` that runs, and without this that is the first
        // statement rather than the tail.
        //
        // Usually harmless, because unifying a concrete hint with an unrelated
        // statement type simply fails and `hint_at` discards the failure. It
        // is not harmless when the hint is an unsolved variable, because then
        // the unification *succeeds* and solves the caller's variable to
        // whatever that statement happened to be:
        //
        //     Result::Ok(body() with { db: over(leased) })
        //
        // A `with` lowers to a block whose first statement binds the
        // capability, so `Ok`'s payload variable was solved to `Db` before the
        // tail was ever looked at -- and the real type then "disagreed" with
        // it. Errata 53.
        let hint = self.hint.take();
        let mut diverged = false;
        // How many of `installs` are bound so far.
        let mut bound = 0;
        for stmt in stmts {
            match stmt {
                Stmt::Let { pat, ty: declared, init } => {
                    // The label this `let` binds, if it is the next one the
                    // `with` installs. Its value is made with the labels
                    // before it and none after.
                    let installing = (bound < installs.len()
                        && self.binds_label(*pat, &installs[bound]))
                    .then(|| installs[bound].clone());
                    if let Some(label) = &installing {
                        self.binding.push((label.clone(), installs[bound + 1..].to_vec()));
                    }
                    // A `let` clears it for the same reason (see `Stmt::Expr`):
                    // an initializer is described by its annotation or by
                    // nothing, never by a hint left over from the statement
                    // above.
                    self.hint = None;
                    // An annotation is checked against the initializer and
                    // then *is* the binding's type. Until errata 36 it was
                    // parsed and dropped, so `let x: Bool = 5` compiled clean
                    // — an annotation that is only a comment is worse than no
                    // annotation, because it is believed.
                    let declared = declared
                        .as_ref()
                        .map(|t| type_of_ref(t, &self.signature.generics, &self.types.homes));
                    let ty = match (declared, init) {
                        // A constant's own annotation, the one thing its
                        // declaration reports from the checker (see
                        // `Checker::kept`). Inferred under the annotation's
                        // hint as any `let` is, so `const N: U8 = 200` is a
                        // `U8`, and required apart from the inference, so
                        // that what the inference found is not kept with it.
                        //
                        // Not against a type that resolves to nothing: that
                        // is already an error where the type is written, and
                        // "expected `Nope`, found `Int`" says it a second
                        // time as though `Nope` were real.
                        (Some(declared), Some(e)) if self.initializer == Some(*e) => {
                            self.hint = Some(self.unifier.zonk(&declared));
                            let actual = self.infer(*e);
                            if !names_nothing(&declared) {
                                let before = self.errors.len();
                                self.require(&declared, &actual, "this binding", self.body.range(*e));
                                self.kept.extend(before..self.errors.len());
                            }
                            declared
                        }
                        (Some(declared), Some(e)) => {
                            self.expect(*e, &declared, "this binding");
                            declared
                        }
                        (Some(declared), None) => declared,
                        (None, Some(e)) => self.infer(*e),
                        (None, None) => Type::Unknown,
                    };
                    diverged |= matches!(ty, Type::Never);
                    self.bind_pattern(*pat, &ty);
                    self.lets.push((*pat, ty.clone()));
                    if let Some(label) = installing {
                        self.binding.pop();
                        self.installed.push(label);
                        bound += 1;
                    }
                }
                Stmt::Expr(e) => {
                    // **A statement's hint is nobody's hint.** `self.hint` is a
                    // single field that whichever `infer` runs next will take,
                    // and a statement that sets one without consuming it leaves
                    // it for the statement after — which is not what it
                    // describes.
                    //
                    // A lambda sets `self.hint` to its own fresh result
                    // variable before inferring its body (see `Expr::Lambda`),
                    // so a call taking a `()`-returning closure left an
                    // unsolved variable behind. The next statement's generic
                    // call then unified its own type parameter against it and
                    // *succeeded*, solving `A` to `()`:
                    //
                    //     run(fn () => { print("x"); });
                    //     let _ = Shared::update(total, fn n => n + 1);
                    //     //                     ^ expected `Shared<()>`,
                    //     //                       found `Shared<Int>`
                    //
                    // The same shape as errata 53 and the same reason it is
                    // not caught: unifying against an unsolved variable
                    // succeeds, so nothing is reported until a later,
                    // innocent line contradicts the answer. Both `Stmt` arms
                    // clear it, because a statement's value is discarded and
                    // there is nothing for a hint to describe.
                    self.hint = None;
                    diverged |= matches!(self.infer(*e), Type::Never);
                }
            }
        }
        // A label no `let` was matched to is installed for the body all the
        // same: a mismatch here costs the order check for that label, and
        // must not cost the body its capability.
        self.installed.extend(installs[bound..].iter().cloned());
        self.hint = hint;
        let tail_ty = tail.map(|t| self.infer(t)).unwrap_or(Type::Unit);
        if diverged {
            Type::Never
        } else {
            tail_ty
        }
    }

    /// Whether `pat` is the `let` a `with` lowered `label`'s binding to: a
    /// plain binding of that name, and not one installed by type, which is
    /// named for its path and bound before any label.
    pub(super) fn binds_label(&self, pat: khora_hir::body::PatId, label: &str) -> bool {
        let Pat::Bind(local) = self.body.pat(pat) else { return false };
        !self.body.by_type.contains(local) && self.body.local(*local).name == label
    }

    /// `{ x: 1, y: 2 }`, or the operations of a handler.
    ///
    /// Nominal, like everything else: the literal is not a type of its own, it
    /// is *some declared record*. `handler for Ledger` says which; a bare
    /// literal is found by its labels, and having to say so when that is
    /// ambiguous is better than inventing a structural type nobody declared.
    pub(super) fn infer_record(
        &mut self,
        owner: Option<String>,
        fields: &[(String, ExprId)],
        base: Option<ExprId>,
        hint: Option<Type>,
        range: TextRange,
    ) -> Type {
        let written: Vec<&str> = fields.iter().map(|(l, _)| l.as_str()).collect();

        // **A field named twice is a mistake, not a last-one-wins.** Worth
        // saying with or without a base; with one it is the difference between
        // overriding a field and overriding it twice.
        for (index, (label, _)) in fields.iter().enumerate() {
            if fields[..index].iter().any(|(earlier, _)| earlier == label) {
                self.error(format!("`{label}` is given twice in this record"), range);
            }
        }

        // **With a base, the base decides the type**, so there is no search by
        // label set and no ambiguity to report. That also means a record
        // update works where a bare literal would not: the fields need not
        // name every one, which is the entire point.
        if let Some(base) = base {
            return self.infer_record_update(base, fields, &written, range);
        }

        // **What was expected of it, before what its labels look like.**
        //
        // A bare literal is found by its field set among the record types this
        // module can *name*, which is right for a literal with nothing to go
        // on and wrong the moment something does. `Shared::modify`'s closure
        // returns `Changed<A, B>`, so
        //
        // ```khora
        // Shared::modify(cell, fn n => { state: n * 2, result: n })
        // ```
        //
        // was `no record type has exactly the fields `state`, `result``, and
        // the fix was to import `Changed` — a name the source never mentions
        // and never wants to.
        //
        // Reached through `bodies_of`, which sees types this module cannot
        // name. That does not put them in scope: `TypeMap::reachable`'s note
        // says a record literal must not *infer* as a type the file cannot
        // write down, and this one is not inferring. The expected type already
        // decided which record it is; this only looks up what that record
        // holds.
        //
        // **And committed to, whether or not the labels cover it.** When the
        // expected type names a record and the literal is short a field or
        // has one too many, the answer is which field, against that record;
        // falling back to the label search instead reported `these fields
        // fit `Listen` and `Other`` about a literal the signature had already
        // said was a `Listen`.
        if owner.is_none() {
            if let Some(expected) = hint.as_ref().map(|h| self.unifier.zonk(h)) {
                if let Some(name) = traits::head_of(&expected) {
                    // By the expected type's declaration: `ZPair<String, Int>`
                    // is `zz`'s `Pair`, and a namesake's `Pair` here has its
                    // own fields and parameter order.
                    let home = match &expected {
                        Type::Adt { home, .. } => home.clone(),
                        _ => None,
                    };
                    let known =
                        self.types.bodies_of_type(&name, &home).find(|v| v.name == name).cloned();
                    if let Some(record) = known {
                        return self.check_record_fields(&record, &expected, fields, range);
                    }
                }
            }
        }

        let candidates: Vec<VariantInfo> = match &owner {
            Some(name) => self
                .types
                .variants
                .iter()
                .filter(|v| &v.type_name == name && v.name == *name)
                .cloned()
                .collect(),
            None => {
                let record = |exact: bool| -> Vec<VariantInfo> {
                    self.types
                        .variants
                        .iter()
                        .filter(|v| v.name == v.type_name)
                        .filter(|v| {
                            if exact {
                                covers(&v.labels, &written)
                            } else {
                                // A literal short of a field still names its
                                // record. Saying which field is missing beats
                                // saying no type has these fields.
                                written.iter().all(|w| v.labels.iter().any(|l| l == w))
                            }
                        })
                        .cloned()
                        .collect()
                };
                match record(true) {
                    found if !found.is_empty() => found,
                    // **`{}` is short of *every* record's fields**, so the
                    // loose search matches all of them and the literal is
                    // reported against whichever ones happen to be reachable.
                    // A do-nothing match arm written `{}` was told `these
                    // fields fit `Entry` and `Pair` and `Split` and
                    // `DateTime` — say which with `handler for ..``, about a
                    // brace with no fields in a program with no capabilities.
                    // An empty literal has nothing to search by, so it is not
                    // searched: the exact pass above already found a
                    // fieldless record if one is declared, and the hint pass
                    // before it already used an annotation if there was one.
                    _ if written.is_empty() => Vec::new(),
                    _ => record(false),
                }
            }
        };

        let record = match candidates.as_slice() {
            [only] => only.clone(),
            [] => {
                for (_, value) in fields {
                    self.infer(*value);
                }
                self.error(
                    match &owner {
                        Some(name) => format!("`{name}` is not a record type"),
                        // `{}` in expression position is a record literal
                        // with no fields, not an empty block — `reference/
                        // expressions.md` says so outright. Listing the zero
                        // fields it does not have (`no record type has
                        // exactly the fields ` — with a trailing space and
                        // nothing after it) tells a reader nothing; what they
                        // almost always meant is `()`.
                        None if written.is_empty() => "`{}` is an empty record \
                             literal, and no record type here is declared with no fields. \
                             Write `()` for a block that does nothing"
                            .to_string(),
                        None => format!(
                            "no record type has exactly the fields {}",
                            written
                                .iter()
                                .map(|l| format!("`{l}`"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    },
                    range,
                );
                return Type::Unknown;
            }
            several => {
                for (_, value) in fields {
                    self.infer(*value);
                }
                let names: Vec<String> =
                    several.iter().map(|v| format!("`{}`", v.type_name)).collect();
                self.error(
                    format!(
                        "these fields fit {} — say which with `handler for ..`, or annotate it",
                        names.join(" and ")
                    ),
                    range,
                );
                return Type::Unknown;
            }
        };

        // Field types are declared against the record's own parameters, so the
        // literal decides them: `{ value: 1 }` for `Wrapper<A>` is `Wrapper<Int>`.
        let (whole, mapping) =
            self.instantiate_declared(record.home.as_ref(), &record.type_name);
        if self.refuse_hidden_construction(&record, range) {
            for (_, value) in fields {
                self.infer(*value);
            }
            return whole;
        }
        let borrowed: HashMap<&str, Type> =
            mapping.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();

        let written: Vec<&str> = fields.iter().map(|(l, _)| l.as_str()).collect();
        for (label, value) in fields {
            match record.field(label) {
                Some((_, declared)) => {
                    let declared = unify::substitute(declared, &borrowed);
                    self.expect(*value, &declared, &format!("field `{label}`"));
                }
                None => {
                    self.infer(*value);
                    let range = self.body.range(*value);
                    let near = self.near_label(&record, label, &written);
                    self.error(
                        format!("`{}` has no field `{label}`{near}", record.type_name),
                        range,
                    );
                }
            }
        }
        for label in &record.labels {
            if !written.iter().any(|w| w == label) {
                self.error(
                    format!("this `{}` is missing `{label}`", record.type_name),
                    range,
                );
            }
        }
        // A handler is the one place a capability's closures are visible, and
        // an effect's shareability is paid for by asking here.
        if self.types.effects.contains(&record.type_name) {
            let owner = record.type_name.clone();
            self.check_handler_is_shareable(&owner, fields);
        }
        whole
    }

    /// Checks each field against what the record declares, at this
    /// instantiation.
    ///
    /// Shared by the two ways a literal finds its type: by its labels, and by
    /// what was expected of it. The instantiation is passed in because those
    /// two know it differently — the label search builds a fresh one, and an
    /// expected type arrives already solved.
    ///
    /// `range` is the literal's, and is where a refusal goes when there is no
    /// field to put it on: `{}` builds a record as much as any literal does.
    fn check_record_fields(
        &mut self,
        record: &VariantInfo,
        whole: &Type,
        fields: &[(String, ExprId)],
        range: TextRange,
    ) -> Type {
        let arguments = match whole {
            Type::Adt { args, .. } => args.clone(),
            _ => Vec::new(),
        };
        let parameters = self.types.params_of_public(&record.type_name, &record.home);
        let at = fields.first().map_or(range, |(_, v)| self.body.range(*v));
        if self.refuse_hidden_construction(record, at) {
            for (_, value) in fields {
                self.infer(*value);
            }
            return whole.clone();
        }
        let borrowed: HashMap<&str, Type> = parameters
            .iter()
            .zip(&arguments)
            .map(|(p, a)| (p.as_str(), a.clone()))
            .collect();

        let written: Vec<&str> = fields.iter().map(|(l, _)| l.as_str()).collect();
        for (label, value) in fields {
            match record.field(label) {
                Some((_, declared)) => {
                    let declared = unify::substitute(declared, &borrowed);
                    self.expect(*value, &declared, &format!("field `{label}`"));
                }
                None => {
                    self.infer(*value);
                    let at = self.body.range(*value);
                    let near = self.near_label(record, label, &written);
                    self.error(
                        format!("`{}` has no field `{label}`{near}", record.type_name),
                        at,
                    );
                }
            }
        }
        for label in &record.labels {
            if !fields.iter().any(|(written, _)| written == label) {
                // `at`, which is the literal's own range when it has no field
                // to point to. Anchoring on the first field alone left `{}`
                // with nowhere to go, so `check` reported nothing and the
                // literal reached lowering: an inline record failed there, at
                // the type's declaration, and a boxed one built, with a null
                // in every pointer field for the first read to fault on.
                self.error(format!("this `{}` is missing `{label}`", record.type_name), at);
            }
        }
        whole.clone()
    }

    /// `{ ..old, field: value }` — `old` with some fields replaced.
    ///
    /// **The result is a new record**; `old` is untouched and still whatever
    /// it was. What the syntax saves is writing out the fields that do not
    /// change, which for one accumulator in one program was thirty-five lines
    /// of five near-identical literals.
    ///
    /// Every named field must belong to the base's type and match its declared
    /// type. Nothing else is required — a record update naming no fields is
    /// `old`, which is legal and pointless.
    fn infer_record_update(
        &mut self,
        base: ExprId,
        fields: &[(String, ExprId)],
        written: &[&str],
        range: TextRange,
    ) -> Type {
        let whole = self.infer(base);
        let settled = self.unifier.zonk(&whole);
        let _ = written;

        match update_base(&settled) {
            UpdateBase::Named(name) => {
                let Some(record) = self.update_record(&name, &settled, base) else {
                    for (_, value) in fields {
                        self.infer(*value);
                    }
                    return Type::Unknown;
                };
                self.check_update_fields(&record, &settled, fields, range, Values::Unchecked);
            }
            // **Not known yet is not "nothing to check".** Skipping here was
            // the hole: an unannotated lambda parameter is solved by the call
            // after the lambda's body has been checked, so `fn d => { ..d,
            // scale: 0 - 4 }` built a `Decimal` with a negative scale from
            // outside `std`, with no field of it checked at all -- not
            // privacy, not that `scale` exists, not that it is an `Int`. The
            // values are inferred now, with nothing to expect them against,
            // and the whole check runs again once the base is solved; see
            // `settle_updates`. What that costs: a value that needed the
            // field's type as a hint -- an integer literal for a `U8` field --
            // is an `Int` by then, and is refused as one.
            UpdateBase::Later => {
                for (_, value) in fields {
                    self.infer(*value);
                }
                self.pending_updates.push(PendingUpdate {
                    base,
                    ty: settled.clone(),
                    fields: fields.to_vec(),
                    range,
                });
            }
            UpdateBase::NotARecord => {
                for (_, value) in fields {
                    self.infer(*value);
                }
                self.refuse_non_record_base(&settled, base);
            }
            UpdateBase::Reported => {
                for (_, value) in fields {
                    self.infer(*value);
                }
            }
        }
        settled
    }

    /// The record `name` names, for an update of a base of type `settled`.
    /// `None`, after saying so, when it names a type that is not a record.
    fn update_record(&mut self, name: &str, settled: &Type, base: ExprId) -> Option<VariantInfo> {
        let found = self
            .types
            .variants
            .iter()
            .find(|v| v.type_name == name && v.name == name)
            .cloned();
        if found.is_none() {
            self.refuse_non_record_base(settled, base);
        }
        found
    }

    fn refuse_non_record_base(&mut self, settled: &Type, base: ExprId) {
        self.error(
            format!("`{settled}` is not a record, so there is nothing to take fields from with `..`"),
            self.body.range(base),
        );
    }

    /// Checks an update's fields against `record`, at the base's own
    /// instantiation: that the module may build one, that each field exists,
    /// and that each value fits it.
    ///
    /// The base's type arguments decide the field types, which is what makes
    /// `{ ..pair, key: 2 }` keep the value's type rather than solving it
    /// again. `values` says whether the values have been inferred yet: one
    /// checked late already has a type, and inferring it again would record
    /// its constraints twice.
    fn check_update_fields(
        &mut self,
        record: &VariantInfo,
        settled: &Type,
        fields: &[(String, ExprId)],
        range: TextRange,
        values: Values,
    ) {
        if self.refuse_hidden_construction(record, range) {
            match values {
                Values::Unchecked => {
                    for (_, value) in fields {
                        self.infer(*value);
                    }
                }
                Values::Inferred => {}
            }
            return;
        }
        let arguments = match settled {
            Type::Adt { args, .. } => args.clone(),
            _ => Vec::new(),
        };
        let parameters = self.types.adts.get(&record.type_name).cloned().unwrap_or_default();
        let borrowed: HashMap<&str, Type> = parameters
            .iter()
            .zip(&arguments)
            .map(|(p, a)| (p.as_str(), a.clone()))
            .collect();

        let written: Vec<&str> = fields.iter().map(|(l, _)| l.as_str()).collect();
        for (label, value) in fields {
            let context = format!("field `{label}`");
            match (record.field(label), values) {
                (Some((_, declared)), Values::Unchecked) => {
                    let declared = unify::substitute(declared, &borrowed);
                    self.expect(*value, &declared, &context);
                }
                (Some((_, declared)), Values::Inferred) => {
                    let declared = unify::substitute(declared, &borrowed);
                    let found = self.exprs.get(value).cloned().unwrap_or(Type::Unknown);
                    let at = self.body.range(*value);
                    self.require(&declared, &found, &context, at);
                }
                (None, values) => {
                    match values {
                        Values::Unchecked => {
                            self.infer(*value);
                        }
                        Values::Inferred => {}
                    }
                    let at = self.body.range(*value);
                    let near = self.near_label(record, label, &written);
                    self.error(format!("`{}` has no field `{label}`{near}", record.type_name), at);
                }
            }
        }
    }

    /// Checks the updates whose base was not known when they were reached,
    /// now that the body has been inferred.
    ///
    /// **What this guards is that an update is checked at all.** Each is
    /// checked exactly as it would have been with its base annotated. A base
    /// that is still not known after every other update has been given its
    /// chance -- checking one can solve another's, so they are retried until
    /// none moves -- is refused and asked for an annotation, because there is
    /// no record to check the fields against, and passing it would build
    /// whatever the fields said.
    pub(crate) fn settle_updates(&mut self) {
        let mut waiting = std::mem::take(&mut self.pending_updates);
        loop {
            let before = waiting.len();
            let mut still = Vec::new();
            for update in waiting {
                let settled = self.unifier.zonk(&update.ty);
                match update_base(&settled) {
                    UpdateBase::Named(name) => {
                        if let Some(record) = self.update_record(&name, &settled, update.base) {
                            self.check_update_fields(
                                &record,
                                &settled,
                                &update.fields,
                                update.range,
                                Values::Inferred,
                            );
                        }
                    }
                    UpdateBase::Later => still.push(update),
                    UpdateBase::NotARecord => self.refuse_non_record_base(&settled, update.base),
                    UpdateBase::Reported => {}
                }
            }
            let moved = still.len() < before;
            waiting = still;
            if !moved || waiting.is_empty() {
                break;
            }
        }
        for update in waiting {
            let written = match self.body.expr(update.base) {
                Expr::Local(local) => format!("`..{}`", self.body.local(*local).name),
                _ => "the value after `..`".to_string(),
            };
            let fix = match self.body.expr(update.base) {
                Expr::Local(local) => {
                    format!("annotate `{}` where it is bound", self.body.local(*local).name)
                }
                _ => "annotate it".to_string(),
            };
            self.error(
                format!(
                    "the type of {written} has to be known here to check the fields given with \
                     it; {fix}"
                ),
                self.body.range(update.base),
            );
        }
    }

    /// Refuses building `record` here when it has a field this module cannot
    /// see, and says so once. `true` when it refused.
    ///
    /// **This is the rule that makes a constructor mean something.** A literal,
    /// an update or a newtype call from outside the declaring module could
    /// otherwise make a `Decimal` with a negative scale, or a `Vector` whose
    /// `len` runs past its array, without going through the function that
    /// keeps those true. An update is construction too, even when it names
    /// only `pub` fields: the result carries the private ones the module's
    /// functions last wrote, next to a public one they never saw.
    ///
    /// The caller stops checking the fields once this has spoken. Each of
    /// them would otherwise add "this `Decimal` is missing `scale`", which
    /// is advice to name a field the reader cannot name.
    pub(super) fn refuse_hidden_construction(&mut self, record: &VariantInfo, at: TextRange) -> bool {
        let hidden = record.hidden_from(self.types.module.as_ref());
        if hidden.is_empty() {
            return false;
        }
        let ty = &record.type_name;
        let home = home_of(record);
        let yours = !is_std(&home);
        let message = if record.labels.is_empty() {
            let fix = if yours {
                format!(", or, if `{home}` is yours, declare it `type {ty} = pub ..`")
            } else {
                String::new()
            };
            format!(
                "cannot build `{ty}` here: its value is private to `{home}`, so only \
                 `{home}` can make one. Call one of its functions that returns `{ty}`{fix}"
            )
        } else {
            let names: Vec<String> = hidden
                .iter()
                .filter_map(|i| record.labels.get(*i))
                .map(|l| format!("`{l}`"))
                .collect();
            let (list, verb) = match names.as_slice() {
                [one] => (one.clone(), "is"),
                [rest @ .., last] => (format!("{} and {last}", rest.join(", ")), "are"),
                [] => (String::new(), "is"),
            };
            let fix = if yours {
                format!(", or, if `{home}` is yours, mark every field `pub`")
            } else {
                String::new()
            };
            format!(
                "cannot build `{ty}` here: {list} {verb} private to `{home}`, so only `{home}` \
                 can make one. Call one of its functions that returns `{ty}`{fix}"
            )
        };
        self.error(message, at);
        true
    }

    /// Refuses naming field `index` of `owner` from a module that cannot see
    /// it. `verb` is what the program tried: "read" or "assign to".
    pub(super) fn refuse_hidden_field(
        &mut self,
        owner: &Type,
        index: usize,
        name: &str,
        verb: &str,
        range: TextRange,
    ) {
        let Some(record) = self.types.record_of(owner).cloned() else { return };
        if record.field_visible_from(index, self.types.module.as_ref()) {
            return;
        }
        let message = self.hidden_field_message(&record, name, verb);
        self.error(message, range);
    }

    /// The sentence for a field this module cannot see, naming the way round
    /// it that exists.
    ///
    /// A getter of the same name comes first, because it is the fix that
    /// needs no edit anywhere else. `std` is never told "if it is yours":
    /// nobody's program owns `std::core`, and offering to edit it sends the
    /// reader into a file they cannot change.
    pub(super) fn hidden_field_message(&self, record: &VariantInfo, name: &str, verb: &str) -> String {
        let ty = &record.type_name;
        let home = home_of(record);
        let yours = !is_std(&home);
        if record.labels.is_empty() {
            let fix = if yours {
                format!(", or, if `{home}` is yours, declare it `type {ty} = pub ..`")
            } else {
                String::new()
            };
            return format!(
                "cannot {verb} `{ty}`'s value: it is private to `{home}`. Use the functions \
                 `{home}` offers for `{ty}`{fix}"
            );
        }
        let getter = format!("#{ty}::{name}");
        let fix = if verb == "read" || verb == "bind" {
            self.types
                .signatures
                .contains_key(&getter)
                .then(|| format!("Call `.{name}()` instead, which `{ty}` offers publicly"))
        } else {
            None
        };
        let fix = fix.unwrap_or_else(|| {
            if yours {
                format!(
                    "Use the functions `{home}` offers for `{ty}`, or, if `{home}` is yours, \
                     write `pub {name}` in its declaration"
                )
            } else {
                format!("Use the functions `{home}` offers for `{ty}`")
            }
        });
        format!("cannot {verb} `{name}`: it is private to `{home}`, which declares `{ty}`. {fix}")
    }
    /// `base.name`, where `verb` says what the program is doing with it:
    /// "read" or "assign to".
    fn infer_field(&mut self, base: ExprId, name: &str, range: TextRange, verb: &str) -> Type {
        let owner = self.infer(base);
        let owner = self.unifier.shallow(&owner);
        let Some((index, field)) = self.record_field(&owner, name) else {
            // Silent for a type that is not known yet: `Unknown` is
            // downstream of an error already reported.
            if !matches!(owner, Type::Unknown | Type::Var(_) | Type::Never) {
                self.error(self.why_no_field(base, &owner, name), range);
            }
            return Type::Unknown;
        };
        self.refuse_hidden_field(&owner, index, name, verb, range);
        field
    }

    /// The position and type of `label` on a record, at this instantiation.
    ///
    /// A record's fields are declared against the type's own parameters, so
    /// they have to be read at the value's arguments: `Pair<Int>.first` is
    /// `Int`, not `A`.
    pub(super) fn record_field(&mut self, owner: &Type, label: &str) -> Option<(usize, Type)> {
        let Type::Adt { name, .. } = owner else { return None };
        // A *record* — `type Point = { x: Int }` — whose one variant carries
        // the type's own name. `type User = | Of(age: Int)` is a sum that
        // happens to have one case, and its payload is reached by matching:
        // `Of` is a constructor, not a field, and the two must not blur.
        // By identity, not by spelling. Finding it by name alone is how a file
        // that declares a `Point` and imports another module's `Point` was told
        // its own type had no field `label`. Errata 46.
        let record = self.types.record_of(owner)?;
        let (index, declared) = record.field(label).map(|(i, t)| (i, t.clone()))?;

        let mapping = self.substitution_for(name, owner);
        let borrowed: HashMap<&str, Type> =
            mapping.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        let field = unify::substitute(&declared, &borrowed);

        // **An operation may quantify over a row the effect does not declare.**
        //
        // `adopt: (Fiber<(), 'er>) -> ()` names a row that `Nursery` has no
        // parameter for, and the substitution above has already replaced every
        // row the effect *does* declare -- so a `'x` still standing here is the
        // operation's own, and belongs to each call rather than to the handler.
        // Instantiating it is what `instantiate` does for a generic function,
        // and for the same reason: two call sites must not constrain each
        // other.
        //
        // **A row costs nothing to quantify**, which is why this is a checker
        // change and not a monomorphization one. A capability crosses as
        // evidence and an error as a tag, so the handler's closure is the same
        // code for every `'er` -- unlike a *type* parameter, which decides a
        // layout and has to be monomorphized. That asymmetry is the whole
        // reason an operation can be row-generic when it cannot be generic.
        //
        // **An effect and not every record**, which is a real distinction and
        // not caution. A record's field holds a closure somebody built, and
        // that closure has one row, decided where it was written -- reading the
        // field twice must not pretend otherwise. An effect's operation is a
        // *declaration* the handler has to satisfy, and it is satisfied
        // rigidly: `rows.rs` pins that a handler using `'er` is refused with
        // "a type the caller chooses". So the quantifier is rank-1 -- the call
        // instantiates, the handler does not -- and an operation is row-generic
        // exactly when its handler never looks at the row.
        if self.types.effects.contains(name) {
            let rows = unify::free_row_params(&field);
            if !rows.is_empty() {
                return Some((index, self.unifier.instantiate(&rows, &field)));
            }
        }
        Some((index, field))
    }

    pub(super) fn infer_match(
        &mut self,
        scrutinee: ExprId,
        arms: &[khora_hir::body::MatchArm],
        range: TextRange,
    ) -> Type {
        // **The hint belongs to the arms, not to the scrutinee.** A `match` is
        // an expression, so what is expected of it is expected of what each
        // arm produces; the thing being matched on is unrelated and settles
        // itself. Taken before the scrutinee is inferred, because `self.hint`
        // is a single slot spent by the next `infer` — leaving it armed
        // handed a `match`'s expected type to `parse_url(text)` and reported
        // that a closure's body was `()` where an `Option<Url>` was wanted.
        //
        // Latent until something set a hint on a `match` in tail position,
        // which is what checking a lambda's body against its return type does.
        let wanted = self.hint.take();
        let scrutinee_ty = self.infer(scrutinee);

        let mut result: Option<Type> = None;
        for arm in arms {
            self.bind_pattern(arm.pat, &scrutinee_ty);
            if let Some(guard) = arm.guard {
                self.expect(guard, &Type::Bool, "a match guard");
            }
            self.hint = wanted.clone();
            let arm_ty = self.infer(arm.body);
            match result.clone() {
                None => result = Some(arm_ty),
                Some(expected) => {
                    let range = self.body.range(arm.body);
                    let agree = self.require(&expected, &arm_ty, "match arms disagree", range);
                    if !agree {
                        // One side gave `()`: this arm, or the ones before it.
                        let _ = self.blame_lost_value(arm.body, &expected, &arm_ty)
                            || arms
                                .iter()
                                .take_while(|earlier| earlier.body != arm.body)
                                .any(|earlier| self.blame_lost_value(earlier.body, &arm_ty, &expected));
                    }
                    if agree {
                        if matches!(expected, Type::Never) {
                            result = Some(arm_ty);
                        }
                    } else {
                        result = Some(Type::Unknown);
                    }
                }
            }
        }

        self.check_match_coverage(&scrutinee_ty, arms, range);
        result.unwrap_or(Type::Unknown)
    }

    /// Makes the arms for each generic error type over a forgotten row one
    /// instantiation, or says why they cannot be.
    ///
    /// **What this prevents: one `Gx` dispatched to an arm compiled at
    /// another's layout.** Nothing in a forgotten row says which `Gx<..>`
    /// arrives, and an arm matches one exact type, so all the arms for `Gx`
    /// in a `catch` are one type (proto10 read an `Int` as a pointer, exit
    /// 132). Each arm is typed on its own first and the results compared
    /// here, so a disagreement is reported as this rule, with what each arm
    /// made the type and the spelling that catches both, at the `catch`
    /// itself: the place does not move with the order the arms are in.
    fn one_instantiation(&mut self, instances: &[(String, Type, TextRange)], range: TextRange) {
        let mut owners: Vec<&str> = Vec::new();
        for (owner, _, _) in instances {
            if !owners.contains(&owner.as_str()) {
                owners.push(owner);
            }
        }
        for owner in owners {
            let mine: Vec<(Type, TextRange)> = instances
                .iter()
                .filter(|(o, _, _)| o == owner)
                .map(|(_, t, at)| (self.unifier.zonk(t), *at))
                .collect();
            let Some((first, _)) = mine.first().cloned() else { continue };
            let apart = mine.iter().skip(1).find(|(t, _)| !could_meet(&first, t));
            let Some((other, _)) = apart.cloned() else {
                for (ty, _) in mine.iter().skip(1) {
                    let _ = self.unifier.unify(&first, ty);
                }
                continue;
            };
            let at = |this: &Self, ty: &Type| {
                let (_, there) = mine.iter().find(|(t, _)| t == ty).expect("an arm of this owner");
                let (line, column) = super::sharing::line_and_column(this.source, *there);
                format!("the arm at {line}:{column} makes it `{ty}`")
            };
            let (one, two) = (at(self, &first), at(self, &other));
            self.error(
                format!(
                    "the arms for `{owner}` in this `catch` are one `{owner}<..>`, because the \
                     failure forgot its row and an arm matches one exact type: {one}, and \
                     {two}. To catch both, raise the rest into a second `catch`: \
                     `other => (raise other) catch {{ {owner}::.. => .., _ => .. }}`"
                ),
                range,
            );
        }
    }

    /// `f()! catch { .. }` — handles part of the error row.
    ///
    /// The subtraction is by error *type*, named by the arms' constructors, so
    /// this is not a `match` on a result: the arms see the error the operand
    /// left with rather than a value it produced, and the ones they name stop
    /// being the enclosing function's problem.
    ///
    /// **A `_` arm subtracts the whole row, including its tail** — the one
    /// thing naming constructors cannot express, and what a supervisor needs: a
    /// server answering a request, or a queue running a job, has to recover
    /// from work whose failures are the *caller's* choice. It costs what it
    /// should, since an arm with no name to learn under learns nothing about
    /// what went wrong. Name the constructors where they are known.
    pub(super) fn infer_catch(
        &mut self,
        inner: ExprId,
        arms: &[khora_hir::body::MatchArm],
        range: TextRange,
    ) -> Type {
        // Demands raised *inside* the operand are the ones this `catch` is in
        // a position to handle. Remembering where the list stood draws that
        // window: a demand from an enclosing expression is not in it, and a
        // nested `catch` has already narrowed its own.
        let before = self.demanded.len();
        let pending_before = self.pending_raises.len();
        self.catching += 1;
        let value = self.infer(inner);
        self.catching -= 1;
        // **Only what the operand demanded is this `catch`'s to handle.** The
        // arms are inferred below and push demands of their own -- a `raise`
        // in an arm -- which leave the `catch` rather than enter it. Taking
        // the window to the end of the list subtracted those too: `inv(n)!
        // catch { e => raise e }` was accepted in a function that does not
        // raise `InventoryError`, and a caller's `catch` the checker called
        // total met it at run time and trapped.
        let operand_end = self.demanded.len();
        let pending_after = self.pending_raises.len();
        let mut handler = Handler::Named(Vec::new());

        // **What the operand can raise, read before the arms are looked at.**
        // An arm that names a constructor carries its own type; an arm that
        // *binds* has only this to be typed by, and the row is already on the
        // demand stack because the operand has just been inferred.
        // Every instantiation, not one per label: `Gx<Int>` and `Gx<String>`
        // share the label `Gx`, and keeping the first gave a binding arm a
        // type the other did not have, which read a pointer as an `Int`.
        let mut raised: Vec<(String, Type)> = Vec::new();
        for demand in &self.demanded[before..] {
            if demand.clause != Clause::Raises {
                continue;
            }
            if let Type::Row { fields, .. } = &demand.row {
                for (label, ty) in fields {
                    let ty = self.unifier.zonk(ty);
                    if !raised.iter().any(|(seen, t)| seen == label && t == &ty) {
                        raised.push((label.clone(), ty));
                    }
                }
            }
        }
        let mut labels: Vec<&str> = Vec::new();
        for (label, _) in &raised {
            if !labels.contains(&label.as_str()) {
                labels.push(label);
            }
        }
        let labels: Vec<String> = labels.into_iter().map(str::to_string).collect();
        let raised_binding = self.binding_row(&raised, &labels, arms, before, operand_end, range);

        // Each arm is matched against its own error type rather than against
        // one scrutinee, which is the other way this differs from `match`.
        let mut caught: Vec<String> = Vec::new();
        let mut result: Option<Type> = None;
        // Whether an arm handles what the named ones did not.
        let mut everything = false;
        // Whether an arm already seen handles every failure, unguarded.
        let mut all_after = false;
        // Whether a guarded arm that handles every failure was seen.
        let mut guarded_all = false;
        // The instantiation each error type's named arms were bound at. One
        // per type, shared by its arms: each arm took a fresh one, and over a
        // forgotten row nothing tied them together, so `Gx::X(v: Int)` and
        // `Gx::Y(..)` were two types, two ids and two layouts, and the `Gx`
        // that arrived met the arm compiled for the other (exit 132).
        let mut arm_types: Vec<(String, Type)> = Vec::new();
        // Over a forgotten row: each named arm's owner, instantiation and
        // pattern, for [`Self::one_instantiation`].
        let mut instances: Vec<(String, Type, TextRange)> = Vec::new();
        // Whether a failure that forgot its row can reach these arms, so any
        // error type can arrive.
        let opaque = raised.iter().any(|(_, t)| crate::is_std_opaque(t));
        for (index, arm) in arms.iter().enumerate() {
            let (home, owner) = match self.body.pat(arm.pat) {
                Pat::Path(r)
                | Pat::TupleStruct { resolution: r, .. }
                | Pat::Record { resolution: r, .. } => match variant_case(r) {
                    Some((home, owner, _)) => (home, Some(owner)),
                    None => (None, None),
                },
                _ => (None, None),
            };
            // **A binding catches everything a `_` does, and names it.** The
            // failure is one value; the only question a bare name raises is
            // what its type should be, and when the operand raises a single
            // type there is exactly one answer. Turning a nine-variant
            // `EvalError` into one `Refused` was nine identical arms without
            // this, which is the shape the Guide's own boundary-translation
            // recipe asks for and the one that did not scale.
            let binds = matches!(self.body.pat(arm.pat), Pat::Bind(_));
            let takes_all = owner.is_none() && (binds || matches!(self.body.pat(arm.pat), Pat::Wildcard));
            // **Nothing after an arm that takes every failure can run**, and
            // code generation, which tries the named arms by type first, ran
            // a named arm written after `_` ahead of it, and lowered a second
            // catch-all over the first. `_ => .., e if c => ..` ended at a
            // join with no result written (exit 139).
            if all_after {
                self.error(
                    "this arm is unreachable: an arm before it already handles every \
                     failure. Move it above that arm, or remove it"
                        .to_string(),
                    self.body.range(arm.body),
                );
                continue;
            }
            // **A named arm is tried before every catch-all arm**, whatever the
            // order they are written in: code generation dispatches on the
            // error's type first. Below a guarded catch-all it would run
            // ahead of it, so the order on the page would not be the order
            // the arms are tried in.
            if guarded_all && !takes_all {
                if let Some((_, ty, case)) = match self.body.pat(arm.pat) {
                    Pat::Path(r) | Pat::TupleStruct { resolution: r, .. } | Pat::Record { resolution: r, .. } => {
                        variant_case(r)
                    }
                    _ => None,
                } {
                    self.error(
                        format!(
                            "`{ty}::{case}` is tried before the guarded arm above it, \
                             because arms naming a constructor are tried before the arms \
                             that take every failure. Move it above that arm"
                        ),
                        self.body.range(arm.body),
                    );
                }
            }
            // **A guarded catch-all needs a catch-all after it.** What its
            // guard turns away goes on to the next arm that takes every
            // failure; with none after it, an error the guard refused would
            // be handled by no arm and declared by no row, and the `catch`
            // would still be counted as handling everything.
            if takes_all && arm.guard.is_some() {
                guarded_all = true;
                let rest_taken = arms[index + 1..].iter().any(|later| {
                    later.guard.is_none() && matches!(self.body.pat(later.pat), Pat::Wildcard | Pat::Bind(_))
                });
                if !rest_taken {
                    self.error(
                        "this arm handles a failure only when its guard holds, and no arm \
                         after it takes the failures the guard turns away: add a `_` arm \
                         after it, or move the condition inside the arm, as an `if`"
                            .to_string(),
                        self.body.range(arm.body),
                    );
                }
            }
            if takes_all && arm.guard.is_none() {
                all_after = true;
            }
            // **A binding over a row is a failure value.** Two types, a
            // rigid `'er`, a forgotten row, or a raise not typed yet have no
            // one layout, and the binding holds them all as a `Raised` over
            // the row; see [`Self::binding_row`].
            if owner.is_none() && binds {
                if let BindingRow::Raised(failure) = &raised_binding {
                    let failure = failure.clone();
                    everything = true;
                    self.bind_pattern(arm.pat, &failure);
                    handler = Handler::Binds(failure, self.body.pat_range(arm.pat));
                    if let Some(guard) = arm.guard {
                        self.expect(guard, &Type::Bool, "a match guard");
                    }
                    let arm_ty = self.infer(arm.body);
                    match result.clone() {
                        None => result = Some(arm_ty),
                        Some(expected) => {
                            let at = self.body.range(arm.body);
                            if self.require(&expected, &arm_ty, "catch arms disagree", at) {
                                if matches!(expected, Type::Never) {
                                    result = Some(arm_ty);
                                }
                            } else {
                                result = Some(Type::Unknown);
                            }
                        }
                    }
                    continue;
                }
                if let BindingRow::Nothing = raised_binding {
                    // What the operand raises is unknown rather than nothing,
                    // and why has been said.
                    if raised.is_empty() && self.has_a_reported_hole(inner) {
                        everything = true;
                        self.bind_pattern(arm.pat, &Type::Unknown);
                        self.infer(arm.body);
                        continue;
                    }
                    let complaint = if raised.is_empty() {
                        "this `catch` arm binds the failure, but the operand raises \
                         nothing for it to bind"
                    } else {
                        "this arm is unreachable: the arms before it handle every failure \
                         the operand raises. Remove it"
                    };
                    self.error(complaint.to_string(), self.body.range(arm.body));
                    continue;
                }
            }
            if owner.is_none() && (binds || matches!(self.body.pat(arm.pat), Pat::Wildcard)) {
                everything = true;
                if let Some(only) = raised_binding.one().filter(|_| binds) {
                    // One type, possibly at two instantiations: the binding
                    // gets one layout, so they have to be one. A `_` reads
                    // nothing and is released by the id it arrived with, so
                    // it needs no such rule.
                    let others: Vec<Type> = raised.iter().skip(1).map(|(_, t)| t.clone()).collect();
                    for other in others {
                        let at = self.body.pat_range(arm.pat);
                        self.require(
                            &only,
                            &other,
                            "a `catch` arm that binds the failure gives it one type, and this \
                             operand raises one error type at two instantiations; catch them \
                             in two `catch`es, or with `_`",
                            at,
                        );
                    }
                    self.bind_pattern(arm.pat, &only);
                    handler = Handler::Binds(only.clone(), self.body.pat_range(arm.pat));
                }
                // A `_` after a binding arm that turned some failures away
                // does not loosen what the binding was promised: a raise typed
                // later still has to arrive at the binding's type, since the
                // binding may be the arm that reads it.
                if !binds && !matches!(handler, Handler::Binds(..)) {
                    handler = Handler::Everything;
                }
                if let Some(guard) = arm.guard {
                    self.expect(guard, &Type::Bool, "a match guard");
                }
                let arm_ty = self.infer(arm.body);
                match result.clone() {
                    None => result = Some(arm_ty),
                    Some(expected) => {
                        let at = self.body.range(arm.body);
                        if self.require(&expected, &arm_ty, "catch arms disagree", at) {
                            if matches!(expected, Type::Never) {
                                result = Some(arm_ty);
                            }
                        } else {
                            result = Some(Type::Unknown);
                        }
                    }
                }
                continue;
            }
            let Some(owner) = owner else {
                // Silent when the pattern named a constructor that did not
                // resolve: that is already reported, and saying it twice buries
                // the message that can actually be acted on.
                if !matches!(
                    self.body.pat(arm.pat),
                    Pat::Path(_) | Pat::TupleStruct { .. } | Pat::Record { .. } | Pat::Missing
                ) {
                    self.error(
                        "a `catch` arm has to name an error constructor, since it is the \
                         constructor's type that says which errors are handled here"
                            .to_string(),
                        self.body.range(arm.body),
                    );
                }
                continue;
            };
            if !caught.contains(&owner) {
                caught.push(owner.clone());
            }
            // **Bound at what the operand raised, arguments and all.** The
            // bare name gave every field of a generic error a fresh variable
            // that nothing tied to the raise, so `Gx::X(s, v)` over a
            // `Gx<Int>` could read `v` as a `String` and the program read
            // an integer as a pointer. Unified with *every* raise of this
            // type in the operand: one arm is compiled at one layout, so two
            // instantiations of one type cannot share it.
            //
            // **Over a forgotten row each arm starts at its own, and they are
            // compared once every arm is typed** ([`Self::one_instantiation`]).
            // Shared from the first arm, the second arm's field use met a
            // type the first had decided, and the unifier's "expected
            // `String`, found `Int`" blamed whichever arm came second, naming
            // neither the rule nor the arm that decided it.
            let shared = arm_types.iter().find(|(o, _)| o == &owner).map(|(_, t)| t.clone());
            let arm_ty = match shared.filter(|_| !opaque) {
                Some(ty) => ty,
                None => {
                    let (ty, _) = self.instantiate_declared(home.as_ref(), &owner);
                    arm_types.push((owner.clone(), ty.clone()));
                    ty
                }
            };
            if opaque {
                instances.push((owner.clone(), arm_ty.clone(), self.body.pat_range(arm.pat)));
            }
            let raises_of_owner: Vec<Type> = self.demanded[before..operand_end]
                .iter()
                .filter(|d| d.clause == Clause::Raises)
                .filter_map(|d| match &d.row {
                    Type::Row { fields, .. } => Some(fields),
                    _ => None,
                })
                .flatten()
                .filter(|(label, _)| label == &owner)
                .map(|(_, ty)| ty.clone())
                .collect();
            // Only a second raise can disagree, since `arm_ty` starts fresh:
            // one `catch` arm is compiled at one layout, so it cannot handle
            // two instantiations of one type.
            for ty in raises_of_owner {
                let at = self.body.pat_range(arm.pat);
                self.require(
                    &arm_ty,
                    &ty,
                    "a `catch` arm handles one instantiation of a type, and this operand \
                     raises two; catch them with `_`, or in two `catch`es",
                    at,
                );
            }
            self.caught.insert(arm.pat, arm_ty.clone());
            if opaque && matches!(&arm_ty, Type::Adt { args, .. } if !args.is_empty()) {
                self.opaque_arms.push((arm_ty.clone(), self.body.pat_range(arm.pat)));
            }
            if let Handler::Named(named) = &mut handler {
                named.push((owner.clone(), arm_ty.clone(), self.body.pat_range(arm.pat)));
            }
            self.bind_pattern(arm.pat, &arm_ty);
            if let Some(guard) = arm.guard {
                self.expect(guard, &Type::Bool, "a match guard");
            }
            let arm_ty = self.infer(arm.body);
            match result.clone() {
                None => result = Some(arm_ty),
                Some(expected) => {
                    let range = self.body.range(arm.body);
                    if self.require(&expected, &arm_ty, "catch arms disagree", range) {
                        if matches!(expected, Type::Never) {
                            result = Some(arm_ty);
                        }
                    } else {
                        result = Some(Type::Unknown);
                    }
                }
            }
        }

        self.one_instantiation(&instances, range);

        // A raise whose type is not known yet is asked about later; what this
        // `catch` would do with it is recorded for then. Only for a raise in
        // this body: one inside a closure in the operand leaves that closure,
        // not this `catch`'s operand.
        let depth = self.lambdas.len();
        for pending in &mut self.pending_raises[pending_before..pending_after] {
            if pending.depth == depth {
                pending.handlers.push(match &handler {
                    Handler::Everything => Handler::Everything,
                    Handler::Binds(ty, at) => Handler::Binds(ty.clone(), *at),
                    Handler::Named(arms) => Handler::Named(arms.clone()),
                });
            }
        }

        // Naming a type commits to all of it. A partially handled type would
        // have to stay in the row *and* divert some of its variants, so the
        // signature would say it can still leave while the reader sees it
        // handled — the subtraction is only honest if it is total.
        //
        // Unless a `_` arm is there to take the rest, which is what makes
        // `catch { NotFound => .., _ => .. }` the ordinary shape it looks like.
        // Then what is left is taken, and an arm that repeats another is still
        // an arm that never runs: skipping these altogether accepted
        // `E::A => 1, E::A => 2, _ => 3`.
        for owner in &caught {
            let mine: Vec<khora_hir::body::MatchArm> = arms
                .iter()
                // An arm after a catch-all was never bound, and has been
                // called unreachable already.
                .filter(|a| self.caught.contains_key(&a.pat))
                .filter(|a| {
                    matches!(self.body.pat(a.pat),
                        Pat::Path(r)
                        | Pat::TupleStruct { resolution: r, .. }
                        | Pat::Record { resolution: r, .. }
                            if variant_case(r).is_some_and(|(_, t, _)| &t == owner))
                })
                .cloned()
                .collect();
            // At the instantiation the arms were bound at: `Gx<Bool>`'s
            // payload has two cases to name, and a bare `Gx`'s has none.
            let at = mine.first().and_then(|a| self.caught.get(&a.pat)).cloned();
            self.coverage.push(crate::check::Coverage {
                scrutinee: at.unwrap_or_else(|| Type::adt(owner)),
                arms: mine,
                range,
                of_catch: true,
                rest_taken: everything,
            });
        }

        // The bodies stand in for the operand's value, so the whole expression
        // has one type whichever way it went.
        //
        // **That type is the join, and an operand that never finishes adds
        // nothing to it.** `(raise X) catch { X => 7 }` is typed from the
        // arm: returning the operand's `Never` told code generation the
        // expression has no value, so it kept no slot for the arm's `7`, and
        // used as a value the `catch` read 0.
        let mut joined = value.clone();
        if let Some(handled) = result.clone() {
            self.require(&value, &handled, "a `catch` arm", range);
            if matches!(self.unifier.shallow(&value), Type::Never) {
                joined = handled;
            }
        }

        // **A raise not typed yet may be the one these arms name.** Its
        // demand carries no entry until `settle_raises` types it, so an
        // operand whose only `E3` is a `raise x` with `x` typed a line later
        // read as raising nothing, and the `catch` was refused for naming
        // `E3` -- including the outer `catch` around an inner arm's `raise
        // x`. Where such a tail is in the operand, the question waits for
        // [`Self::check_bound_tails`], when the tail says what it carries.
        let unsolved: Vec<Type> = self.demanded[before..operand_end]
            .iter()
            .filter(|d| d.clause == Clause::Raises)
            .filter_map(|d| match &d.row {
                Type::Row { tail: Some(t), .. } if self.is_derived_or_pending(t) => Some(*t.clone()),
                _ => None,
            })
            .collect();

        // Subtract. The demand stays even when nothing is left of its row: it
        // is also what checks that the call wore its `!`, and a `catch` does
        // not excuse the mark — control still leaves the operand.
        let from_arms: Vec<Demand> = self.demanded.split_off(operand_end);
        let window: Vec<Demand> = self.demanded.split_off(before);
        let caught_arms: Vec<(String, Type, TextRange)> = match &handler {
            Handler::Named(arms) => arms.clone(),
            Handler::Everything | Handler::Binds(..) => Vec::new(),
        };
        let mut names = Vec::new();
        // Whether the named arms left nothing of any row: no label and no
        // tail. Published for code generation, which seals the way out of
        // such a `catch`.
        let mut total = !everything;
        let kept: Vec<Demand> = window
            .into_iter()
            .map(|mut demand| {
                if demand.clause == Clause::Raises {
                    if let Type::Row { fields, tail } = &demand.row {
                        names.extend(fields.iter().map(|(l, _)| l.clone()));
                        if everything {
                            // Tail and all: that is the difference between this
                            // and any number of named arms.
                            demand.row = Type::row(Vec::new(), None);
                        } else {
                            let left: Vec<(String, Type)> = fields
                                .iter()
                                .filter(|(l, _)| !caught.contains(l))
                                .cloned()
                                .collect();
                            if !left.is_empty() || tail.is_some() {
                                total = false;
                            }
                            // A tail that stands for a raise not typed yet
                            // (in the operand, or in a closure it calls) is
                            // still to be decided; what leaves the `catch`
                            // is that, less what these arms name, worked out
                            // once it is known.
                            let tail = match tail.as_deref() {
                                Some(t) if !caught_arms.is_empty() && self.is_derived_or_pending(t) => {
                                    let out = self.unifier.fresh();
                                    self.derived_tails.push(DerivedTail::Caught {
                                        out: out.clone(),
                                        source: t.clone(),
                                        arms: caught_arms.clone(),
                                    });
                                    Some(out)
                                }
                                other => other.cloned(),
                            };
                            demand.row = Type::row(left, tail);
                        }
                    } else {
                        total = false;
                    }
                }
                demand
            })
            .collect();
        self.demanded.extend(kept);
        // What the arms raise passes through untouched, to whatever encloses
        // this `catch`.
        self.demanded.extend(from_arms);
        // Any error type can arrive under `Opaque`, so the named arms are
        // never all of it, whatever they cover.
        if opaque {
            total = false;
        }
        if total && !caught.is_empty() {
            self.total_catches.insert(inner);
        }

        if !opaque && !unsolved.is_empty() {
            // Every named arm, whatever arm follows: a `_` after them makes
            // the handler `Everything`, and the arms are still compiled at
            // the type each was bound.
            let arms: Vec<(Type, TextRange)> = arms
                .iter()
                .filter_map(|arm| Some((self.caught.get(&arm.pat)?.clone(), self.body.pat_range(arm.pat))))
                .filter(|(ty, _)| matches!(ty, Type::Adt { args, .. } if !args.is_empty()))
                .collect();
            if !arms.is_empty() {
                self.late_arms.push(crate::check::LateArms { arms, tails: unsolved.clone() });
            }
        }
        for owner in &caught {
            if opaque || names.contains(owner) {
                continue;
            }
            if !unsolved.is_empty() {
                self.named_late.push((owner.clone(), unsolved.clone(), inner, range));
            } else if !self.has_a_reported_hole(inner) {
                self.error(format!("nothing in this expression raises `{owner}`"), range);
            }
        }

        joined
    }

    /// What a binding arm in this `catch` is bound as: the one error type
    /// the operand raises, or a `Raised` over everything that can reach the
    /// binding.
    ///
    /// **Bare only when there is exactly one layout to give it.** The
    /// operand raises one type, and every tail its rows end in is an ordinary
    /// open one. Those tails are closed here: binding at one type is a promise
    /// that nothing else arrives, so a closure widened after this `catch` is
    /// refused where it is widened. Leaving them open let `f = fn () =>
    /// checkout(0)!` widen `f` after the binding was typed `PaymentError`,
    /// and an `InventoryError` was read as one (exit 139).
    ///
    /// **Anything else is a `Raised`, tails included**: two types, a rigid
    /// `'er`, a forgotten row, a raise not typed yet, or a `raise` of a
    /// failure value in the operand, whose context only a `Raised` can keep.
    /// So is a binding after named arms that narrow two types to one, so that
    /// a failure's context survives the narrowing. A type leaves the
    /// binding's row only when the named arms take every case of it,
    /// unguarded and with irrefutable fields; a type merely named still has
    /// cases that reach the binding.
    ///
    /// **No tail is dropped.** An ordinary open tail beside a rigid `'er` or
    /// a tail still to be solved is closed, as in the one-type case; the
    /// others stay the row's rest. Dropping the `'er` sent the caller's errors
    /// out of a function that never declared them (exit 134).
    fn binding_row(
        &mut self,
        raised: &[(String, Type)],
        labels: &[String],
        arms: &[khora_hir::body::MatchArm],
        before: usize,
        operand_end: usize,
        range: TextRange,
    ) -> BindingRow {
        if !arms.iter().any(|a| matches!(self.body.pat(a.pat), Pat::Bind(_))) {
            return BindingRow::Nothing;
        }
        fn irrefutable(body: &khora_hir::body::Body, pat: khora_hir::body::PatId) -> bool {
            match body.pat(pat) {
                Pat::Wildcard | Pat::Bind(_) => true,
                Pat::Tuple(items) => items.iter().all(|p| irrefutable(body, *p)),
                _ => false,
            }
        }
        // The types the named arms take whole.
        let mut owners: Vec<(Option<khora_hir::ModulePath>, String)> = Vec::new();
        for arm in arms {
            if let Pat::Path(r) | Pat::TupleStruct { resolution: r, .. } | Pat::Record { resolution: r, .. } =
                self.body.pat(arm.pat)
            {
                if let Some((home, owner, _)) = variant_case(r) {
                    if !owners.iter().any(|(_, o)| o == &owner) {
                        owners.push((home, owner));
                    }
                }
            }
        }
        let mut covered: Vec<String> = Vec::new();
        for (home, owner) in owners {
            let cases: Vec<String> =
                self.types.variants_of(home.as_ref(), &owner).into_iter().map(|v| v.name.clone()).collect();
            let taken: Vec<String> = arms
                .iter()
                .filter(|a| a.guard.is_none())
                .filter_map(|a| {
                    let (r, whole) = match self.body.pat(a.pat) {
                        Pat::Path(r) => (r, true),
                        Pat::TupleStruct { resolution: r, fields } => {
                            (r, fields.iter().all(|p| irrefutable(self.body, *p)))
                        }
                        Pat::Record { resolution: r, fields } => {
                            (r, fields.iter().all(|(_, p)| irrefutable(self.body, *p)))
                        }
                        _ => return None,
                    };
                    let (_, t, case) = variant_case(r)?;
                    (whole && t == owner).then_some(case)
                })
                .collect();
            if !cases.is_empty() && cases.iter().all(|c| taken.contains(c)) {
                covered.push(owner);
            }
        }
        let left: Vec<(String, Type)> = raised.iter().filter(|(l, _)| !covered.contains(l)).cloned().collect();

        // Every tail the operand's rows end in, and whether a failure value
        // is raised in it.
        let mut tails: Vec<(Type, TextRange)> = Vec::new();
        let mut reraises = false;
        for demand in &self.demanded[before..operand_end] {
            if demand.clause != Clause::Raises {
                continue;
            }
            let Type::Row { fields, tail } = &demand.row else { continue };
            if self.raised_raises.contains(&demand.range) && (!fields.is_empty() || tail.is_some()) {
                reraises = true;
            }
            if let Some(t) = tail {
                let t = self.unifier.shallow(t);
                if matches!(&t, Type::Row { fields, tail: None } if fields.is_empty()) {
                    continue;
                }
                if !tails.iter().any(|(seen, _)| seen == &t) {
                    tails.push((t, demand.range));
                }
            }
        }
        let plain = |s: &Self, t: &Type| matches!(t, Type::Var(_)) && !s.is_derived_or_pending(t);
        let opaque = left.iter().any(|(_, t)| crate::is_std_opaque(t));

        if labels.len() == 1 && !opaque && !reraises && tails.iter().all(|(t, _)| plain(self, t)) {
            for (t, _) in &tails {
                let _ = self.unifier.unify(t, &Type::empty_row());
            }
            // **The named arms took every case of the one type**: nothing
            // reaches the binding, which is the arm after a catch-all again.
            if left.is_empty() {
                return BindingRow::Nothing;
            }
            return match raised.first() {
                Some((_, ty)) => BindingRow::One(ty.clone()),
                None => BindingRow::Nothing,
            };
        }
        if left.is_empty() && tails.is_empty() {
            return BindingRow::Nothing;
        }

        let (plains, mut rests): (Vec<_>, Vec<_>) = tails.into_iter().partition(|(t, _)| plain(self, t));
        if rests.is_empty() {
            // Only ordinary open tails: they are the row's rest, one rest.
            let mut plains = plains.into_iter();
            if let Some(first) = plains.next() {
                for (p, _) in plains {
                    let _ = self.unifier.unify(&first.0, &p);
                }
                rests.push(first);
            }
        } else {
            for (p, _) in plains {
                let _ = self.unifier.unify(&p, &Type::empty_row());
            }
        }
        let rigid: Vec<Type> = rests
            .iter()
            .map(|(t, _)| t.clone())
            .filter(|t| matches!(t, Type::Param(name) if name.starts_with('\'')))
            .collect();
        if let [first, second, ..] = rigid.as_slice() {
            self.error(
                format!(
                    "this `catch` binds the errors of both `{first}` and `{second}`, and one \
                     failure value can follow only one of them; catch the errors of one of \
                     them where they are raised"
                ),
                range,
            );
            let keep = first.clone();
            rests.retain(|(t, _)| !matches!(t, Type::Param(name) if name.starts_with('\'')) || t == &keep);
        }
        let rest = self.join_tails(rests);
        let row = self.settle_error_row(&Type::row(left, rest), range);
        BindingRow::Raised(crate::raised_of(row))
    }
}

/// What a binding arm in a `catch` is bound as; see
/// [`Checker::binding_row`].
enum BindingRow {
    /// No binding arm, or nothing it could receive.
    Nothing,
    /// The one error type the operand raises.
    One(Type),
    /// A failure value over everything that reaches the binding.
    Raised(Type),
}

impl BindingRow {
    /// The bare type, for the one-type case.
    fn one(&self) -> Option<Type> {
        match self {
            BindingRow::One(ty) => Some(ty.clone()),
            BindingRow::Nothing | BindingRow::Raised(_) => None,
        }
    }
}

impl<'a> Checker<'a> {
    /// The type of a `${..}` hole: `String`, if the value can be shown.
    ///
    /// **Resolved against the value's type, not the module's imports.** The
    /// hole is the use; `Show` is never written, so requiring it in scope would
    /// mean a lint calling the import unused and removing it breaking the
    /// build — the trap trait bounds were just taken out of.
    ///
    /// Recorded as an instantiation of `Show::show` with the value's type as
    /// its `Self`, which is exactly the shape an ordinary trait call takes, so
    /// monomorphization picks the impl by the route it already has and code
    /// generation finds the symbol where it finds every other one.
    fn shown(&mut self, site: ExprId, value: ExprId, range: TextRange) -> Type {
        let ty = self.infer(value);
        let settled = self.unifier.zonk(&ty);

        // Nothing to say about a type inference has not worked out. The
        // `Unknown` audit reports the ones that never do, and complaining here
        // as well would blame the message for the expression inside it.
        if matches!(settled, Type::Unknown | Type::Var(_) | Type::Never) {
            return Type::Str;
        }

        // **A hole that already holds a `String` needs nothing.** Not the
        // call, which `impl Show for String` would answer with the string
        // itself, and not the requirement either: a message made of text
        // should work in a file that has never heard of `Show`, which is most
        // files. Recording no instantiation is what tells code generation to
        // use the value where it stands.
        if matches!(settled, Type::Str) {
            return Type::Str;
        }

        // **A name that did not resolve is not a `Show` problem either.**
        // `Type::Adt`'s `home` is `None` exactly when the name failed to
        // resolve, and that failure has already been reported by the pass that
        // found it. Saying anything more here — that the phantom has no
        // `Show`, or that it should be imported — is a second error for one
        // mistake, in the voice of the wrong pass.
        if self.unresolved_adt(&settled) {
            return Type::Str;
        }

        // **The hole calls `Show::show` by that name**, so in a file whose
        // `Show` is its own it calls that trait: see `operand_trait_refusal`.
        let lead = format!("a `${{..}}` hole shows `{settled}`");
        let answered = self.satisfies(SHOW, &settled);
        if let Some(message) = self.operand_trait_refusal(SHOW, "show", &lead, &settled, answered) {
            self.error(message, range);
            return Type::Str;
        }

        if !self.satisfies(SHOW, &settled) {
            // **A type this file never imported has no impls here either**,
            // and "no `Show`" is then a sentence about the wrong thing. A
            // module returning a `Decimal` and a caller printing it was told
            // ``Decimal` has no `Show` ... Write `derive(Show)` on it, or
            // `impl Show for Decimal`` — false, since `std::decimal` writes
            // that impl, and unfollowable, since the suggested `impl` names a
            // type that is not in scope either. The fix was
            // `import std::decimal::{Decimal}`, which the message never
            // mentioned. `why_no_field` has said the true thing for a field
            // read for a long time; this says it too.
            let message = match (self.under_a_second_name(&settled), self.undeclared_adt(&settled)) {
                (Some((whose, instead)), _) => {
                    format!("`{whose}` is not in scope here, so nothing is known about its `Show`: {instead}")
                }
                (None, Some(name)) => format!(
                    "`{name}` is not in scope here, so nothing is known about its `Show` \
                     — add it to an `import`"
                ),
                // **A generic whose impl is conditional fails at its
                // argument.** `Show for Option<A>` exists and is written
                // `impl<A: Show>`, so `Option<Count>` has no `Show` exactly
                // when `Count` has none -- and naming the outer type sends the
                // reader to fix a type they do not own. Both suggestions were
                // then impossible: `derive(Show)` needs a declaration site
                // `Option` does not have here, and `impl Show for
                // Option<Count>` is refused twice over, once for a receiver
                // that is `Option<A>` and once because `std` already wrote the
                // only impl a program may have. `derive(Show)` on `Count` is
                // the whole fix.
                (None, None) => match self.unshowable_argument(&settled) {
                    Some(argument) => format!(
                        "`{settled}` has no `Show` because `{argument}` has none, so it \
                         cannot go in a `${{..}}` hole. Write `derive(Show)` on \
                         `{argument}`, or `impl Show for {argument}`"
                    ),
                    None => format!(
                        "`{settled}` has no `Show`, so it cannot go in a `${{..}}` hole. \
                         Write `derive(Show)` on it, or `impl Show for {settled}`"
                    ),
                },
            };
            self.error(message, range);
            return Type::Str;
        }

        let key = format!("{SHOW}::show");
        if let Some(signature) = self.types.signatures.get(key.as_str()).cloned() {
            let (_, type_args) =
                self.unifier.instantiate_with(&signature.generics, &signature.as_fn());
            // `Self` first, as every trait call carries it.
            if let Some(first) = type_args.first() {
                let _ = self.unifier.unify(first, &settled);
            }
            self.instantiations.insert(site, (key, type_args));
        }

        Type::Str
    }

    /// The type of what a `for` loop pulls from: its operand when that is an
    /// `Iterator`, and otherwise the cursor `Iterable::iter` hands back.
    ///
    /// **An `Iterator` first, and untouched.** No instantiation is recorded
    /// for one, which is what tells code generation to use the operand where
    /// it stands -- so a loop over a `List` or a `Range` is the code it was
    /// before `Iterable` existed, call for call.
    ///
    /// **Resolved against the type rather than the names in scope**, as a
    /// hole's `Show` is, and for the same reason: a loop over a `Vector`
    /// should need the imports a loop over a `List` needs. An impl in this
    /// file's view is asked first -- one the program wrote for its own type,
    /// or one it imported with `Iterable` -- and then `std::core`'s, which
    /// reach a loop and nothing else (`TypeMap::core_iterables`).
    ///
    /// Refused here, at the operand, when it is neither. Left to `next`, the
    /// refusal was "`Int` does not implement `Iterator`, which is where `next`
    /// comes from" -- about a method nobody wrote, and silent about the second
    /// way a type can be walked.
    fn walked(&mut self, site: ExprId, value: ExprId, range: TextRange) -> Type {
        let ty = self.infer(value);
        let settled = self.unifier.zonk(&ty);

        // Nothing to decide yet, or already reported: the loop's `next` is
        // where an open type has always been settled or refused.
        if matches!(settled, Type::Unknown | Type::Var(_) | Type::Never)
            || self.unresolved_adt(&settled)
        {
            return ty;
        }
        // A file that cannot see `Iterator` has been told so by the
        // desugaring (`for` needs `Step` and `Iterator`): a trait that is not
        // in this map is not in scope by name either. `Unknown` rather than
        // the operand's type, or the loop's `next` on a `Vector` -- whose
        // impls, unlike a `List`'s, do not bring `Iterator` with them -- says
        // a second thing about the same missing import.
        if !self.types.traits.traits.contains_key(ITERATOR) {
            return Type::Unknown;
        }
        if self.satisfies(ITERATOR, &settled) {
            return ty;
        }
        if let Some(cursor) = self.cursor_of(site, &settled) {
            return cursor;
        }

        let message = match self.undeclared_adt(&settled) {
            Some(name) => format!(
                "`{name}` is not in scope here, so nothing is known about whether a `for` \
                 can walk it -- add it to an `import`"
            ),
            None if self.iterable_is_a_namesake() && self.core_cursor(&settled).is_some() => {
                self.namesake_iterable_refusal(&settled)
            }
            None => format!(
                "a `for` walks an `Iterator` or an `Iterable`, and `{settled}` is neither. \
                 `List`, `Range`, `Vector`, `Array`, `Map` and `Dict` are, and a type of your \
                 own is once it implements `Iterator` (it is its own cursor) or `Iterable` \
                 (it hands out a cursor)"
            ),
        };
        self.error(message, range);
        Type::Unknown
    }

    /// Records `Iterable::iter` as `site`'s callee, at `of`, and answers the
    /// cursor's type; `None` when `of` has no `Iterable` of `std::core`'s.
    ///
    /// **The trait's key, with `Self` as its argument, as a hole records
    /// `Show::show`.** Monomorphization then picks the impl by the type's
    /// declaring module. The impl's own key, `Iterable#Vector::iter`, names no
    /// module, and a program with its own `Vector` and its own impl has a body
    /// under the same key -- which the lookup by key finds first.
    ///
    /// **The cursor's type from the impl's signature**, so it arrives as the
    /// concrete `VectorItems<A>` rather than a projection. A type parameter
    /// bounded `C: Iterable` has no impl, and gets the trait's signature and
    /// the projection `C::Cursor`. That loop is still refused, at its `next`,
    /// for the reason a loop over a bare `I: Iterator` is: `C::Cursor::Effects`
    /// is the caller's choice, and a pure function cannot assume it empty.
    fn cursor_of(&mut self, site: ExprId, of: &Type) -> Option<Type> {
        let key = format!("{ITERABLE}::iter");
        let signature = match of {
            Type::Param(_) | Type::Assoc { .. } => {
                if !self.satisfies(ITERABLE, of) {
                    return None;
                }
                self.types.signatures.get(key.as_str()).cloned()?
            }
            // The key below would name this file's own trait, and its
            // signature and impls are what the call would be checked and
            // emitted against; `walked` says so.
            _ if self.iterable_is_a_namesake() => return None,
            _ => self.core_cursor(of)?,
        };
        let (ty, _) = self.unifier.instantiate_with(&signature.generics, &signature.as_fn());
        let Type::Fn { params, ret, .. } = ty else { return None };
        let receiver = params.first()?;
        self.unifier.unify(receiver, of).ok()?;
        // `Iterable` takes no parameters and `iter` none of its own, so
        // `Self` is the whole of what the trait's key is instantiated at.
        self.instantiations.insert(site, (key, vec![of.clone()]));
        Some(*ret)
    }

    /// The `iter` signature of the impl of `std::core`'s `Iterable` for `of`,
    /// matched by the type's declaring module as well as its name.
    ///
    /// One in this file's view first -- a program's own impl of `std`'s trait
    /// for its own type, or one it imported with the trait -- and then the
    /// ones every loop can reach (`TypeMap::core_iterables`).
    fn core_cursor(&self, of: &Type) -> Option<Signature> {
        let core = khora_hir::ModulePath::new(vec!["std".to_string(), "core".to_string()]);
        let fits = |imp: &traits::ImplDef| {
            imp.trait_home.as_ref() == Some(&core)
                && unify::match_params(&imp.self_type, of, &imp.generics, &mut HashMap::new())
        };
        let in_view = self
            .types
            .traits
            .impls
            .iter()
            .filter(|imp| imp.trait_name == ITERABLE)
            .find(|imp| fits(imp))
            .and_then(|imp| {
                let own = traits::method_key(&imp.trait_key, &imp.head()?, "iter");
                self.types.method_signature(&own, &imp.self_type).cloned()
            });
        in_view.or_else(|| {
            self.types
                .core_iterables
                .iter()
                .find(|(imp, _)| fits(imp))
                .map(|(_, signature)| signature.clone())
        })
    }

    /// Whether `Iterable` here names a trait other than `std::core`'s.
    fn iterable_is_a_namesake(&self) -> bool {
        let core = khora_hir::ModulePath::new(vec!["std".to_string(), "core".to_string()]);
        self.types.homes.of(ITERABLE).is_some_and(|(home, _)| home != core)
    }

    /// Whether `name` here is a trait other than the `std::core` trait of
    /// that name, in a program that compiles `std::core`; see
    /// [`crate::TypeMap::shadowed_core_traits`].
    fn names_another_trait(&self, name: &str) -> bool {
        self.types.shadowed_core_traits.iter().any(|t| t == name)
    }

    /// Why a loop over one of `std`'s collections is refused in a file whose
    /// `Iterable` is another trait.
    ///
    /// **From where the other trait came.** A file that imports another
    /// module's `Iterable` was told to rename "this file's `Iterable`", which
    /// it does not have; the fix there is the import line.
    fn namesake_iterable_refusal(&self, settled: &Type) -> String {
        let declared_here = match (self.types.homes.of(ITERABLE), &self.types.module) {
            (Some((home, _)), Some(here)) => &home == here,
            _ => false,
        };
        let walks = format!("a `for` walks `{settled}` through `std::core`'s `Iterable`");
        match self.types.homes.of(ITERABLE) {
            Some((home, _)) if !declared_here => format!(
                "{walks}, and this file imports another `Iterable`, from `{home}`, which the \
                 loop would call instead. Leave `Iterable` out of that import, or walk \
                 `{settled}` from a module that does not import it"
            ),
            _ => format!(
                "{walks}, and this file declares an `Iterable` of its own, which the loop \
                 would call instead. Rename this file's `Iterable`, or walk `{settled}` from a \
                 module that does not declare one"
            ),
        }
    }

    /// Why the hole or operator `lead` describes may not call
    /// `trait_name::method` on `ty` here, or `None` when it may.
    ///
    /// `answered` says whether this file's `trait_name` answers for `ty`.
    ///
    /// **What this prevents: a call to the wrong trait, or to the right one
    /// at a shape it does not have.** A hole calls `Show::show`, `==` calls
    /// `Eq::eq` and `<` calls `Ord::cmp`, by those names, so in a module with
    /// its own `Show` they call the module's. Two refusals follow, and only
    /// two:
    ///
    /// - **Ambiguous**: `std::core`'s trait answers for `ty` too (`${1}`, or a
    ///   type that derives `std`'s `Show`), or nothing does. The program
    ///   meant one of two traits and nothing says which.
    /// - **Another shape**: the module's trait declares the method other than
    ///   as `std::core`'s does, so the call would pass arguments it does not
    ///   take. Asked whether `std` is compiled or not, so a program means the
    ///   same with and without it.
    ///
    /// Otherwise the module's own trait answers alone, and is what runs, as
    /// it is with no `std` compiled.
    pub(super) fn operand_trait_refusal(
        &self,
        trait_name: &str,
        method: &str,
        lead: &str,
        ty: &Type,
        answered: bool,
    ) -> Option<String> {
        if self.names_another_trait(trait_name) {
            let std_answers = !matches!(ty, Type::Param(_))
                && crate::traits::Traits {
                    impls: self.types.shadowed_core_impls.clone(),
                    ..Default::default()
                }
                .find(trait_name, ty)
                .is_some();
            if std_answers || !answered {
                let lead = format!("{lead} through `std::core`'s `{trait_name}`");
                return Some(self.namesake_refusal(trait_name, &lead));
            }
        }
        self.own_shape_refusal(trait_name, method, lead)
    }

    /// Why this file's own `trait_name` cannot stand where `lead` calls it:
    /// its `method` is not declared as `std::core`'s is. `None` for
    /// `std::core`'s own trait, or a matching one.
    fn own_shape_refusal(&self, trait_name: &str, method: &str, lead: &str) -> Option<String> {
        let def = self.types.traits.traits.get(trait_name)?;
        let home = def.home.as_ref()?;
        if home.segments() == ["std", "core"] {
            return None;
        }
        let declared = self.types.signatures.get(format!("{trait_name}::{method}").as_str())?;
        let me = Type::Param("Self".to_string());
        let (params, ret, spelled): (Vec<Type>, fn(&Type) -> bool, &str) = match trait_name {
            "Eq" => (vec![me.clone(), me], |t| *t == Type::Bool, "eq(self, other: Self) -> Bool"),
            "Ord" => (
                vec![me.clone(), me],
                |t| matches!(t, Type::Adt { name, args, .. } if name == "Ordering" && args.is_empty()),
                "cmp(self, other: Self) -> Ordering",
            ),
            "Show" => (vec![me], |t| *t == Type::Str, "show(self) -> String"),
            "Hash" => (vec![me], |t| *t == Type::Int, "hash(self) -> Int"),
            _ => return None,
        };
        let generics_ok = declared.generics.len() == 1;
        if generics_ok && declared.params == params && ret(&declared.ret) {
            return None;
        }
        let module = home.segments().join("::");
        Some(format!(
            "{lead} by calling `{trait_name}::{method}` as `{spelled}`, and the `{trait_name}` \
             here, from `{module}`, declares `{method}` otherwise. Declare it as `{spelled}`, \
             or rename this `{trait_name}`"
        ))
    }

    /// Why a hole or an operator is refused in a file whose `trait_name` is
    /// another trait than `std::core`'s; `lead` says what reaches for it.
    ///
    /// **From where the other trait came**, as a loop's refusal says it: a
    /// file that imports another module's trait has no trait of its own to
    /// rename, and the fix there is the import line.
    fn namesake_refusal(&self, trait_name: &str, lead: &str) -> String {
        let declared_here = match (self.types.homes.of(trait_name), &self.types.module) {
            (Some((home, _)), Some(here)) => &home == here,
            _ => false,
        };
        match self.types.homes.of(trait_name) {
            Some((home, _)) if !declared_here => format!(
                "{lead}, and this file imports another `{trait_name}`, from `{}`, which \
                 would be called instead. Leave `{trait_name}` out of that import, or write \
                 this in a module that does not import it",
                home.segments().join("::")
            ),
            _ => format!(
                "{lead}, and this file declares its own `{trait_name}`, which would be called \
                 instead. Rename this file's `{trait_name}`, or write this in a module that \
                 does not declare one"
            ),
        }
    }
}


/// What an update's base is, as far as taking fields from it goes.
enum UpdateBase {
    /// A type with a name, which may or may not be a record.
    Named(String),
    /// A variable inference has not solved yet.
    Later,
    /// Something that can never be a record, whatever it is instantiated at.
    NotARecord,
    /// Already reported, or never produces a value.
    Reported,
}

/// Which of [`UpdateBase`] `settled` is.
///
/// Exhaustive on purpose. The early return this replaces sent every type
/// without a name -- a rigid `A` among them -- down one path that checked
/// nothing, and a new `Type` form must be sorted into one of these by
/// whoever adds it, not land there by default.
fn update_base(settled: &Type) -> UpdateBase {
    match settled {
        Type::Adt { name, .. } => UpdateBase::Named(name.clone()),
        Type::Var(_) => UpdateBase::Later,
        // A projection whose owner is still being inferred may resolve to a
        // record once it is; the unifier normalizes one it can, so what
        // reaches here with a settled owner never will.
        Type::Assoc { owner, .. } => match owner.as_ref() {
            Type::Var(_) => UpdateBase::Later,
            _ => UpdateBase::NotARecord,
        },
        Type::Applied { head, .. } => match head.as_ref() {
            Type::Var(_) => UpdateBase::Later,
            _ => match traits::head_of(head) {
                Some(name) => UpdateBase::Named(name),
                None => UpdateBase::NotARecord,
            },
        },
        // **A type parameter is rigid**: the body cannot know what its caller
        // chose, so there are no fields to take from it, and a record passed
        // in as `A` is not a record here.
        Type::Param(_) => UpdateBase::NotARecord,
        Type::Int
        | Type::Fixed(_)
        | Type::Float
        | Type::Bool
        | Type::Str
        | Type::Unit
        | Type::Ptr
        | Type::Char
        | Type::Fn { .. }
        | Type::Row { .. }
        | Type::Tuple(_)
        | Type::Const(_) => UpdateBase::NotARecord,
        Type::Unknown | Type::Never => UpdateBase::Reported,
    }
}

/// Whether an update's values have been inferred yet.
#[derive(Clone, Copy)]
enum Values {
    /// Not yet: infer each against its field's type.
    Unchecked,
    /// Already, when the base was not known: compare the type each got.
    Inferred,
}

/// The module that declares `record`, as a program spells it: `std::core`.
fn home_of(record: &VariantInfo) -> String {
    record.home.as_ref().map(|h| h.segments().join("::")).unwrap_or_default()
}

/// Whether `home` is the standard library's, which no program can edit.
fn is_std(home: &str) -> bool {
    home == "std" || home.starts_with("std::")
}

/// Whether two zonked types could be made one: equal where both are known,
/// with a variable meeting anything.
///
/// Asked before unifying the arms of [`Checker::one_instantiation`], whose
/// unifier has no way to try a unification and take it back, and whose
/// refusal has to be the rule's rather than the unifier's. A function, a
/// row, an application or a projection is answered yes and left to the
/// unifier: what an error type's fields hold is data, and a false yes only
/// gives the unifier's message back.
fn could_meet(a: &Type, b: &Type) -> bool {
    let both = |x: &[Type], y: &[Type]| x.len() == y.len() && x.iter().zip(y).all(|(x, y)| could_meet(x, y));
    match (a, b) {
        (Type::Var(_) | Type::Unknown, _) | (_, Type::Var(_) | Type::Unknown) => true,
        (Type::Applied { .. } | Type::Assoc { .. } | Type::Fn { .. } | Type::Row { .. }, _)
        | (_, Type::Applied { .. } | Type::Assoc { .. } | Type::Fn { .. } | Type::Row { .. }) => true,
        (Type::Adt { name: n1, home: h1, args: a1 }, Type::Adt { name: n2, home: h2, args: a2 }) => {
            n1 == n2 && h1 == h2 && both(a1, a2)
        }
        (Type::Tuple(a1), Type::Tuple(a2)) => both(a1, a2),
        _ => a == b,
    }
}

/// Whether a written type holds a name that resolved to nothing.
///
/// `named_type` makes such a name an `Adt` with no home, which is already an
/// error where it was written; a check against it can only repeat that one.
/// Exhaustive, so a new kind of type is a decision here and not a silent no.
fn names_nothing(ty: &Type) -> bool {
    match ty {
        Type::Adt { home: None, .. } => true,
        Type::Adt { args, .. } => args.iter().any(names_nothing),
        Type::Applied { head, args } => names_nothing(head) || args.iter().any(names_nothing),
        Type::Fn { params, ret, requires, raises } => {
            params.iter().any(names_nothing)
                || names_nothing(ret)
                || names_nothing(requires)
                || names_nothing(raises)
        }
        Type::Row { fields, tail } => {
            fields.iter().any(|(_, t)| names_nothing(t)) || tail.as_deref().is_some_and(names_nothing)
        }
        Type::Tuple(items) => items.iter().any(names_nothing),
        Type::Assoc { owner, .. } => names_nothing(owner),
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
        | Type::Unknown => false,
    }
}
