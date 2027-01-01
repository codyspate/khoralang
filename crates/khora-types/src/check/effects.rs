//! Rows: what a function requires, what it raises, and where both go.
//!
//! A requirement raised inside a `with` block is discharged by it and a
//! `catch` subtracts from the failure row, so this is row subtraction with
//! diagnostics attached. `docs/design/effects.md`.
//!
//! The direction that matters: a demand travels *up* until something discharges
//! it, and reaching the top of a function that did not declare it is the error.
//! Nothing here asks what a function provides; it asks what is still owed.

use super::*;

/// One error a pending raise leaves over, with where it was raised.
#[derive(Clone)]
struct Entry {
    label: String,
    ty: Type,
    range: TextRange,
}

/// What a tail stands for once the body is known: the errors in it, and the
/// ordinary row variable it ends in, if any.
#[derive(Default, Clone)]
struct Content {
    entries: Vec<Entry>,
    rest: Option<Type>,
}

impl Content {
    /// Adds `more`, keeping one entry per label and type.
    ///
    /// **Without this a chain of diamonds doubles its entry list at every
    /// level**: a tail reached by two paths contributes its entries twice,
    /// and the level above reaches both copies twice again.
    fn absorb(&mut self, more: Content) {
        #[cfg(feature = "work-counts")]
        crate::work::note_merged_entries(more.entries.len());
        for entry in more.entries {
            if !self.entries.iter().any(|e| e.label == entry.label && e.ty == entry.ty) {
                self.entries.push(entry);
            }
        }
        if self.rest.is_none() {
            self.rest = more.rest;
        }
    }
}

/// Where one tail named in a definition takes its content from.
enum Source {
    /// The definitions of that tail: several, where unification made
    /// several tails one variable.
    Defs(Vec<usize>),
    /// A tail no definition defines: an ordinary row variable, which the
    /// content ends in.
    Rest(Type),
}

/// How one tail [`Checker::settle_raises`] solves is defined.
enum Def {
    /// A raise's own leftover: the entries, and, for a failure value raised
    /// on, the tail its row ends in, which is read like a merged member.
    Pending(Vec<Entry>, Option<Type>),
    /// The union of several tails.
    Merged(Vec<Type>),
    /// A tail less what a `catch`'s named arms take.
    Caught(Type, Vec<(String, Type, TextRange)>),
}

/// Whether `row`, as written, says that nothing is in it: no entry and no
/// tail. A variable is not that, whatever it is solved to.
fn is_closed_and_empty(row: &Type) -> bool {
    matches!(row, Type::Row { fields, tail: None } if fields.is_empty())
}

impl<'a> Checker<'a> {
    /// Closes every lambda row nothing ever asked to be wider.
    ///
    /// Run once the body is checked. A tail still unsolved here was never
    /// compared against anything, so the honest reading is "this raises and
    /// requires exactly what its body does" — which is the closed empty row on
    /// the end.
    ///
    /// **Both rows, for the same reason.** What a closure raises is a lower
    /// bound: a mock that cannot fail is usable where an operation declared to
    /// fail is wanted. What it *requires* is a lower bound too, and was not
    /// treated as one — so a body that wanted nothing could not be passed
    /// somewhere offering something, and `nursery(fn () => 1)` did not compile.
    ///
    /// Closing them here rather than leaving them open is what keeps code
    /// generation seeing the same thing it always saw: a lambda nobody widened
    /// gets the row its body produced, to the label.
    pub(crate) fn close_open_rows(&mut self) {
        let tails: Vec<Type> = std::mem::take(&mut self.open_raises)
            .into_iter()
            .chain(std::mem::take(&mut self.open_requires))
            .collect();
        for tail in tails {
            if matches!(self.unifier.shallow(&tail), Type::Var(_)) {
                let _ = self.unifier.unify(&tail, &Type::empty_row());
            }
        }
    }

    /// Requires two types to be equal, reporting `context` if they are not.
    ///
    /// `context` is a noun phrase: the mismatch supplies the detail after it,
    /// so the two read as one sentence.
    pub(super) fn require(&mut self, expected: &Type, found: &Type, context: &str, range: TextRange) -> bool {
        // A projection whose owner is not known yet defers instead of failing,
        // and is retried in `settle_projections`. Where it was written is not
        // recoverable from the unifier, so it is noted here, in the one place
        // that has both a range and a reason.
        let before = self.unifier.deferred_len();
        let outcome = self.unifier.unify(expected, found);
        for _ in before..self.unifier.deferred_len() {
            self.projections.push((range, context.to_string()));
        }
        match outcome {
            Ok(()) => true,
            Err(why) => {
                // Zonk first: a message naming `?3` instead of `Int` is useless,
                // and unification may have solved the variable on the way to
                // discovering the conflict.
                let message = match why {
                    Mismatch::Types { expected: inner, found: got } => {
                        let inner = self.unifier.zonk(&inner);
                        let got = self.unifier.zonk(&got);
                        let outer = self.unifier.zonk(expected);
                        let whole = self.unifier.zonk(found);
                        let head =
                            Mismatch::Types {
                            expected: Box::new(outer.clone()),
                            found: Box::new(whole.clone()),
                        };
                        let detail = disagreement((&outer, &whole), (&inner, &got));
                        let remedy = self.failure_for_its_error(&outer, &whole, range);
                        format!("{context}: {head}{detail}{remedy}")
                    }
                    other => {
                        let note = one_error_type_note(
                            &self.unifier.zonk(expected),
                            &self.unifier.zonk(found),
                        );
                        let remedy = self.closure_remedy(&other, expected, found, range);
                        format!("{context}: {other}{note}{remedy}")
                    }
                };
                self.error(message, range);
                false
            }
        }
    }

    /// What to write where a failure held as a `Raised` was given for the
    /// error it holds, or nothing where that is not the mistake.
    ///
    /// **What this prevents: "expected `Problem`, found `Raised<Problem>`"
    /// and no more**, which names two types and not the function between
    /// them. Reading a field of the same value said what to write.
    pub(super) fn failure_for_its_error(&self, wanted: &Type, found: &Type, range: TextRange) -> String {
        let Some(row @ Type::Row { fields, .. }) = crate::raised_row(found) else { return String::new() };
        if !fields.iter().any(|(_, error)| error == wanted) {
            return String::new();
        }
        let held = self.name_at(range);
        let written = crate::raised_written(row);
        match fields.as_slice() {
            [_] => format!(
                ". A `Raised<{written}>` holds the error and is not one; write `Raised::only({held})`{}",
                self.raised_import(found)
            ),
            _ => format!(
                ". A `Raised<{written}>` holds one of several errors; raise it into a `catch` with an \
                 arm for each, `(raise {held}) catch {{ .. }}`"
            ),
        }
    }

    /// The variable written at `range`, or `failure` where it is anything else.
    ///
    /// A function's result is reported at its whole body, so the last
    /// expression of a block stands for the block.
    fn name_at(&self, range: TextRange) -> String {
        let mut at = self.body.exprs().map(|(id, _)| id).find(|id| self.body.range(*id) == range);
        while let Some(id) = at {
            at = match self.body.expr(id) {
                Expr::Local(local) => return self.body.local(*local).name.clone(),
                Expr::Block { tail, .. } => *tail,
                _ => None,
            };
        }
        "failure".to_string()
    }

    /// What to change when a closure written here needs a capability that
    /// neither its callee hands it nor this function has.
    ///
    /// **Said as the enclosing function's row**, because that is what answers
    /// it: a closure uses a capability in scope where it is written, so once
    /// the function has it the closure does.
    ///
    /// **A function passed by its name is told to be called from a closure.**
    /// It brings its row with it, so no row on the enclosing function answers
    /// that one, and one shown would send the reader to a second refusal.
    pub(super) fn closure_remedy(&self, why: &Mismatch, expected: &Type, found: &Type, range: TextRange) -> String {
        let is_closure = self
            .body
            .exprs()
            // Inside the span as well as at it: a function's result is told at
            // its whole last expression.
            .any(|(id, expr)| matches!(expr, Expr::Lambda { .. }) && range.contains_range(self.body.range(id)));
        let Mismatch::Missing { label, .. } = why else { return String::new() };
        let (Type::Fn { requires: offered, .. }, Type::Fn { params, requires: wanted, raises, .. }) =
            (self.unifier.zonk(expected), self.unifier.zonk(found))
        else {
            return String::new();
        };
        let (Type::Row { fields: offered, .. }, Type::Row { fields: wanted, .. }) = (*offered, *wanted) else {
            return String::new();
        };
        let requires: Vec<(String, Type)> =
            wanted.into_iter().filter(|(l, _)| !offered.iter().any(|(o, _)| o == l)).collect();
        if !requires.iter().any(|(l, _)| l == label) {
            return String::new();
        }
        if !is_closure {
            let named = self
                .body
                .exprs()
                .find(|(id, expr)| matches!(expr, Expr::Path(_)) && self.body.range(*id) == range);
            let text = self.file.text(self.db);
            let (Some((site, _)), Some(name)) = (named, text.get(range.start().into()..range.end().into())) else {
                return String::new();
            };
            let names: Vec<String> = match params.len() {
                1 => vec!["x".to_string()],
                n => (1..=n).map(|i| format!("x{i}")).collect(),
            };
            let taken = names.join(", ");
            let given = if names.len() == 1 { taken.clone() } else { format!("({taken})") };
            let mark = if matches!(&*raises, Type::Row { fields, tail: None } if fields.is_empty()) { "" } else { "!" };
            // The closure alone would be refused where nothing is in scope.
            let absent: Vec<(String, Type)> =
                requires.into_iter().filter(|(l, _)| self.body.capability_at(site, l).is_none()).collect();
            let row = match absent.is_empty() {
                true => String::new(),
                false => self.remedy(Clause::Requires, &Owed { requires: absent, raises: Vec::new() }),
            };
            return format!(
                ". `{name}` passed by its name keeps its row; call it from a closure, which uses the `{label}` in \
                 scope where it is written: `fn {given} => {name}({taken}){mark}`{row}"
            );
        }
        self.remedy(Clause::Requires, &Owed { requires, raises: Vec::new() })
    }

    /// Records what a call requires of the enclosing function.
    ///
    /// The rows are instantiated with the same arguments the signature was, so
    /// a row variable in the callee becomes a fresh variable here and is
    /// solved by whatever the caller turns out to provide.
    pub(super) fn demand(
        &mut self,
        signature: &Signature,
        type_args: &[Type],
        key: &str,
        callee_site: ExprId,
        range: TextRange,
    ) {
        let mapping: HashMap<&str, Type> = signature
            .generics
            .iter()
            .map(String::as_str)
            .zip(type_args.iter().cloned())
            .collect();
        let requires = unify::substitute(&signature.requires, &mapping);
        let raises = unify::substitute(&signature.raises, &mapping);
        if is_closed_and_empty(&signature.raises) {
            self.raises_nothing.insert(callee_site);
        }
        self.demand_rows(&requires, &raises, key, Some(callee_site), range);
    }

    /// Records that `callee`, a value of a function type raising `raises`, was
    /// declared to raise nothing, if it was.
    ///
    /// **A field is asked about where it is declared.** `layer.run` of a
    /// `Layer<'er>` has the type its instantiation gives it, so a `Layer<{}>`'s
    /// says that nothing is raised where the declaration says `'er`.
    ///
    /// **And of the names a body binds, only the function's own parameters**,
    /// whose types are written in its signature. A `let` or a closure's
    /// parameter has the type it was given, where a row that was a variable is
    /// already solved: `each(pure, fn step => step()!)` was reported, and the
    /// same call with the arguments the other way round was not.
    pub(super) fn note_raises_nothing(&mut self, callee: ExprId, raises: &Type) {
        if !is_closed_and_empty(raises) {
            return;
        }
        if let Expr::Local(local) = self.body.expr(callee) {
            let mut own = self.body.params.iter().map(|pat| self.body.pat(*pat));
            if !own.any(|pat| matches!(pat, khora_hir::body::Pat::Bind(own) if own == local)) {
                return;
            }
        }
        if let Expr::Field { base, name } = self.body.expr(callee) {
            let Some(Type::Adt { name: owner, home, .. }) = self.exprs.get(base).map(|t| self.unifier.zonk(t)) else {
                return;
            };
            let declared = self.types.variants_of(home.as_ref(), &owner).into_iter().any(|variant| {
                variant.labels.iter().zip(&variant.fields).any(|(label, field)| {
                    label == name && matches!(field, Type::Fn { raises, .. } if is_closed_and_empty(raises))
                })
            });
            if !declared {
                return;
            }
        }
        self.raises_nothing.insert(callee);
    }

    /// Records what a call requires, given rows that are already instantiated.
    ///
    /// This is the form a call *through a value* uses: the rows are part of
    /// the callee's type rather than looked up from a signature, which is what
    /// lets an effectful function be passed around and called somewhere else.
    pub(super) fn demand_rows(
        &mut self,
        requires: &Type,
        raises: &Type,
        key: &str,
        callee_site: Option<ExprId>,
        range: TextRange,
    ) {
        // Before anything is subtracted: what an enclosing `with` block
        // supplies is exactly what a lambda inside it has to capture, so the
        // labels have to be read here rather than after they are discharged.
        if let (Some(site), Type::Row { fields, .. }) = (callee_site, &self.unifier.zonk(requires))
        {
            for (label, _) in fields {
                if self.handed_nearer(site, label) {
                    self.handed.insert((site, label.clone()));
                } else {
                    self.note_implicit_capture(site, label, range);
                }
            }
        }

        for (clause, row) in [(Clause::Requires, requires), (Clause::Raises, raises)] {
            // Zonked here, not later: the `installed` subtraction below needs
            // the labels, and `installed` is scoped to the `with` block this
            // call sits in — by the time `check_effects` runs, the block is
            // long gone. A row that a call's arguments have already solved is
            // known by now, which is the ordinary case; one that is still a
            // variable simply has nothing to subtract.
            let mut row = self.unifier.zonk(row);
            // **Kept before the subtraction below, and published even when
            // that leaves nothing.** What a call still has to answer is what
            // the checker needs; what the callee asked for in the first place
            // is what a reader needs, and inside a `with` block those differ by
            // exactly the capabilities the block absorbed. Recording it after
            // the loop would record the residue, and recording it only for
            // non-empty residues would drop precisely the interesting case.
            if clause == Clause::Requires {
                if let (Some(at), Type::Row { fields, .. }) = (callee_site, &row) {
                    if !fields.is_empty() {
                        self.call_rows.entry(at).or_default().declared = Some(row.clone());
                    }
                }
            }
            // Whatever an enclosing `with` block supplies is already answered
            // -- by label, and then by type for anything installed without one.
            if clause == Clause::Requires {
                if let Type::Row { fields, tail } = row.clone() {
                    let mut left: Vec<(String, Type)> = Vec::new();
                    // Labels the `with` whose binding this call helps make
                    // binds after that binding, by the binding.
                    let mut late: Vec<(usize, String)> = Vec::new();
                    let part = self.constant_part(callee_site);
                    // Labels a constant's value needs, which nothing supplies.
                    let mut in_constant: Vec<String> = Vec::new();
                    for (label, ty) in fields {
                        match part {
                            Some(khora_hir::body::ConstantPart::Value) => {
                                in_constant.push(label);
                                continue;
                            }
                            // Neither the mention's `with` nor its bindings
                            // reach a lambda written in a constant: what it
                            // needs goes in its own row.
                            Some(khora_hir::body::ConstantPart::Lambda) => {
                                left.push((label, ty));
                                continue;
                            }
                            None => {}
                        }
                        // **A label in scope has to be the right type.**
                        // Matching by name alone accepted
                        // `with { ledger: a_clock() }` against
                        // `ledger: Ledger`, and then dispatched
                        // `ledger.note(5)` to `Clock::now` -- a clean compile
                        // that ran the wrong function. Errata 54.
                        //
                        // Checked, not subtracted: a label in scope may be
                        // this function's own `with` parameter, which still
                        // has to be charged to the signature. Subtracting here
                        // emptied the published row and told `unused-capability`
                        // that a pass-through function used nothing.
                        if let Some(local) =
                            callee_site.and_then(|s| self.body.capability_at(s, &label))
                        {
                            self.check_capability_type(&label, &ty, local, range);
                        }
                        if self.installed.contains(&label) {
                            continue;
                        }
                        // `with MyDatabase { .. }` binds a handler under the
                        // path that was written, which is no label any callee
                        // asks for. What answers `db: PostgresDb` is a binding
                        // whose *type* is `PostgresDb`.
                        let by_type = callee_site
                            .is_some_and(|site| self.installed_by_type(site, &ty).is_some());
                        if by_type {
                            continue;
                        }
                        if let Some(frame) = self.bound_before(callee_site, &label) {
                            late.push((frame, label));
                            continue;
                        }
                        left.push((label, ty));
                    }
                    self.refuse_bound_later(late, range);
                    self.refuse_in_constant(key, &in_constant, range);
                    row = Type::row(left, tail.map(|t| *t));
                }
            }
            if matches!(&row, Type::Row { fields, tail } if fields.is_empty() && tail.is_none()) {
                continue;
            }
            // A row with something *in* it. A variable is not one yet — a
            // closure calling itself asks for the row it is in the middle of
            // inferring — and neither is an open tail, which says "possibly
            // more" rather than "at least one". Every lambda's row is open
            // now, because what a body raises is a lower bound; counting a
            // tail here would make every self-call demand a `!` for nothing.
            //
            // Nothing is lost by ignoring it: if the tail is later solved to
            // something with labels in it, the row itself says so, and
            // `check_effects` re-reads the row.
            let known_fallible = matches!(&row, Type::Row { fields, .. } if !fields.is_empty());

            // Published for whoever wants to *show* this rather than check it.
            // Here rather than afterwards: by the time the demand list is
            // reconciled with the signature, a `with` block or a `catch` has
            // subtracted from the row and it no longer says what the call
            // asked for. `crate::CallRows`.
            if let Some(at) = callee_site {
                let entry = self.call_rows.entry(at).or_default();
                match clause {
                    Clause::Requires => entry.requires = Some(row.clone()),
                    Clause::Raises => entry.raises = Some(row.clone()),
                }
            }

            self.demanded.push(Demand {
                fallible: clause == Clause::Raises && known_fallible,
                clause,
                row,
                range,
                callee: key.to_string(),
                site: callee_site,
            });
        }
    }

    /// Takes the failures demanded since `before` as a closure's own row.
    ///
    /// **One entry per error type, unified, not one dropped.** A body that
    /// raises `Gx<Int>` in one branch and `Gx<String>` in another has two
    /// entries labeled `Gx`, and keeping the first typed the closure as
    /// raising only that one: a `catch` built for it let the other through,
    /// and the program ended with 130 and no message. See
    /// [`Self::settle_error_row`].
    ///
    /// A closure cannot charge its failures to whoever wrote it: it may be
    /// called anywhere, and by then that function has returned. So they become
    /// part of *its* type, and the enclosing function answers only what it was
    /// asked directly.
    ///
    /// The demands stay in the list with their rows emptied rather than being
    /// removed, because they are also what checks that a fallible call wore its
    /// `!`. A closure no more excuses the mark than a `catch` does.
    pub(super) fn absorb_raises(&mut self, before: usize) -> Type {
        let window: Vec<Demand> = self.demanded.split_off(before);
        let mut fields: Vec<(String, Type)> = Vec::new();
        let mut tails: Vec<(Type, TextRange)> = Vec::new();
        let mut at = None;

        let kept: Vec<Demand> = window
            .into_iter()
            .map(|mut demand| {
                if demand.clause == Clause::Raises {
                    if let Type::Row { fields: raised, tail: rest } = self.unifier.zonk(&demand.row)
                    {
                        if !raised.is_empty() {
                            at = Some(demand.range);
                        }
                        fields.extend(raised);
                        if let Some(rest) = rest {
                            tails.push((*rest, demand.range));
                        }
                        demand.row = Type::empty_row();
                    }
                }
                demand
            })
            .collect();
        self.demanded.extend(kept);
        let tail = self.join_tails(tails);
        if let Some(tail) = &tail {
            self.owner_rows.push((tail.clone(), fields.clone()));
        }
        let row = Type::row(fields, tail);
        match at {
            Some(range) => self.settle_error_row(&row, range),
            None => row,
        }
    }

    /// The one tail a closure's row carries for the open rows its body met.
    ///
    /// **A second tail is not dropped when it stands for a raise not yet
    /// typed.** Keeping only the first charged that raise to nobody again.
    /// The same tail met twice -- a closure called twice -- is one tail.
    /// Several distinct ones, one of them this machinery's, get a fresh head
    /// defined as their union and solved by [`Self::settle_raises`].
    ///
    /// **Nor when it is a rigid `'er`.** A closure calling one function with
    /// an open row and a parameter raising `'er` kept the open tail and
    /// lost `'er`: the enclosing function needed no `+ 'er`, and an error
    /// the caller chose left through a `catch` the checker had called total
    /// (exit 134). So the closure's row ends in `'er`.
    ///
    /// **The open tails beside it are left alone, not unified with `'er`.**
    /// They belong to the closures this one calls, and what those raise is
    /// part of what this one raises, not the other way round: unifying
    /// `f`'s tail with `'er` typed `fn () => pay(1)!` -- and even
    /// `fn () => "pure"` -- as raising `'er`, so passing `f` where
    /// `raises Pay` was wanted, or calling it outside, was refused. An
    /// ordinary open tail stands for nothing raised yet, only for room to
    /// widen, so dropping it from this closure's row loses no error; the
    /// tails this machinery solves later do stand for raises, and are kept.
    ///
    /// Two different rigid tails cannot be joined, because a row ends in one;
    /// that is refused at `at` rather than one of them kept.
    ///
    /// Ordinary row variables alone keep the first, as they always have.
    pub(super) fn join_tails(&mut self, tails: Vec<(Type, TextRange)>) -> Option<Type> {
        let mut distinct: Vec<Type> = Vec::new();
        let mut rigid: Vec<(Type, TextRange)> = Vec::new();
        for (tail, at) in tails {
            let tail = self.unifier.shallow(&tail);
            let is_rigid = matches!(&tail, Type::Param(name) if name.starts_with('\''));
            if is_rigid && !rigid.iter().any(|(r, _)| r == &tail) {
                rigid.push((tail.clone(), at));
            }
            if !distinct.contains(&tail) {
                distinct.push(tail);
            }
        }
        if let Some((first, _)) = rigid.first().cloned() {
            for (other, at) in rigid.iter().skip(1) {
                self.error(
                    format!(
                        "this closure raises the errors of both `{first}` and `{other}`, and \
                         one closure's errors can follow only one of them; catch one of \
                         them inside the closure with `_`, or split it in two"
                    ),
                    *at,
                );
            }
            // The rigid tail first, so that a union defined below reads it
            // as the rest of the row; then the tails that stand for raises
            // still to be typed. Ordinary open tails are dropped.
            let mut joined: Vec<Type> = vec![first.clone()];
            for tail in distinct {
                if self.is_derived_or_pending(&tail) && !joined.contains(&tail) {
                    joined.push(tail);
                }
            }
            distinct = joined;
        }
        if distinct.len() <= 1 || !distinct.iter().any(|t| self.is_derived_or_pending(t)) {
            return distinct.into_iter().next();
        }
        let head = self.unifier.fresh();
        self.derived_tails.push(DerivedTail::Merged { head: head.clone(), members: distinct });
        Some(head)
    }

    /// Whether `tail` is one that [`Self::settle_raises`] will solve.
    pub(super) fn is_derived_or_pending(&self, tail: &Type) -> bool {
        let tail = self.unifier.shallow(tail);
        if !matches!(tail, Type::Var(_)) {
            return false;
        }
        self.pending_raises.iter().any(|p| self.unifier.shallow(&p.tail) == tail)
            || self.derived_tails.iter().any(|d| {
                let own = match d {
                    DerivedTail::Merged { head, .. } => head,
                    DerivedTail::Caught { out, .. } => out,
                };
                self.unifier.shallow(own) == tail
            })
    }

    /// Charges every `raise` whose value was not typed when it was checked.
    ///
    /// Run once the body has been inferred, when the value's type has
    /// settled. A `_` or binding arm in the raise's own body takes it (a
    /// binding arm at the binding's type); named arms take it through the
    /// [`DerivedTail::Caught`] their `catch` left in the row, at the
    /// instantiation each arm was bound at, so `Gx<Int>` raised into a
    /// `catch` built for `Gx<String>` is the refusal a typed raise gets. What
    /// nothing takes goes wherever its demand went -- the enclosing
    /// function's row or a closure's.
    ///
    /// Every definition is read before any tail is solved, so one read does
    /// not see another half settled.
    ///
    /// **A type never worked out is refused**, rather than charged to
    /// nothing: nothing can say which `catch` arm would read it, or at what
    /// layout.
    pub(crate) fn settle_raises(&mut self) {
        // What each pending raise leaves over once its own body's `catch`es
        // have had their say.
        let mut defs: Vec<(Type, Def)> = Vec::new();
        // Which definitions are raises of a forgotten row, before any
        // `catch` takes them: see `forgotten_tails`.
        let mut forgets: Vec<bool> = Vec::new();
        for pending in std::mem::take(&mut self.pending_raises) {
            let PendingRaise { ty, tail, range, handlers, .. } = pending;
            let zonked = self.unifier.zonk(&ty);
            forgets.push(matches!(crate::raised_row(&zonked).map(|r| self.unifier.zonk(r)),
                Some(Type::Row { fields, .. }) if fields.iter().any(|(_, t)| crate::is_std_opaque(t))));
            let (left, rest) = self.leftover(&ty, range, &handlers);
            defs.push((tail, Def::Pending(left, rest)));
        }
        for derived in std::mem::take(&mut self.derived_tails) {
            match derived {
                DerivedTail::Merged { head, members } => defs.push((head, Def::Merged(members))),
                DerivedTail::Caught { out, source, arms } => {
                    defs.push((out, Def::Caught(source, arms)))
                }
            }
        }

        self.forgotten_tails = self.forgotten_tails_of(&defs, &forgets);

        // Every content is read before any tail is solved, so each is read
        // from the state inference left, not from one half settled.
        let contents = self.contents_of(&defs);
        for ((own, _), content) in defs.iter().zip(contents) {
            self.solve_tail(own, content);
        }
    }

    /// The tails that a raise of a forgotten row (`Raised<Opaque>`) reaches,
    /// whether or not a `catch` on the way takes it.
    ///
    /// **What a tail carries is not enough to tell.** A `_` beside named arms
    /// takes the whole forgotten row, so the tail the operand's demand ends in
    /// solves to nothing; asked afterwards whether `Opaque` could arrive, it
    /// said no, and the named arms went unchecked. This asks before any
    /// subtraction: a raise's own tail is marked when its type is a
    /// `Raised<Opaque>`, and a merged or caught tail when any tail it reads
    /// is, to a fixed point.
    fn forgotten_tails_of(&self, defs: &[(Type, Def)], forgets: &[bool]) -> Vec<Type> {
        let mut marked: Vec<bool> = (0..defs.len()).map(|i| forgets.get(i).copied().unwrap_or(false)).collect();
        let reads: Vec<Vec<usize>> = defs
            .iter()
            .map(|(_, def)| {
                let from: Vec<&Type> = match def {
                    Def::Pending(_, rest) => rest.iter().collect(),
                    Def::Merged(members) => members.iter().collect(),
                    Def::Caught(source, _) => vec![source],
                };
                from.into_iter()
                    .flat_map(|t| match self.source_of(defs, t) {
                        Source::Defs(read) => read,
                        Source::Rest(_) => Vec::new(),
                    })
                    .collect()
            })
            .collect();
        let mut changed = true;
        while changed {
            changed = false;
            for index in 0..defs.len() {
                if !marked[index] && reads[index].iter().any(|&r| marked[r]) {
                    marked[index] = true;
                    changed = true;
                }
            }
        }
        defs.iter().zip(marked).filter(|(_, m)| *m).map(|((own, _), _)| own.clone()).collect()
    }

    /// Whether `tail` is one a raise of a forgotten row reaches. Asked of
    /// the tails a `catch` saw unsettled; see [`Self::forgotten_tails_of`].
    fn reaches_forgotten(&self, tail: &Type) -> bool {
        let here = self.unifier.shallow(tail);
        self.forgotten_tails.iter().any(|f| f == tail || self.unifier.shallow(f) == here)
    }

    /// Refuses a named `catch` arm for a type that, once every raise is
    /// typed, nothing in its operand raises after all.
    ///
    /// Run after [`Self::settle_raises`], when each tail the arm waited on
    /// stands for the errors it carries.
    ///
    /// **A tail that turns out to carry `Opaque` can carry any type**, as an
    /// operand known to raise `Opaque` can: the arm is not refused, and a
    /// generic arm over it goes to the same undecided-instantiation check
    /// ([`Self::refuse_bare_opaque`]). Settled late, the forgotten row was
    /// missed both ways -- `Pay::Declined` refused as raised by nothing, and
    /// `Gx::X(..)` compiled at an instantiation nothing decided, so the `Gx`
    /// that arrived walked past it.
    pub(crate) fn check_late_named_arms(&mut self) {
        let forgotten = |this: &Self, tails: &[Type]| tails.iter().any(|t| this.reaches_forgotten(t));
        for late in std::mem::take(&mut self.late_arms) {
            if forgotten(self, &late.tails) {
                self.opaque_arms.extend(late.arms);
            }
        }
        for (owner, tails, inner, range) in std::mem::take(&mut self.named_late) {
            if forgotten(self, &tails) || self.has_a_reported_hole(inner) {
                continue;
            }
            let raised = tails.iter().any(|t| {
                matches!(self.unifier.zonk(t), Type::Row { fields, .. }
                    if fields.iter().any(|(label, _)| *label == owner))
            });
            if !raised {
                self.error(format!("nothing in this expression raises `{owner}`"), range);
            }
        }
    }

    /// Whether something in `within` has no type because of an error already
    /// reported, so that what `within` raises is unknown.
    ///
    /// **What this prevents: a `catch` blamed for a name that did not
    /// resolve.** `users.find_name(id)! catch { UserError::NotFound(_) => .. }`
    /// without a `users` was told that nothing in it raises `UserError`, which
    /// reads as though the `catch` were wrong. What it costs: a `catch` that
    /// is wrong as well is told so only once the name is right.
    pub(super) fn has_a_reported_hole(&self, within: ExprId) -> bool {
        if self.errors.is_empty() && self.body.errors.is_empty() {
            return false;
        }
        let whole = self.body.range(within);
        self.exprs.iter().any(|(id, ty)| {
            whole.contains_range(self.body.range(*id))
                && (matches!(self.body.expr(*id), Expr::Unresolved(_) | Expr::Missing)
                    || matches!(self.unifier.zonk(ty), Type::Unknown))
        })
    }

    /// What one pending raise leaves over: nothing if a `catch` in its own
    /// body took it, else its type under its label.
    fn leftover(
        &mut self,
        ty: &Type,
        range: TextRange,
        handlers: &[Handler],
    ) -> (Vec<Entry>, Option<Type>) {
        let ty = self.unifier.zonk(ty);
        // **A failure value raised on leaves as the row it holds, tail and
        // all.** A `raise f` whose `f` was typed only later arrives here with
        // its row; every entry is raised, as `infer` does for an `f` known at
        // the `raise`, and a `_` takes all of it. The row's tail -- a rigid
        // `'er`, or a tail still to be settled -- goes too: keeping only the
        // entries let `fn f => raise f` launder a caller's `'er` out of a
        // function that declares only `Pay`, and the error reached a `catch`
        // that had no arm for it (status 134).
        if let Some(row) = crate::raised_row(&ty) {
            let row = self.unifier.zonk(row);
            let Type::Row { fields, tail } = row else { return (Vec::new(), None) };
            if handlers.iter().any(|h| matches!(h, Handler::Everything)) {
                return (Vec::new(), None);
            }
            let entries = fields.into_iter().map(|(label, ty)| Entry { label, ty, range }).collect();
            return (entries, tail.map(|t| *t));
        }
        match &ty {
            Type::Adt { .. } | Type::Param(_) => {}
            Type::Var(_) => {
                self.error(
                    "the type of this raised value was never worked out; \
                     annotate the value's type where it is bound"
                        .to_string(),
                    range,
                );
                return (Vec::new(), None);
            }
            Type::Unknown | Type::Never => return (Vec::new(), None),
            Type::Int
            | Type::Fixed(_)
            | Type::Float
            | Type::Bool
            | Type::Str
            | Type::Unit
            | Type::Ptr
            | Type::Char
            | Type::Fn { .. }
            | Type::Applied { .. }
            | Type::Row { .. }
            | Type::Tuple(_)
            | Type::Assoc { .. }
            | Type::Const(_) => {
                self.error(
                    format!(
                        "`{ty}` is not an error type, so it cannot be raised: \
                         an error type is one a `type` declaration names"
                    ),
                    range,
                );
                return (Vec::new(), None);
            }
        }
        let label = label_of(&ty);
        for handler in handlers {
            match handler {
                Handler::Everything => return (Vec::new(), None),
                // **A failure value carries this raise; it does not swallow
                // it.** The binding's row ends in this raise's own tail (see
                // `infer_catch`), so the entry solved here is what the
                // binding holds, and goes on to wherever its arm sends it.
                // Answering nothing let `catch { err => raise err }` re-raise
                // a type the function never declared.
                Handler::Binds(bound, _) if crate::raised_row(&self.unifier.zonk(bound)).is_some() => {
                    return (vec![Entry { label, ty, range }], None);
                }
                Handler::Binds(bound, at) => {
                    self.require(
                        bound,
                        &ty,
                        "a `catch` arm that binds the failure gives it one type, and this \
                         operand raises one error type at two instantiations; catch them \
                         in two `catch`es, or with `_`",
                        *at,
                    );
                    return (Vec::new(), None);
                }
                Handler::Named(_) => {
                    // Named arms are applied by the `Caught` tail the `catch`
                    // put in its place (see `infer_catch`), which also covers
                    // a raise reaching it through a closure's row; applying
                    // them here as well would report every mismatch twice.
                }
            }
        }
        (vec![Entry { label, ty, range }], None)
    }

    /// What every tail `defs` defines stands for: the least solution of the
    /// definitions, read as equations.
    ///
    /// **The definitions can form a cycle.** Each names only tails that
    /// existed before it, but unification can make an older tail and a newer
    /// one the same variable: two closures given one type --
    /// `List::Cons(k, List::Cons(w, ..))`, `same(k, w)` for a
    /// `fn same<T>(a: T, b: T)`, or `if c { k } else { w }` -- tie `w`'s
    /// `catch` tail to `k`'s pending tail. A list of middleware layers, each
    /// wrapping the one before in a `catch`, makes every layer's tail one
    /// variable, and every definition then reads every other.
    ///
    /// **So this computes a least fixed point rather than walking.** Every
    /// definition is a union, or a tail less the labels a `catch` names;
    /// both are monotone and idempotent, so the equations have a least
    /// solution, and starting from nothing and re-reading a definition
    /// whenever something it reads grows, until nothing does, reaches it --
    /// in whatever order the re-reads happen. A walk that followed paths and
    /// cut at its own had the same answer, but only by visiting every simple
    /// path: remembering a content read inside a cycle before the cycle
    /// closed kept an error out of a row and into the total-`catch` trap,
    /// and not remembering it made a twelve-layer list of handlers never
    /// finish checking.
    ///
    /// **A worklist, not rounds.** Re-reading every definition until a whole
    /// pass changed nothing cost one pass per link of a chain built against
    /// definition order, and each pass re-read everything else too: a
    /// 60-link chain beside a 60-layer handler list took 26 s. Now each
    /// definition is queued once, and again only when one it reads grows;
    /// this was chosen over condensing strongly connected components first
    /// for being one queue with nothing to get subtly wrong. That would also
    /// read each cycle's members only while their cycle is unsettled, and
    /// is the change to make if this ever shows up in a profile.
    ///
    /// **The cost is bounded.** A content only grows -- an entry added, or a
    /// first rest -- and is drawn from the entries the pending raises leave
    /// plus one rest, so it changes at most `entries + 1` times, and each
    /// change queues its readers. So there are at most
    /// `defs + (entries + 1) x edges` evaluations, where `edges` is the
    /// number of (definition, reader) pairs, and each costs a read of its
    /// sources' contents, deduplicated by `Content::absorb`'s linear scan.
    ///
    /// A `catch` arm's instantiation check -- `Gx<Int>` into an arm bound
    /// at `Gx<String>` -- runs once, after the queue is empty, on the final
    /// contents: an instantiation that reaches the arm only once another tie
    /// has carried it is still checked, a mismatch is reported once, and the
    /// checks run, and report, in the order the definitions were made.
    fn contents_of(&mut self, defs: &[(Type, Def)]) -> Vec<Content> {
        let sources: Vec<Vec<Source>> = defs
            .iter()
            .map(|(_, def)| match def {
                Def::Pending(_, rest) => rest.iter().map(|r| self.source_of(defs, r)).collect(),
                Def::Merged(members) => members.iter().map(|m| self.source_of(defs, m)).collect(),
                Def::Caught(source, _) => vec![self.source_of(defs, source)],
            })
            .collect();
        let mut value: Vec<Content> = vec![Content::default(); defs.len()];
        // Who reads each definition: re-read one only when something it
        // reads has grown.
        let mut readers: Vec<Vec<usize>> = vec![Vec::new(); defs.len()];
        for (index, from) in sources.iter().enumerate() {
            for source in from {
                match source {
                    Source::Defs(read) => {
                        for &other in read {
                            if !readers[other].contains(&index) {
                                readers[other].push(index);
                            }
                        }
                    }
                    Source::Rest(_) => {}
                }
            }
        }
        let mut queued = vec![true; defs.len()];
        let mut queue: std::collections::VecDeque<usize> = (0..defs.len()).collect();
        while let Some(index) = queue.pop_front() {
            queued[index] = false;
            let next = match &defs[index].1 {
                Def::Pending(left, _) => {
                    let mut out = Content::default();
                    out.absorb(Content { entries: left.clone(), rest: None });
                    for source in &sources[index] {
                        out.absorb(read_source(source, &value));
                    }
                    out
                }
                Def::Merged(_) => {
                    let mut out = Content::default();
                    for source in &sources[index] {
                        out.absorb(read_source(source, &value));
                    }
                    out
                }
                Def::Caught(_, arms) => {
                    let found = read_source(&sources[index][0], &value);
                    Content {
                        entries: found
                            .entries
                            .into_iter()
                            .filter(|e| !arms.iter().any(|(owner, _, _)| *owner == e.label))
                            .collect(),
                        rest: found.rest,
                    }
                }
            };
            // Contents only grow: entries are only added, and a rest, once
            // found, is kept -- as `Content::absorb` keeps the first -- so a
            // longer list or a first rest is the only change there can be,
            // and each content changes a bounded number of times.
            let mut next = next;
            if value[index].rest.is_some() {
                next.rest = value[index].rest.clone();
            }
            if next.entries.len() != value[index].entries.len()
                || next.rest.is_some() != value[index].rest.is_some()
            {
                value[index] = next;
                for &reader in &readers[index] {
                    if !queued[reader] {
                        queued[reader] = true;
                        queue.push_back(reader);
                    }
                }
            }
        }
        for (index, (_, def)) in defs.iter().enumerate() {
            let arms = match def {
                Def::Caught(_, arms) => arms,
                Def::Pending(..) | Def::Merged(_) => continue,
            };
            for entry in read_source(&sources[index][0], &value).entries {
                // Every arm naming the type, not the first: each arm was
                // given a fresh instantiation, and one left unsolved was
                // compiled as a different type from the raise, so the error
                // missed it and reached the trap for a `catch` the checker
                // had called total.
                let mine: Vec<(Type, TextRange)> = arms
                    .iter()
                    .filter(|(owner, _, _)| *owner == entry.label)
                    .map(|(_, ty, at)| (ty.clone(), *at))
                    .collect();
                for (arm_ty, at) in mine {
                    self.require(
                        &arm_ty,
                        &entry.ty,
                        "a `catch` arm handles one instantiation of a type, and this \
                         operand raises two; catch them with `_`, or in two `catch`es",
                        at,
                    );
                }
            }
        }
        value
    }

    /// Where `tail` takes its content from: the definitions of it, or, for
    /// a tail this machinery did not make, itself as the rest of the row.
    fn source_of(&self, defs: &[(Type, Def)], tail: &Type) -> Source {
        let here = self.unifier.shallow(tail);
        let mine: Vec<usize> = (0..defs.len())
            .filter(|&i| {
                let own = &defs[i].0;
                own == tail || (matches!(here, Type::Var(_)) && self.unifier.shallow(own) == here)
            })
            .collect();
        if mine.is_empty() {
            Source::Rest(tail.clone())
        } else {
            Source::Defs(mine)
        }
    }

    /// Solves one tail to what it stands for.
    ///
    /// **A tail something else has already closed is checked, not solved.**
    /// A closure passed where a signature fixes its error type -- `attempt`,
    /// `retry`, a parameter written `() -> Int raises Nf` -- has its row
    /// closed by that unification while the raise's type is still unknown,
    /// so the tail is `{}` by the time the raise is charged. Requiring `{}`
    /// to hold `Nf` refused programs whose row already said `raises Nf`, with
    /// a message saying `Nf` was not accounted for. So each entry is looked
    /// for in the row the tail ended in and in the entries the closure's row
    /// carried beside it; one found there is unified with it and adds
    /// nothing, and only one found nowhere, in a row that cannot grow, is
    /// refused.
    fn solve_tail(&mut self, own: &Type, content: Content) {
        let Content { entries, rest } = content;
        let range = entries.first().map(|e| e.range);
        let as_fields = |entries: &[Entry]| -> Vec<(String, Type)> {
            entries.iter().map(|e| (e.label.clone(), e.ty.clone())).collect()
        };
        if matches!(self.unifier.shallow(own), Type::Var(_)) {
            let rest = match rest {
                Some(rest) => rest,
                None => self.fresh_open_raises(),
            };
            let row = Type::row(as_fields(&entries), Some(rest));
            let _ = self.unifier.unify(own, &row);
            return;
        }
        let Type::Row { fields, tail } = self.unifier.zonk(own) else { return };
        let mut known = fields.clone();
        known.extend(self.carried_beside(own));
        let mut missing: Vec<Entry> = Vec::new();
        for entry in entries {
            match known.iter().find(|(label, _)| *label == entry.label) {
                Some((_, carried)) => {
                    let carried = carried.clone();
                    self.require(&carried, &entry.ty, "the error this `raise` sends", entry.range);
                }
                None => missing.push(entry),
            }
        }
        // An entry whose type is still a variable -- `attempt`'s `E` before
        // anything said what it is -- is a place for one error type, not a
        // type of its own, and the first entry nothing else carries fills it.
        let mut unfilled: Vec<Type> = known
            .iter()
            .map(|(_, ty)| self.unifier.shallow(ty))
            .filter(|ty| matches!(ty, Type::Var(_)))
            .collect();
        let mut still_missing: Vec<Entry> = Vec::new();
        for entry in missing {
            match unfilled.pop() {
                Some(place) => {
                    self.require(&place, &entry.ty, "the error this `raise` sends", entry.range);
                }
                None => still_missing.push(entry),
            }
        }
        let missing = still_missing;
        if missing.is_empty() {
            return;
        }
        match tail {
            Some(open) if matches!(self.unifier.shallow(&open), Type::Var(_)) => {
                let fresh = self.fresh_open_raises();
                let _ = self.unifier.unify(&open, &Type::row(as_fields(&missing), Some(fresh)));
            }
            _ => {
                let carried = Type::row(known, None);
                for entry in missing {
                    self.error(
                        format!(
                            "this `raise` sends `{ty}`, and the closure it is in had its error \
                             row closed to `{carried}`, which does not carry it: the row was \
                             fixed by a type this closure, or a closure that calls it, was \
                             matched against -- a parameter it is passed to, a typed `let`, \
                             or another function it was made one type with. Annotate the \
                             raised value's type where it is bound, as `{ty}`, or raise it \
                             where that type allows it",
                            ty = entry.ty
                        ),
                        range.unwrap_or(entry.range),
                    );
                }
            }
        }
    }

    /// A fresh row tail, closed to `{}` by `close_open_rows` if nothing
    /// widens it.
    fn fresh_open_raises(&mut self) -> Type {
        let open = self.unifier.fresh();
        self.open_raises.push(open.clone());
        open
    }

    /// The entries every closure row ending in `tail` carried beside it.
    ///
    /// **Every row, not any row.** One tail ends several closure rows: a
    /// closure `k` with a pending raise has `{ | t }`, and each closure that
    /// calls `k(x)!` beside a typed call gets `{ Nf | t }`. The union credited
    /// `k`, closed by a signature at `raises Dn`, with a caller's `Nf`, so a
    /// raise of `Nf` inside `k` was accepted and ran into the total-`catch`
    /// trap. The row that was closed is always one of these rows -- every
    /// closure row is recorded -- so an entry all of them carry is in it.
    /// What it costs: an entry only some callers carry is not credited, and
    /// the raise is judged against the closed row alone.
    ///
    /// The same tail, or one solved to the same variable -- never two tails
    /// that merely both became `{}`, which says nothing about their rows.
    ///
    /// An entry counts as carried by every row only at the same type in each,
    /// as [`Content::absorb`] compares them: `Gx<Int>` in one row and
    /// `Gx<String>` in another is not one entry.
    fn carried_beside(&self, tail: &Type) -> Vec<(String, Type)> {
        let here = self.unifier.shallow(tail);
        let mut rows: Vec<Vec<(String, Type)>> = Vec::new();
        for (owner_tail, beside) in &self.owner_rows {
            let same = owner_tail == tail
                || (matches!(here, Type::Var(_)) && self.unifier.shallow(owner_tail) == here);
            if same {
                rows.push(beside.iter().map(|(l, t)| (l.clone(), self.unifier.zonk(t))).collect());
            }
        }
        let Some((first, others)) = rows.split_first() else { return Vec::new() };
        first
            .iter()
            .filter(|(label, ty)| {
                others.iter().all(|row| row.iter().any(|(l, t)| l == label && t == ty))
            })
            .cloned()
            .collect()
    }

    /// An error row with each error type in it once.
    ///
    /// An error row labels each entry with its type's name, so two
    /// instantiations of one type -- `Gx<Int>` and `Gx<String>` -- meet under
    /// one label wherever rows are merged: a closure's body, `raises E + F`
    /// instantiated at two of them. The row keeps both (see [`Type::row`]),
    /// and this is where they are made one: unified, so that a variable is
    /// solved by the other entry, and reported where they differ. **A row
    /// cannot say "`Gx` at either of these"**, and everything downstream --
    /// a `catch` arm, the code that releases the error -- reads one layout
    /// per type.
    ///
    /// A capability row keeps one entry per label already, and passes through
    /// unchanged.
    pub(super) fn settle_error_row(&mut self, row: &Type, range: TextRange) -> Type {
        let Type::Row { fields, tail } = self.unifier.zonk(row) else { return row.clone() };
        let mut kept: Vec<(String, Type)> = Vec::with_capacity(fields.len());
        for (label, ty) in fields {
            let first = kept
                .iter()
                .find(|(l, t)| l == &label && label == label_of(t) && label == label_of(&ty))
                .map(|(_, t)| t.clone());
            match first {
                Some(first) => {
                    // Two declarations that share a name collide here too,
                    // because an error row is labeled by the bare name; they
                    // are not two instantiations of one type, and the message
                    // should not say they are.
                    let homes = |t: &Type| match t {
                        Type::Adt { home: Some(home), .. } => Some(home.clone()),
                        _ => None,
                    };
                    let why = match (homes(&first), homes(&ty)) {
                        (Some(a), Some(b)) if a != b => format!(
                            "an error type appears in a `raises` row once, by name, and this \
                             raises `{label}` at two: two different types named `{label}`; \
                             catch one of them where it is raised"
                        ),
                        _ => format!(
                            "an error type appears in a `raises` row once, at one \
                             instantiation, and this raises `{label}` at two; catch one of \
                             them where it is raised"
                        ),
                    };
                    self.require(&first, &ty, &why, range);
                }
                None => kept.push((label, ty)),
            }
        }
        let settled = Type::row(kept, tail.map(|t| *t));
        self.unifier.zonk(&settled)
    }

    /// Takes the capabilities a closure could not resolve lexically as its own.
    ///
    /// **Resolve if you can, require if you cannot.** A lambda written where
    /// `ledger` is in scope captures it and its requirement row stays empty, so
    /// `List::map` does not have to be row-polymorphic to accept a callback
    /// that logs.
    ///
    /// The other case is every library that installs a capability for its
    /// callback:
    ///
    /// ```khora
    /// nursery(fn () => serve()!)
    /// ```
    ///
    /// `serve` needs a nursery, `nursery` will supply one, and the thunk was
    /// written before the binding existed. Charging that to the enclosing
    /// function is wrong twice over: it has no nursery, and it is not the one
    /// being asked. So the demand becomes the *closure's* requirement — what a
    /// named function does with its `with` clause, and why `nursery(serve)`
    /// works where its own eta-expansion would not.
    ///
    /// Closed, not open: these are exactly what this body needs, the same
    /// promise a written `with` clause makes.
    /// `docs/design/capability-passing.md`.
    pub(super) fn absorb_requires(&mut self, before: usize) -> Type {
        let window: Vec<Demand> = self.demanded.split_off(before);
        let mut mine: Vec<(String, Type)> = Vec::new();
        // **A rigid tail is absorbed too, and used not to be.**
        //
        // This walked `fields` and left `tail` alone, so a demand of `{ | 'ef }`
        // -- no labels at all, which is what calling a `() -> A with 'ef`
        // closure asks for -- had nothing to absorb and escaped to the
        // enclosing function, which was then told it could not assume `'ef` was
        // `{}`. The same call with a concrete row worked, which is what made it
        // a defect rather than a rule.
        //
        // It is the same argument as for a label: a row variable is not a
        // binding, so a closure cannot resolve one lexically, and charging it
        // to the enclosing function is wrong twice over -- that function does
        // not perform the effect and is not the one being asked. An adapter
        // like `map` *builds* a closure that will perform it; requiring the row
        // to construct a pipeline rather than to consume it is what makes a
        // stream not lazy. `docs/design/effect-survey.md` 3.4.
        let mut absorbed_tail: Option<Type> = None;

        let kept: Vec<Demand> = window
            .into_iter()
            .map(|mut demand| {
                if demand.clause != Clause::Requires {
                    return demand;
                }
                let Type::Row { fields, tail } = self.unifier.zonk(&demand.row) else {
                    return demand;
                };
                // Label by label, because one call can need two capabilities
                // and have a binding for only one of them.
                let mut left = Vec::new();
                for (label, ty) in fields {
                    // Handed to an enclosing lambda by its callee: this lambda
                    // takes it as a parameter, whatever is in lexical scope.
                    if demand.site.is_some_and(|s| self.handed.contains(&(s, label.clone()))) {
                        if !mine.iter().any(|(l, _)| l == &label) {
                            mine.push((label, ty));
                        }
                        continue;
                    }
                    let lexical = demand
                        .site
                        .and_then(|site| self.body.capability_at(site, &label))
                        .is_some();
                    // A lambda written in a constant was lowered outside the
                    // body's bindings and can capture none of them: what it
                    // needs is its own requirement, met where it is called.
                    let in_constant = self.constant_part(demand.site).is_some();
                    // Nothing of that name is in scope, but something of that
                    // *type* may have been installed without one:
                    // `with MyDatabase { .. }`. Recorded as well as accepted,
                    // because code generation has to pass the same binding and
                    // cannot answer a question about types.
                    let by_type = !lexical
                        && !in_constant
                        && demand
                            .site
                            .is_some_and(|site| self.installed_by_type(site, &ty).is_some());
                    let installed = !in_constant && self.installed.contains(&label);
                    if lexical || by_type || installed {
                        left.push((label, ty));
                    } else if !mine.iter().any(|(l, _)| l == &label) {
                        mine.push((label, ty));
                    }
                }
                // Only a *rigid* tail. A unification variable is an
                // inference artifact that may still turn out to be empty, and
                // absorbing one would invent a requirement nobody wrote.
                let tail = match tail.map(|t| *t) {
                    Some(Type::Param(name)) if name.starts_with('\'') => {
                        let rest = Type::Param(name);
                        if absorbed_tail.is_none() {
                            absorbed_tail = Some(rest);
                        }
                        None
                    }
                    other => other,
                };
                demand.row = Type::row(left, tail);
                demand
            })
            .collect();
        self.demanded.extend(kept);
        // In label order, which is the order code generation appends the
        // parameters in. Two places agreeing on an order is how errata 33
        // happened; one of them sorting is how it does not happen again.
        mine.sort_by(|(a, _), (b, _)| a.cmp(b));
        Type::row(mine, absorbed_tail)
    }

    /// Reports a binding that has the right name and the wrong type.
    ///
    /// **What this prevents: a label matched by name and never compared.**
    /// `with { ledger: a_clock() }` against `ledger: Ledger` once dispatched
    /// `ledger.note(5)` to `Clock::now` (errata 54). Nothing later compares
    /// the two, so this is where they are.
    ///
    /// **Unified, not compared for equality**, because either side may still
    /// have something to learn: `Source<Int>` does answer a requirement for
    /// `Source<_>`, and decides it. A type parameter has nothing to learn. It
    /// is the caller's choice, so `x: T`, `(x, x)` and `Source<T>` answer no
    /// requirement for `FsRead` or `Source<String>`. Each of those was once
    /// left alone as undecided, and the program that resulted read an `Int`
    /// as a file system, or called C from a function whose row was empty.
    fn check_capability_type(
        &mut self,
        label: &str,
        wanted: &Type,
        local: khora_hir::body::LocalId,
        range: TextRange,
    ) {
        let Some(have) = self.locals.get(&local).cloned() else { return };
        if self.unifier.unify(wanted, &have).is_ok() {
            return;
        }
        let have = self.unifier.zonk(&have);
        let wanted = self.unifier.zonk(wanted);
        // Two effects of one name are told apart by their modules: a program's
        // own `Foreign` against `std`'s read as a type refused as itself.
        let (have, wanted) = match have.to_string() == wanted.to_string() {
            true => (have.qualified(), wanted.qualified()),
            false => (have.to_string(), wanted.to_string()),
        };
        self.error(
            format!("`{label}` here is `{have}`, but this call needs `{label}: {wanted}`"),
            range,
        );
    }

    /// The binding installed by type at `site` whose type is `wanted`.
    ///
    /// Innermost first, so an inner `with` shadows an outer one exactly as it
    /// does for a named binding.
    ///
    /// Compared rather than unified. A capability is a declared effect type,
    /// so equality is the right question, and asking it this way cannot bind a
    /// variable as a side effect of a match that fails -- which a `unify` here
    /// would, on every candidate it rejected.
    fn installed_by_type(
        &mut self,
        site: ExprId,
        wanted: &Type,
    ) -> Option<khora_hir::body::LocalId> {
        let wanted = self.unifier.zonk(wanted);
        for local in self.body.by_type_at(site) {
            let Some(have) = self.locals.get(&local) else { continue };
            if self.unifier.zonk(have) == wanted {
                return Some(local);
            }
        }
        None
    }

    /// Which part of an expanded constant the call at `site` sits in. See
    /// [`khora_hir::body::Body::in_constant`].
    fn constant_part(&self, site: Option<ExprId>) -> Option<khora_hir::body::ConstantPart> {
        site.and_then(|site| self.body.in_constant(site))
    }

    /// Refuses a call that a constant's value makes and that needs `labels`.
    ///
    /// Code generation lowers the constant outside the mention's `with` and
    /// outside its function's clause alike, and would refuse it there; the
    /// rule is the language's, not that code's, because a constant reading
    /// the capabilities where it is mentioned would be a different value at
    /// each mention. The advice is the two shapes that do mean that.
    fn refuse_in_constant(&mut self, key: &str, labels: &[String], range: TextRange) {
        let callee = as_written(key);
        let named: Vec<String> = labels.iter().map(|l| format!("`{l}`")).collect();
        let needs = match named.as_slice() {
            [] => return,
            [one] => format!("the capability {one}"),
            many => format!("the capabilities {}", many.join(", ")),
        };
        let row: Vec<String> = labels.iter().map(|l| format!("{l}: ..")).collect();
        self.error(
            format!(
                "`{callee}` needs {needs}, which is not in scope: a constant is made outside \
                 any `with`; make it a function (`fn make() with {{ {} }}`) or bind it inside \
                 the `with`",
                row.join(", ")
            ),
            range,
        );
    }

    /// The innermost `with` binding being made whose `with` binds `label`
    /// after it, as an index into [`Checker::binding`] -- when nothing nearer
    /// answers for `label` at `site`.
    ///
    /// Nearer is the enclosing lambda's callee handing it over, or a binding
    /// lowering found in scope at the call: an outer `with`'s, or the
    /// function's own clause. Either is what the generated code passes, so
    /// the order of this `with` does not matter to that call.
    fn bound_before(&self, site: Option<ExprId>, label: &str) -> Option<usize> {
        if let Some(site) = site {
            if self.handed.contains(&(site, label.to_string()))
                || self.body.capability_at(site, label).is_some()
            {
                return None;
            }
        }
        self.binding.iter().rposition(|(_, later)| later.iter().any(|l| l == label))
    }

    /// Reports the labels [`Checker::bound_before`] found for one call, once
    /// per binding they were needed for, in the order its `with` binds them.
    fn refuse_bound_later(&mut self, mut late: Vec<(usize, String)>, range: TextRange) {
        while let Some((frame, _)) = late.first().cloned() {
            let (binding, later) = self.binding[frame].clone();
            let mut labels: Vec<String> = Vec::new();
            late.retain(|(f, label)| {
                let mine = *f == frame;
                if mine && !labels.contains(label) {
                    labels.push(label.clone());
                }
                !mine
            });
            labels.sort_by_key(|l| later.iter().position(|x| x == l));
            self.error(khora_hir::bound_later(&binding, &labels), range);
        }
    }

    /// Whether the capability `label` at `site` is the one an enclosing
    /// lambda's callee hands it, rather than the binding in lexical scope.
    ///
    /// **What this prevents: an acquire released by the wrong `scoped`.**
    /// `scoped(fn () => work())` inside `fn f() with { scope: Scope }` gave
    /// `work` the `scope` of `f`, not the one `scoped` opens: `scoped`
    /// installed its scope and nothing used it, and what `work` acquired was
    /// released when `f`'s caller's scope ended. Across a spawn the same
    /// resolution captured the parent's scope, which the sharing check then
    /// refused.
    ///
    /// The callee's `with { 'ef | scope: Scope }` is the lambda's parameter
    /// in all but spelling, so it shadows what is outside the lambda, as a
    /// parameter would. A binding *inside* the lambda -- a `with` block
    /// written in its body -- is nearer still, and wins. Walked innermost
    /// first, and the first lambda that decides it answers.
    ///
    /// Only for what a call requires without naming it. A capability the body
    /// names, `scope.defer(f)`, is resolved by lowering, by name, and a
    /// binding in lexical scope keeps it.
    fn handed_nearer(&self, site: ExprId, label: &str) -> bool {
        let lexical = self.body.capability_at(site, label);
        for (lambda, handed, _) in self.enclosing_lambdas.iter().rev() {
            let mark = self.body.lambda_marks.get(lambda).copied().unwrap_or(0);
            if lexical.is_some_and(|local| local.index() >= mark) {
                return false;
            }
            if handed.iter().any(|l| l == label) {
                return true;
            }
        }
        false
    }

    /// Records that a lambda uses a capability without naming it.
    ///
    /// Against every enclosing lambda, not just the innermost: an inner
    /// lambda reads the binding out of the outer one's frame, so the outer one
    /// has to have captured it too. The mark is what says whether a binding is
    /// outside a given lambda — below it means declared before the lambda
    /// began, which is what captured means everywhere else.
    pub(super) fn note_implicit_capture(&mut self, site: ExprId, label: &str, range: TextRange) {
        let Some(local) = self.body.capability_at(site, label) else { return };
        for (lambda, _, found) in &mut self.enclosing_lambdas {
            let mark = self.body.lambda_marks.get(lambda).copied().unwrap_or(0);
            if local.index() < mark && !found.contains(&local) {
                found.push(local);
            }
        }
        self.note_capture_use(local, range);
    }

    /// Records `range` as where each enclosing lambda that captures `local`
    /// first uses it. See [`Checker::capture_uses`].
    pub(super) fn note_capture_use(&mut self, local: khora_hir::body::LocalId, range: TextRange) {
        for (lambda, _, _) in &self.enclosing_lambdas {
            let mark = self.body.lambda_marks.get(lambda).copied().unwrap_or(0);
            if local.index() < mark {
                self.capture_uses.entry((*lambda, local)).or_insert(range);
            }
        }
    }

    /// Checks everything the body demanded against what the signature promised.
    ///
    /// Run once, after the body: a requirement is satisfied by the declaration
    /// or it is an error, and reporting it at the call that raised it is what
    /// makes the message actionable.
    pub(crate) fn check_effects(&mut self) {
        let owed = self.owed();
        for Demand { fallible, clause, row, range, callee, site } in
            std::mem::take(&mut self.demanded)
        {
            let callee = as_written(&callee);

            // Zonked before anything is decided: a row recorded as a variable
            // is only now known to be anything.
            let row = self.unifier.zonk(&row);
            // `raises E + F` at `E = Gx<Int>, F = Gx<String>` is only now two
            // entries labeled `Gx`: at the call both were variables.
            let row = if clause == Clause::Raises { self.settle_error_row(&row, range) } else { row };
            let empty =
                matches!(&row, Type::Row { fields, tail } if fields.is_empty() && tail.is_none());
            // Nothing left to satisfy, but possibly still something to mark:
            // a `catch` discharges the row and does not excuse the `!`.
            if empty && !fallible {
                continue;
            }
            // `List::map(ids, users.find)` raises what `users.find` does, and
            // with no `users` nothing says what that is. Asking for a `!` would
            // be a guess, about a name that has been reported.
            let undecided = match &row {
                Type::Row { fields, tail: Some(tail) } => fields.is_empty() && matches!(**tail, Type::Var(_)),
                other => matches!(other, Type::Var(_)),
            };
            // The site is the callee; the hole is among the call's arguments.
            let call = || {
                self.body.exprs().find(|(_, e)| matches!(e, Expr::Call { callee, .. } if Some(*callee) == site))
            };
            if clause == Clause::Raises && undecided && call().is_some_and(|(id, _)| self.has_a_reported_hole(id)) {
                continue;
            }
            // Satisfied means *subsumed*, not equal: a caller providing
            // `{ ledger, ai }` can call something needing only `{ ledger }`.
            // Opening the demand is that check — its labels must all be
            // present, and its fresh tail absorbs whatever the promise has
            // that this call did not ask for.
            let row = match &row {
                Type::Row { fields, tail: None } => {
                    let rest = self.unifier.fresh();
                    Type::row(fields.clone(), Some(rest))
                }
                // A bare row *variable* is a row already: `'r` means
                // `{ | 'r }`. Written out so the two shapes are one shape from
                // here on.
                Type::Param(_) => Type::row(Vec::new(), Some(row.clone())),
                other => other.clone(),
            };
            let promise = match clause {
                Clause::Requires => self.signature.requires.clone(),
                Clause::Raises => self.signature.raises.clone(),
            };

            // A call that can leave the function says so at the call site.
            // Reported before the row is compared: "mark it" is the actionable
            // half, and a marked call whose row is also wrong reports both.
            if clause == Clause::Raises {
                if let Some(site) = site {
                    if !self.marked.contains(&site) {
                        self.error(
                            format!(
                                "`{callee}` can leave this function, so the call needs `!`: \
                                 write `{callee}(..)!`"
                            ),
                            range,
                        );
                    }
                }
            }

            if empty {
                continue;
            }

            // A demand whose tail is a *rigid* variable cannot be opened:
            // there is no fresh tail to absorb the promise's extra labels,
            // since the demand already stands for "whatever `'r` is". It is
            // satisfied when the promise carries the same tail and at least the
            // same labels — subsumption, where neither side knows the tail.
            //
            // Every row-polymorphic library function needs this the moment it
            // adds a capability of its own: `listen` promising
            // `{ 'r | scope: Scope }` and calling something that needs `'r`
            // reads to unification alone as `'r` being asked to equal
            // `{ scope: Scope | 'r }`.
            if self.demand_is_carried(&row, &promise) {
                continue;
            }

            // **A rigid `'er` the function does not end its `raises` in is
            // said as the fix.** Unification has only the rows to talk about,
            // and printed "`'er` is a type the caller chooses, so it cannot be
            // assumed to be `{ Pay: Pay }`" -- true, in a notation nobody
            // writes, and silent on what to change.
            if clause == Clause::Raises {
                if let Some(message) = self.undeclared_rigid_tail(&callee, &row, &promise) {
                    self.error(message, range);
                    continue;
                }
            }

            if let Err(why) = self.unifier.unify(&promise, &row) {
                // **A name that did not resolve is a phantom, and comparing
                // it to the type it stands in for is a second error for one
                // mistake.** `raises EnvError` without `EnvError` imported
                // reported the missing name and then
                //
                // ```text
                // error: `variable_or` cannot be called here:
                //        expected `EnvError`, found `std::env::EnvError`
                // ```
                //
                // — the phantom against the real one, printed qualified
                // because the two spell alike (see `Mismatch`'s `Display`), so
                // one absent import reads as two types disagreeing. The first
                // error is the one to fix.
                //
                // Narrow on purpose: only where the two sides are the *same
                // name* and one of them did not resolve. A phantom that meets
                // some other type is a mismatch a reader still has to hear
                // about, and a `with` clause naming a type rather than a
                // capability has its own message below that must keep firing.
                if let unify::Mismatch::Types { expected, found } = &why {
                    if self.is_phantom_of(expected, found) {
                        continue;
                    }
                }
                self.error(
                    match why {
                        // A `with` entry whose label is not an identifier did
                        // not come from `{ name: Type }`; it came from a bare
                        // type in the clause, which `row_of_syntax` labels
                        // after itself. Saying "needs `X: X`" sends the reader
                        // hunting for a capability. Name the real mistake.
                        unify::Mismatch::Missing { label, ty }
                            if !clause.label_is_well_formed(&label) =>
                        {
                            format!(
                                "`{callee}` requires `{ty}`, which is a type rather than a \
                                 capability: a `with` clause takes `{{ name: Type }}` or a row \
                                 variable, so nothing can supply this"
                            )
                        }
                        unify::Mismatch::Missing { label, ty } => format!(
                            "`{callee}` needs `{}`, which this function does not {}{}",
                            clause.describe(&label, &ty),
                            clause.verb(),
                            self.remedy(clause, &owed)
                        ),
                        other => format!("`{callee}` cannot be called here: {other}"),
                    },
                    range,
                );
            }
        }
    }

    /// Every entry the body demands and the signature does not promise, by
    /// clause, each once.
    ///
    /// **So that the row a message shows is the whole one.** A function that
    /// reads a file and takes the time is told twice, once per call; were each
    /// message to show the row with its own entry alone, pasting either would
    /// leave the other's error standing.
    fn owed(&self) -> Owed {
        let mut owed = Owed::default();
        for demand in &self.demanded {
            let (promise, into) = match demand.clause {
                Clause::Requires => (&self.signature.requires, &mut owed.requires),
                Clause::Raises => (&self.signature.raises, &mut owed.raises),
            };
            let held = match self.unifier.zonk(promise) {
                Type::Row { fields, .. } => fields,
                _ => Vec::new(),
            };
            let Type::Row { fields, .. } = self.unifier.zonk(&demand.row) else { continue };
            for (label, ty) in fields {
                let known = held.iter().chain(into.iter()).any(|(l, _)| *l == label);
                if !known && demand.clause.label_is_well_formed(&label) {
                    into.push((label, ty));
                }
            }
        }
        owed.requires.sort_by(|a, b| a.0.cmp(&b.0));
        owed.raises.sort_by(|a, b| a.0.cmp(&b.0));
        owed
    }

    /// What to change, after "which this function does not require" or
    /// "raise": the function's name, and the clause as it would be written.
    ///
    /// **Which advice compiles depends on who calls the function.** A row on
    /// `main` is a second error, because nothing calls `main` to supply it,
    /// so an entry point is shown the `with` that makes the real capability.
    /// Nothing for a constant, which has no clause to change.
    pub(super) fn remedy(&self, clause: Clause, owed: &Owed) -> String {
        if khora_hir::item_map(self.db, self.file).item(self.name).is_some_and(|i| i.kind == khora_hir::ItemKind::Const)
        {
            return String::new();
        }
        let entry = crate::forging::entry_of(self.db, self.file, self.name);
        let name = as_written(self.name);
        match clause {
            Clause::Requires => match entry {
                Some(entry) => self.install(entry, &name, &owed.requires),
                None if self.name == "main" && !khora_hir::could_be_entry_point(self.db, self.file) => {
                    format!(", and {}", khora_hir::NOT_A_PROGRAMS_MAIN)
                }
                None => self.widen_with(&name, &owed.requires),
            },
            Clause::Raises => self.widen_raises(entry, &name, &owed.raises),
        }
    }

    /// The `with` row `name` should have.
    fn widen_with(&self, name: &str, owed: &[(String, Type)]) -> String {
        let (mut fields, tail) = match self.unifier.zonk(&self.signature.requires) {
            Type::Row { fields, tail } => (fields, tail),
            other => (Vec::new(), Some(Box::new(other))),
        };
        let had_a_row = !fields.is_empty() || tail.is_some();
        fields.extend(owed.iter().cloned());
        fields.sort_by(|a, b| a.0.cmp(&b.0));
        let entries: Vec<String> = fields.iter().map(|(label, ty)| format!("{label}: {ty}")).collect();
        let row = match tail {
            Some(tail) => format!("{{ {tail} | {} }}", entries.join(", ")),
            None => format!("{{ {} }}", entries.join(", ")),
        };
        let import = self.imports_for(owed);
        // A row on the impl's method alone is refused: a caller through the
        // trait would not be told of it.
        match khora_hir::trait_of(self.db, self.file, self.name) {
            Some(khora_hir::OfTrait { name: of, of_std: Some(home) }) => {
                return format!(
                    ". The signature of `{name}` is the trait `{of}`'s, which `{}` declares without it: make the \
                     call in a function that has `with {row}` and give this method the result, or keep the \
                     capability in the value `{name}` is called on",
                    home.segments().join("::")
                );
            }
            Some(khora_hir::OfTrait { name: of, of_std: None }) => {
                return format!(
                    ". The signature of `{name}` is the trait `{of}`'s, so write `with {row}` in both{import}, or \
                     keep the capability in the value `{name}` is called on"
                );
            }
            None => {}
        }
        if had_a_row {
            format!(". Make `{name}`'s row `with {row}`{import}")
        } else {
            let place = khora_hir::clause_place(self.db, self.file, self.name);
            let place = place.unwrap_or_else(|| "after its return type".to_string());
            format!(". Add `with {row}` to `{name}`, {place}{import}")
        }
    }

    /// The `with` block that makes what an entry point's body needs.
    ///
    /// In the words of `khora_hir::unasked`, which says the same of an operation
    /// called with nothing bound: one remedy, one sentence.
    fn install(&self, entry: crate::forging::Entry, name: &str, owed: &[(String, Type)]) -> String {
        let place = match entry {
            crate::forging::Entry::Main => format!("`{name}` is where the program starts"),
            crate::forging::Entry::Test => "A `test` or `bench` has no caller".to_string(),
            crate::forging::Entry::Export => format!("`{name}` is called from outside the program"),
        };
        let lent = |ty: &Type| match ty {
            Type::Adt { name, home, .. } => khora_hir::lent(self.db, self.file, home, name),
            _ => None,
        };
        let lending: String = owed.iter().filter_map(|(_, ty)| lent(ty)).collect();
        let owed: Vec<(String, Type)> = owed.iter().filter(|(_, ty)| lent(ty).is_none()).cloned().collect();
        let owed = owed.as_slice();
        if owed.is_empty() {
            return format!(". {place}, so no row can supply it{lending}");
        }
        let mut unmade: Vec<String> = Vec::new();
        let mut bindings: Vec<(bool, String)> = owed
            .iter()
            .map(|(label, ty)| {
                let home = match ty {
                    Type::Adt { name, home: Some(home), .. } => Some((home, name)),
                    _ => None,
                };
                let handler = home.and_then(|(home, effect)| {
                    khora_hir::handler_for(self.db, self.file, &Some(home.clone()), effect, effect)
                });
                // `std`'s first: a package's constructor may take one of
                // them, and a `with` binds in the order written.
                let of_std = home.is_some_and(|(h, _)| h.segments().first().is_some_and(|s| s == "std"));
                let handler = handler.unwrap_or_else(|| {
                    unmade.push(format!("a `handler for {ty} {{ .. }}`"));
                    "..".to_string()
                });
                (!of_std, format!("{label}: {handler}"))
            })
            .collect();
        bindings.sort();
        let bindings: Vec<String> = bindings.into_iter().map(|(_, b)| b).collect();
        let giving = match unmade.as_slice() {
            [] => String::new(),
            all => format!(", giving it {}", all.join(" and ")),
        };
        let import = self.imports_for(owed);
        format!(". {place}, so it makes its own: `with {{ {} }} {{ .. }}` around the call{giving}{import}{lending}", bindings.join(", "))
    }

    /// The `raises` clause `name` should have, and the other way out.
    fn widen_raises(&self, entry: Option<crate::forging::Entry>, name: &str, owed: &[(String, Type)]) -> String {
        if entry == Some(crate::forging::Entry::Export) {
            return format!(". `{name}` is called from C, which cannot receive a failure: handle it here with `catch {{ .. }}`");
        }
        // **Never on the impl alone.** A caller through the trait expects no
        // failure, and nothing refuses such an impl: the program compiles and
        // stops with the failure unsaid.
        let of_trait = khora_hir::trait_of(self.db, self.file, self.name);
        if let Some(khora_hir::OfTrait { name: of, of_std: Some(home) }) = &of_trait {
            return format!(
                ". The signature of `{name}` is the trait `{of}`'s, which `{}` declares without it: handle it here \
                 with `catch {{ .. }}`",
                home.segments().join("::")
            );
        }
        let and_trait = of_trait.map(|of| format!(" and in the trait `{}`", of.name)).unwrap_or_default();
        let (mut fields, tail) = match self.unifier.zonk(&self.signature.raises) {
            Type::Row { fields, tail } => (fields, tail),
            other => (Vec::new(), Some(Box::new(other))),
        };
        fields.extend(owed.iter().cloned());
        let mut terms: Vec<String> = tail.iter().map(|t| t.to_string()).collect();
        for (_, ty) in &fields {
            let term = ty.to_string();
            if !terms.contains(&term) {
                terms.push(term);
            }
        }
        let import = self.imports_for(owed);
        format!(
            ". Declare `raises {}` on `{name}`{and_trait}{import}, or handle it here with `catch {{ .. }}`",
            terms.join(" + ")
        )
    }

    /// The imports the types of `owed` need in this file, for a clause that
    /// names them to resolve.
    fn imports_for(&self, owed: &[(String, Type)]) -> String {
        let mut wanted: Vec<String> = Vec::new();
        for (_, ty) in owed {
            let Type::Adt { name, home: Some(home), .. } = ty else { continue };
            let items = khora_hir::item_map(self.db, self.file);
            let here = items.module.as_ref() == Some(home) || items.item(name).is_some();
            let imported = self.scope.names.iter().any(|(n, _)| n == name);
            let line = format!("`import {}::{{{name}}};`", home.segments().join("::"));
            if !here && !imported && !wanted.contains(&line) {
                wanted.push(line);
            }
        }
        if wanted.is_empty() { String::new() } else { format!(", with {} at the top of the file", wanted.join(" and ")) }
    }

    /// What to say about a `raises` demand the function's row does not
    /// cover, when either side ends in a rigid `'er`; `None` otherwise, and
    /// when it is covered.
    ///
    /// **Said in the words a `raises` clause is written in.** Unification
    /// compares the two rows and, on a rigid tail, could only report that
    /// `'er` "cannot be assumed to be `{ Pay: Pay, | _ }`": true, in a
    /// notation nobody writes, and silent on what to change. This names the
    /// types missing and the clause that would cover them.
    fn undeclared_rigid_tail(&mut self, callee: &str, demand: &Type, promise: &Type) -> Option<String> {
        let Type::Row { fields: wanted_fields, tail: wanted } = self.unifier.zonk(demand) else {
            return None;
        };
        let Type::Row { fields: held_fields, tail: held } = self.unifier.zonk(promise) else {
            return None;
        };
        let rigid = |t: &Option<Box<Type>>| match t.as_deref() {
            Some(Type::Param(name)) if name.starts_with('\'') => Some(name.clone()),
            _ => None,
        };
        let (wanted_rigid, held_rigid) = (rigid(&wanted), rigid(&held));
        if wanted_rigid.is_none() && held_rigid.is_none() {
            return None;
        }
        // A promise ending in a variable can still grow to take anything,
        // and unification answers that case in its own words.
        if held.is_some() && held_rigid.is_none() {
            return None;
        }
        let mut missing: Vec<String> = Vec::new();
        for (label, ty) in &wanted_fields {
            let covered = held_fields
                .iter()
                .any(|(l, t)| l == label && self.unifier.unify(t, ty).is_ok());
            if !covered {
                let shown = ty.to_string();
                if !missing.contains(&shown) {
                    missing.push(shown);
                }
            }
        }
        let tail_missing = match (&wanted_rigid, &held_rigid) {
            (Some(w), Some(h)) if w == h => None,
            (Some(w), _) => Some(w.clone()),
            (None, _) => None,
        };
        if missing.is_empty() && tail_missing.is_none() {
            return None;
        }
        if let (Some(w), Some(h)) = (&tail_missing, &held_rigid) {
            let also = if missing.is_empty() {
                String::new()
            } else {
                let named: Vec<String> = missing.iter().map(|m| format!("`{m}`")).collect();
                format!("{} and ", named.join(" and "))
            };
            return Some(format!(
                "`{callee}` raises {also}whatever `{w}` stands for, and this function's \
                 `raises` ends in `{h}`; a function's errors can follow only one of them, \
                 so catch the errors of `{callee}` here"
            ));
        }
        let mut owed: Vec<String> = missing.iter().map(|m| format!("`{m}`")).collect();
        if let Some(w) = &tail_missing {
            owed.push(format!("whatever `{w}` stands for"));
        }
        let mut add: Vec<String> = missing.clone();
        if let Some(w) = &tail_missing {
            add.push(w.clone());
        }
        let clause = add.join(" + ");
        let name = as_written(self.name);
        let fix = if held_fields.is_empty() && held.is_none() {
            format!("add `raises {clause}` to `{name}`")
        } else {
            format!("add `+ {clause}` to the `raises` of `{name}`")
        };
        Some(format!(
            "`{callee}` raises {}, which this function does not declare: {fix}, or catch \
             it here",
            owed.join(" and ")
        ))
    }

    /// Whether `promise` covers `demand` outright, tails and all.
    ///
    /// Only asked of a demand with a rigid tail, where opening it is not
    /// possible — see the caller. `false` means "not obviously", and the
    /// ordinary comparison runs and reports whatever it finds; nothing is
    /// accepted here that unification would have rejected for a reason.
    pub(super) fn demand_is_carried(&mut self, demand: &Type, promise: &Type) -> bool {
        let (Type::Row { fields: wanted, tail: Some(wanted_tail) }, Type::Row { fields: held, tail: Some(held_tail) }) =
            (self.unifier.zonk(demand), self.unifier.zonk(promise))
        else {
            return false;
        };
        // Both rigid, and the same one. Two different rigid tails are two
        // different unknowns and neither covers the other.
        let (Type::Param(wanted_tail), Type::Param(held_tail)) = (*wanted_tail, *held_tail) else {
            return false;
        };
        if wanted_tail != held_tail {
            return false;
        }
        wanted.iter().all(|(label, ty)| {
            held.iter().any(|(held_label, held_ty)| {
                held_label == label && self.unifier.unify(held_ty, ty).is_ok()
            })
        })
    }
}



/// What [`Checker::owed`] found missing from each clause.
#[derive(Default)]
pub(super) struct Owed {
    pub(super) requires: Vec<(String, Type)>,
    pub(super) raises: Vec<(String, Type)>,
}

/// The note for a callee that takes one error type being handed a row of two.
///
/// **`attempt` is the one this is for, and the message without it is a riddle.**
/// `attempt<A, E, 'ef>(body: () -> A with 'ef raises E) -> Result<A, E>` takes
/// a single `E`, so a body raising `HttpError + ChildFailed` fails to unify and
/// says ``B` is not accounted for here` -- true, and no help at all to somebody
/// who has never thought about how many types an error channel holds.
///
/// The limit is real rather than an oversight. `Result<A, E>` needs one `E`,
/// and Khora has no anonymous sum to name "either of these two", so there is
/// nothing for a two-type row to collapse into. `catch` is the answer because
/// it matches per type and never has to name the union.
///
/// **Only when the expected side wants a bare type and the found side is a row
/// of several.** A capability row that is short a label reaches the same arm
/// and wants entirely different advice, and it is distinguishable: what it
/// expects is itself a row.
fn one_error_type_note(expected: &Type, found: &Type) -> String {
    let (Type::Fn { raises: wanted, .. }, Type::Fn { raises: got, .. }) = (expected, found) else {
        return String::new();
    };
    // A `raises E` is a row with one entry labeled by the error's own type
    // name, so "wants one type" is a *closed row of one* rather than a bare
    // type. An open row can still grow and is not this.
    let Type::Row { fields: wants, tail: None } = &**wanted else { return String::new() };
    if wants.len() != 1 {
        return String::new();
    }
    let Type::Row { fields, .. } = &**got else { return String::new() };
    if fields.len() < 2 {
        return String::new();
    }
    let named: Vec<String> = fields.iter().map(|(_, ty)| format!("`{ty}`")).collect();
    let union: Vec<String> = fields.iter().map(|(_, ty)| ty.to_string()).collect();
    format!(
        ". This takes one error type and the body raises {}. To take either, \
         write the type as `Raised<{}>`, or handle them with `catch`",
        named.join(" and "),
        union.join(" + ")
    )
}

/// What `source` reads from `value`, the contents so far.
fn read_source(source: &Source, value: &[Content]) -> Content {
    match source {
        Source::Rest(tail) => Content { entries: Vec::new(), rest: Some(tail.clone()) },
        Source::Defs(indices) => {
            let mut out = Content::default();
            for &index in indices {
                out.absorb(value[index].clone());
            }
            out
        }
    }
}
