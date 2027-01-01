//! The type checker: one `Checker` per function body.
//!
//! Hindley-Milner with row unification, and the state below is what one body
//! needs — the substitution, what each expression and local resolved to, the
//! demands still owed, and the diagnostics. `unify` does the solving.
//!
//! Split across the modules named here, one per cluster of methods: inferring
//! an expression form, resolving a call, moving a row, deciding what may cross
//! a fiber, instantiating a parameter, taking a pattern apart. Rust lets an
//! inherent impl live in several modules of one crate, so each opens
//! `impl<'a> Checker<'a>` again.

use super::*;

mod bounds;
pub(crate) mod calls;
mod effects;
mod expr;
mod names;
mod patterns;
mod sharing;

/// Which clause a requirement came from.
///
/// Recorded rather than guessed. The two rows look alike — both are sets of
/// labels — and the only reliable difference is which clause wrote them, since
/// a capability's label is a field name and an error's is a type name only by
/// convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Clause {
    Requires,
    Raises,
}

impl Clause {
    fn verb(self) -> &'static str {
        match self {
            Clause::Requires => "require",
            Clause::Raises => "raise",
        }
    }

    /// How to name one entry of this kind of row in a message.
    fn describe(self, label: &str, ty: &Type) -> String {
        match self {
            // A capability is supplied under a label, so both halves matter.
            Clause::Requires => format!("{label}: {ty}"),
            // An error is labeled by its own type name, and printing
            // `DbError: DbError` reads as a mistake.
            Clause::Raises => format!("{ty}"),
        }
    }

    /// Whether an entry of this row could have come from a well-formed clause.
    ///
    /// **A `with` entry is labeled by the programmer and a `raises` entry is
    /// labeled after its own type**, so only the first can be malformed --
    /// and it is malformed exactly when the label is not an identifier.
    ///
    /// Not when the label is merely *unusual*: `with Ledger` comes out as an
    /// entry labeled `Ledger` of type `Ledger`, and `with { Ledger: handler }`
    /// supplies it. That is writable, so it is a style to dislike rather than
    /// an error to report. A label carrying `::` or braces is not writable by
    /// anybody, which is the line.
    ///
    /// `row_of_syntax` shares one fallback arm between the two clauses, and
    /// that arm labels an entry after its own type. For `raises DbError` that
    /// is the intended reading. For `with Self::Effects` it is not: the entry
    /// comes out labeled `Self::Effects` of type `Self::Effects`, which no
    /// handler can supply because no handler can be given that name. The
    /// message said `needs `{ tick: Tick }: { tick: Tick }`` and sent the
    /// reader looking for a capability instead of at their clause.
    fn label_is_well_formed(self, label: &str) -> bool {
        match self {
            Clause::Raises => true,
            Clause::Requires => {
                let mut chars = label.chars();
                chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
                    && chars.all(|c| c.is_alphanumeric() || c == '_')
            }
        }
    }
}

/// One effect a body's call sites asked of the function containing them.
pub(crate) struct Demand {
    /// Whether the callee was *known* to be fallible when this was recorded.
    ///
    /// Kept because the row does not survive to say so: a `catch` empties it,
    /// and so does a closure absorbing it, and neither of those excuses the
    /// mark. The row answers "what can leave"; this answers "was there
    /// anything to mark", which is a different question the moment something
    /// discharges the first one.
    fallible: bool,
    clause: Clause,
    row: Type,
    range: TextRange,
    callee: String,
    /// The call this came from, for checking that a fallible one is marked.
    /// `None` for a `raise`, which is its own mark.
    site: Option<ExprId>,
}

/// A `catch` whose operand had raises not typed yet, and its generic named
/// arms. See [`Checker::late_arms`].
pub(crate) struct LateArms {
    /// Each generic named arm's type, as it was bound, and where it is.
    pub(crate) arms: Vec<(Type, TextRange)>,
    /// The operand's tails that were still to be settled.
    pub(crate) tails: Vec<Type>,
}

pub(crate) struct Checker<'a> {
    /// The database, for the advice a refusal ends in: whether a capability
    /// has a real handler, and what this file has in scope.
    pub(crate) db: &'a dyn khora_db::Db,
    /// The file the body is in.
    pub(crate) file: khora_db::SourceFile,
    /// The body's own key, for a message that names the function.
    pub(crate) name: &'a str,
    pub(crate) types: &'a TypeMap,
    pub(crate) body: &'a Body,
    pub(crate) signature: &'a Signature,
    /// What this file's imports bring in, and what each is called where it
    /// is defined: an alias is a spelling, and a rule about
    /// `std::core::contain` is about the definition.
    pub(crate) scope: &'a khora_hir::FileScope,
    /// Whether this file is one of the standard library's own; see
    /// [`crate::standard_library::is_std_file`].
    pub(crate) in_std: bool,
    /// The callees of the calls checked so far. A guarded function named
    /// anywhere else is a value, and refused: see
    /// [`Checker::refuse_guarded_as_a_value`].
    pub(crate) called_directly: HashSet<ExprId>,
    pub(crate) locals: HashMap<LocalId, Type>,
    pub(crate) exprs: HashMap<ExprId, Type>,
    pub(crate) instantiations: HashMap<ExprId, (String, Vec<Type>)>,
    pub(crate) unifier: Unifier,
    /// The type of each lambda currently being inferred, innermost last, so
    /// that a recursive closure can refer to itself before its body is done.
    pub(crate) lambdas: Vec<Type>,
    /// What this body has demanded of its caller so far, accumulated as calls
    /// are checked and compared against the signature at the end.
    ///
    /// Requirements flow *upward*: a function calling something that needs
    /// `ledger` needs `ledger` too, unless a `with` block supplies it. Rows are
    /// checked against the declaration rather than inferred into it, because an
    /// exported signature is a promise and inferring one would let a body widen
    /// it silently. `docs/design/effects.md`.
    pub(crate) demanded: Vec<Demand>,
    /// Where each deferred projection was written, in the order the unifier
    /// deferred them, so `settle_projections` can report against the source.
    pub(crate) projections: Vec<(TextRange, String)>,
    /// Every integer literal pattern, with the type of the value it is
    /// compared against, for `settle_literal_patterns`.
    ///
    /// **Checked after the body, not where the pattern is read**, because
    /// there a lambda's parameter is still a variable: `fn x => match x {
    /// 0x100 => .. }` applied to a `U8` passed a check made on the spot, and
    /// the code generator, which compares at the value's width, would have
    /// read `0x100` as `0`.
    pub(crate) literal_pats: Vec<(PatId, Type)>,
    /// Every `match` whose coverage is still to be checked.
    ///
    /// **Collected during inference and checked afterwards**, because whether
    /// a `match` is exhaustive is a question about the scrutinee's *settled*
    /// type and inference has not settled it yet. See [`Self::settle_coverage`].
    pub(crate) coverage: Vec<Coverage>,
    /// Every `let` pattern with the type of its value, to be asked whether it
    /// can fail. Collected and settled for [`Self::coverage`]'s reason.
    pub(crate) lets: Vec<(PatId, Type)>,
    /// The patterns [`Checker::bind_pattern`] has already reported on.
    ///
    /// A pattern that does not fit its scrutinee binds `Unknown` and then
    /// describes a shape the scrutinee's type does not have, so coverage —
    /// which asks what shapes are left over — answers about that invented
    /// shape. `for (k, v) in Dict::entries(d)` was told the truth once and the
    /// desugaring's own business afterwards:
    ///
    /// ```text
    /// error: this pattern takes a value apart into 2 pieces, but
    ///        `Pair<String, Int>` is not a tuple
    /// error: this `match` is not exhaustive: pattern `Yield(_, Pair(_, _))`
    ///        not covered
    /// ```
    ///
    /// naming a `match` the source does not contain and a `Yield` from
    /// `lower_for`'s expansion. The second error is the first one seen from
    /// the other end, so the first one suppresses it.
    pub(crate) broken_pats: HashSet<PatId>,
    /// Every bare name a pattern bound, with the type it bound at, asked
    /// about once the types are settled -- see [`Checker::settle_bare_names`].
    pub(crate) bare_names: Vec<(PatId, Type)>,
    /// The lambdas currently being inferred, innermost last, each with the
    /// labels its callee hands it (`scoped`'s `with { 'ef | scope: Scope }`)
    /// and the bindings it has been found to use implicitly.
    pub(crate) enclosing_lambdas:
        Vec<(ExprId, Vec<String>, Vec<khora_hir::body::LocalId>)>,
    /// The calls whose capability, by label, is the one an enclosing lambda
    /// is handed rather than the binding in lexical scope. See
    /// [`Checker::handed_nearer`].
    pub(crate) handed: HashSet<(ExprId, String)>,
    /// The spawn and handler captures whose type still held a variable where
    /// they were checked, with what captured them and its range. See
    /// [`Checker::check_unsettled_captures`].
    pub(crate) unsettled_captures: Vec<(khora_hir::body::LocalId, sharing::Captor, TextRange)>,
    /// Every `Handoff::send` in the body: the value sent, and the call's
    /// range. See [`Checker::check_handoff_sends`].
    pub(crate) handoff_sends: Vec<(ExprId, TextRange)>,
    /// The raises rows of spawned bodies still unsettled at the spawn. See
    /// [`Checker::check_unsettled_raises`].
    pub(crate) unsettled_raises: Vec<(Type, sharing::Crossing, TextRange)>,
    /// The finished answer, moved out as each lambda closes.
    pub(crate) lambda_captures: HashMap<ExprId, Vec<khora_hir::body::LocalId>>,
    /// Where each lambda first uses each binding it captures, by name or by
    /// a call that needs it as a capability.
    ///
    /// **What this is for: a refusal of a capture that points at the use.**
    /// A spawn's captures are checked at the spawn, and the spawn's range is
    /// a whole lambda. A capability captured implicitly -- `db` taken by a
    /// call to a function that needs it -- appears nowhere in that lambda,
    /// so a caret on the spawn alone left the reader to find the call.
    pub(crate) capture_uses: HashMap<(ExprId, khora_hir::body::LocalId), TextRange>,
    /// The text of the file being checked, so a refusal can name a second
    /// place by line and column. A diagnostic has one span; the other place
    /// goes in its sentence.
    pub(crate) source: &'a str,
    /// What each call site asked for, published as [`crate::CallRows`].
    ///
    /// Filled where the demand is raised rather than reconstructed afterwards,
    /// because afterwards the row has been through subtraction and no longer
    /// says what the *call* wanted.
    pub(crate) call_rows: HashMap<ExprId, crate::CallRows>,
    /// The error type each named `catch` arm handles, published as
    /// [`crate::BodyTypes::caught`].
    pub(crate) caught: HashMap<PatId, Type>,
    /// Named `catch` arms over a row holding `Opaque`, at a generic type:
    /// nothing in the operand says which instantiation arrives, so after
    /// inference something else must have decided every argument. See
    /// [`Checker::refuse_bare_opaque`].
    pub(crate) opaque_arms: Vec<(Type, TextRange)>,
    /// Where a `raise` sends on a failure value (`raise f` with `f` a
    /// `Raised`). A `catch` whose operand has one binds a `Raised` even over
    /// one type, so that the context the value carries reaches the binding.
    pub(crate) raised_raises: HashSet<TextRange>,
    /// The operands of the `catch`es whose named arms handle everything the
    /// operand raises, published as [`crate::BodyTypes::is_total_catch`].
    pub(crate) total_catches: HashSet<ExprId>,
    /// The module of the type a static `Type::method` call names, per call:
    /// see [`crate::BodyTypes::static_home`].
    pub(crate) static_homes: HashMap<ExprId, khora_hir::ModulePath>,
    /// The capabilities in scope from enclosing `with` blocks.
    ///
    /// A call inside one is served by it, so its labels never reach the
    /// signature. That is row subtraction: `with` *discharges* a requirement
    /// rather than forwarding it.
    pub(crate) installed: Vec<String>,
    /// The `with` bindings whose values are being inferred, innermost last:
    /// each binding's label, and the labels its `with` binds after it.
    ///
    /// **What this prevents: a `with` that `check` passes and `build`
    /// refuses.** A binding is made before the ones written after it, so
    /// `installed` gains each label only once its value is made, and a call
    /// in an earlier value that needs a later label is refused here, with
    /// the order, rather than by code generation, without it.
    pub(crate) binding: Vec<(String, Vec<String>)>,
    /// The loops currently being inferred, innermost last.
    ///
    /// Each holds the type its `break`s agree on, whether any `break` carried a
    /// value, and whether there was a `break` at all. Two `break`s carrying
    /// different types is a mismatch reported at the second.
    ///
    /// **Three outcomes, not two.** A `break` with a value gives what the
    /// breaks carry; a `break` without one gives `()`; and *no `break`* gives
    /// `Never`, because a loop with no way out does not finish and so has no
    /// value to be of any type. The last was `()` here, which made
    /// `fn f() -> Int { loop { .. } }` a type error against a body that cannot
    /// return at all -- the same mistake #127 fixed for a diverging branch,
    /// left behind in the one construct whose whole purpose is not to end.
    pub(crate) loops: Vec<(Type, bool, bool)>,
    /// The open tail of every lambda's inferred `raises` row, in the order the
    /// lambdas were seen.
    ///
    /// A lambda's error row is a **lower bound**: the body raises at least
    /// these, and the context may ask it to be declared as raising more. That
    /// is what makes a mock that never fails satisfy `raises IoError`.
    ///
    /// The tail is a variable, filled in by whatever the lambda is checked
    /// against. One still unsolved when the body is done was never asked for
    /// anything and defaults to closed-empty — leaving it open makes the row
    /// fallible to the code generator, and every lambda returns a tagged pair
    /// for nothing.
    pub(crate) open_raises: Vec<Type>,
    /// The same, for what a lambda *requires*.
    ///
    /// **A capability offered to a closure is not a capability it has to
    /// use.** `nursery(fn () => 1)` was refused with ``nursery: Nursery is
    /// required here but not provided``, which is exactly backwards: the
    /// nursery is being provided and the body simply does not want it. The row
    /// on the body came out closed, so it could not absorb a label nobody
    /// asked for.
    ///
    /// Left open for the same reason the error row is, and closed the same way
    /// by [`Checker::close_open_rows`]: what a body needs is a *lower* bound,
    /// and a tail nothing ever widened is empty.
    pub(crate) open_requires: Vec<Type>,
    /// Each label a lambda named and nothing offered it, by the binding
    /// lowering invented for it, with the index of its "cannot find" in
    /// `errors`.
    ///
    /// The checker has no database, and saying that a name is a capability
    /// needs one, to find the label in the program's `with` clauses. So the
    /// query that owns this checker rewrites these afterwards, the way
    /// lowering rewrites its own: see `khora_hir::missing_capability`.
    pub(crate) missing_labels: Vec<(String, PatId, usize)>,
    /// The function a closure literal is being passed to, set just before it
    /// is checked as an argument and taken by the closure as it starts.
    ///
    /// A closure whose result is wrong is reported by the closure, and "this
    /// closure's body: expected `()`" does not say who expected it -- the
    /// reader of `Region::defer(r, fn () => ..)` needs `defer`'s name, and
    /// what `defer` wants of a closure, to know what to change.
    pub(crate) closure_for: Option<String>,
    /// The type the surrounding expression is asking for, when there is one.
    ///
    /// Three things read it. An integer literal, to decide which integer it
    /// is: `let b: U8 = 65` has to work, and 65 alone is an `Int`. A record
    /// literal, to decide which record it is when two share its labels. A
    /// lambda, to learn its parameter and result types before its body is
    /// inferred. A *hint*, not a demand — `require` still runs afterwards, so
    /// a wrong one changes which error is reported and never whether one is.
    ///
    /// Consumed by the first `infer` that sees it, and re-armed only where a
    /// type flows through unchanged: the branches of an `if`, the tail of a
    /// block, the arms of a `match`, and the root of a function body, which
    /// is what the declared return type describes. Anywhere else it leaks
    /// into a subexpression that means something different — the `0` in
    /// `array[0]` is an index, whatever the result is being used as.
    pub(crate) hint: Option<Type>,
    /// Calls written with `!`.
    ///
    /// A call that can leave the function has to say so at the call site —
    /// that is the whole justification for the mark in
    /// `docs/design/effects.md`. Recorded rather than checked inline because
    /// the inner expression is inferred before its parent is known.
    pub(crate) marked: Vec<ExprId>,
    /// Callees declared to raise nothing, by the callee's expression.
    ///
    /// **Declared, not instantiated.** `List::map(xs, f)` raises `'er`, and
    /// where `f` cannot fail that is nothing at all, but the `!` a caller
    /// writes there is right for the function and may be right for the next
    /// `f`. Only a row that is closed and empty where it was written is here.
    pub(crate) raises_nothing: HashSet<ExprId>,
    /// Every `!` with nothing under it that could raise; see
    /// [`crate::BodyTypes::unused_marks`].
    pub(crate) unused_marks: std::collections::BTreeSet<ExprId>,
    /// How many `catch` operands enclose the expression being inferred, in the
    /// current function or closure — a closure starts again at zero, because
    /// it is compiled as a function of its own and an outer `catch` is not
    /// on its stack.
    pub(crate) catching: usize,
    /// Every `raise` whose value's type was still a variable when it was
    /// checked, to be charged once the type settles. See
    /// [`Checker::settle_raises`].
    pub(crate) pending_raises: Vec<PendingRaise>,
    /// Row tails this machinery made, each solved after the body from tails
    /// made before it, in the order they were made. See
    /// [`Checker::settle_raises`].
    pub(crate) derived_tails: Vec<DerivedTail>,
    /// Every closure error row, by its tail, with the entries beside it: what
    /// the row said it carried when it was built. See
    /// [`Checker::settle_raises`] for why a closed tail is not the whole row.
    pub(crate) owner_rows: Vec<(Type, Vec<(String, Type)>)>,
    /// Error types a `catch` arm names that nothing in its operand was
    /// known to raise when it was checked, beside tails not solved yet:
    /// the type, those tails, the operand and the `catch`. See
    /// [`Checker::check_late_named_arms`].
    pub(crate) named_late: Vec<(String, Vec<Type>, ExprId, TextRange)>,
    /// The named arms of a `catch` whose operand has tails not solved yet,
    /// with those tails.
    ///
    /// A tail that turns out to carry `Opaque` makes the `catch` one over a
    /// forgotten row after all, and its arms are then checked as
    /// [`Checker::refuse_bare_opaque`] checks the arms of one known to be.
    /// See [`Checker::check_late_named_arms`].
    pub(crate) late_arms: Vec<LateArms>,
    /// The tails a raise of a forgotten row reaches, found when raises are
    /// settled. See [`Checker::forgotten_tails_of`].
    pub(crate) forgotten_tails: Vec<Type>,
    /// Record updates whose base was a variable when they were reached. See
    /// [`Checker::settle_updates`].
    pub(crate) pending_updates: Vec<PendingUpdate>,
    pub(crate) errors: Vec<HirError>,
    /// The initializer, when this body is a constant's, checked at its
    /// declaration with no mention to give it a context. See
    /// [`Checker::kept`].
    pub(crate) initializer: Option<ExprId>,
    /// Of `errors`, the ones a constant's initializer reports from its
    /// declaration: the indices of each, in order. Only filled when
    /// [`Checker::initializer`] is set.
    ///
    /// **An allow-list, because the default is "the mention decides".** The
    /// declaration has no expected type, no capabilities in scope, no
    /// function to return from and no loop, and an error that turns on any of
    /// those is a guess about a mention that may supply it: a closure naming
    /// a capability label its mention's row hands it, a record literal two
    /// types fit that its mention's `let` picks between, a `return` from the
    /// function it is named in. Each was a correct program refused. So
    /// nothing is kept unless it is marked here, and a new kind of error is
    /// left to the mention until somebody shows it holds at every mention.
    ///
    /// What is marked: the constant's annotation checked against its
    /// initializer -- `const A: Int = "s"` -- when the annotation names a
    /// type that exists. A mention lowers the initializer alone, so this is
    /// the only place the annotation is checked at all. What lowering finds
    /// (a name that resolves to nothing, a cycle, `break` outside a loop) is
    /// not the checker's, and `diagnostics` keeps it.
    ///
    /// **What it costs: a type error that holds whatever the mention wants is
    /// left to the mention too.** `const A = 1 + true;` named nowhere is
    /// refused nowhere. Telling it apart from the refusals above needs each
    /// error to say what it depended on, which the checker does not record.
    pub(crate) kept: Vec<usize>,
}

/// A record update, `{ ..base, field: value }`, whose base's type was not
/// known when it was checked: an unannotated lambda parameter is solved by
/// the call after the lambda.
pub(crate) struct PendingUpdate {
    pub(crate) base: ExprId,
    /// The base's type, a variable when recorded.
    pub(crate) ty: Type,
    pub(crate) fields: Vec<(String, ExprId)>,
    /// The whole update, where a privacy refusal goes.
    pub(crate) range: TextRange,
}

/// A `raise` of a value whose type was not known yet.
///
/// **Such a raise used to be charged to no row at all.** `fn (e) => (if b {
/// raise e } else { fs()! }) catch { .. }` pushed no demand for `raise e`, so
/// neither the `catch` beside it nor the closure's own row saw it, and the
/// error escaped a function the checker had called infallible: exit 130 with
/// no message, later a trap. Its demand carries `tail`, a row variable, and
/// that variable is solved to whatever of the raise is left once the type
/// has settled and the `catch`es around it have had their say.
pub(crate) struct PendingRaise {
    /// The raised value's type, a variable when recorded.
    pub(crate) ty: Type,
    /// The row variable standing for this raise in its demand.
    pub(crate) tail: Type,
    pub(crate) range: TextRange,
    /// How many lambdas enclosed the raise: only a `catch` in the same body
    /// is around it, since a closure is compiled as a function of its own.
    pub(crate) depth: usize,
    /// The `catch`es whose operand it is in, innermost first.
    pub(crate) handlers: Vec<Handler>,
}

/// A row tail standing for others, solved once the body is inferred.
///
/// **Defined, never linked.** Merging used to hang each tail off the end of
/// the last, a linked list threaded through the raises: the same closure
/// called twice linked a tail to itself, and `khora check` then refused with
/// "infinite type" or walked the loop for ever, and two closures merged in
/// both orders made a two-tail cycle. A derived tail is defined only in
/// terms of tails that existed before it, and is solved after all of them,
/// so there is no chain to walk and no order in which one can loop.
pub(crate) enum DerivedTail {
    /// A closure's body merged several open rows: `head` is what the
    /// closure's row carries, and stands for everything in every member.
    Merged { head: Type, members: Vec<Type> },
    /// A `catch` with named arms whose operand's row ended in `source`: `out`
    /// is what leaves the `catch`, which is `source` less what the arms name.
    Caught { out: Type, source: Type, arms: Vec<(String, Type, TextRange)> },
}

/// What one `catch` handles, as far as a raise not yet typed is concerned.
pub(crate) enum Handler {
    /// A `_` arm: everything.
    Everything,
    /// A binding arm, at the type the binding was given.
    Binds(Type, TextRange),
    /// Named arms: each error type and the instantiation its arm was bound at.
    Named(Vec<(String, Type, TextRange)>),
}

impl<'a> Checker<'a> {
    fn error(&mut self, message: impl Into<String>, range: TextRange) {
        self.errors.push(HirError { message: message.into(), range });
    }

    pub(crate) fn check_function(&mut self) {
        for (i, pat) in self.body.params.iter().enumerate() {
            let ty = self.signature.params.get(i).cloned().unwrap_or(Type::Unknown);
            self.bind_pattern(*pat, &ty);
        }
        // `with { ledger: Ledger }` binds `ledger` for the body at the type the
        // row gave it.
        let required = match self.signature.requires.clone() {
            Type::Row { fields, .. } => fields,
            _ => Vec::new(),
        };
        for (label, pat) in self.body.evidence.clone() {
            let ty = required
                .iter()
                .find(|(l, _)| *l == label)
                .map(|(_, t)| t.clone())
                .unwrap_or(Type::Unknown);
            self.bind_pattern(pat, &ty);
        }

        let Some(root) = self.body.root else { return };
        let expected = self.signature.ret.clone();
        // **The declared return type is what the body is for**, so it is the
        // hint for the root the way an annotation is the hint for a `let`.
        // Without it `fn f() -> U8 { 200 }` was refused, because the literal
        // decided it was an `Int` before anything mentioned `U8`, and a record
        // literal in tail position had to be found by its labels even though
        // the signature had already said which record it was.
        self.hint = Some(self.unifier.zonk(&expected));
        let actual = self.infer(root);
        if let Err(why) = self.unifier.unify(&expected, &actual) {
            let expected = self.unifier.zonk(&expected);
            let actual = self.unifier.zonk(&actual);
            let range = self.body.range(root);
            // The plain mismatch would read "expected `Int`, found `Bool`",
            // which repeats what the sentence already said.
            let message = match why {
                Mismatch::Types { expected: inner, found: got } => {
                    let inner = self.unifier.zonk(&inner);
                    let got = self.unifier.zonk(&got);
                    let detail = disagreement((&expected, &actual), (&inner, &got));
                    let head = format!("this function returns `{expected}`,");
                    let remedy = self.failure_for_its_error(&expected, &actual, range);
                    format!("{head} but its body has type `{actual}`{detail}{remedy}")
                }
                // The other mismatches are whole sentences of their own, so
                // they are joined rather than folded into "but its body ...",
                // which produced "but its body `A` is a type the caller
                // chooses".
                other => {
                    let remedy = self.closure_remedy(&other, &expected, &actual, range);
                    format!("this function returns `{expected}`; {other}{remedy}")
                }
            };
            self.error(message, range);
            self.blame_lost_value(root, &expected, &actual);
        }
    }

    /// Infers `id` and requires it to fit `expected`.
    fn expect(&mut self, id: ExprId, expected: &Type, context: &str) -> Type {
        // Armed for the literal case and cleared by the `infer` below whatever
        // it turns out to be, so it can never be read by an unrelated later
        // expression.
        self.hint = Some(self.unifier.zonk(expected));
        let actual = self.infer(id);
        let range = self.body.range(id);
        if !self.require(expected, &actual, context, range) {
            self.blame_lost_value(id, expected, &actual);
        }
        actual
    }

    /// Points the mismatch just reported at what lost the value, when a value
    /// was wanted from `id` and it gave `()`.
    ///
    /// **What this prevents: a block blamed for a semicolon.** `{ n * 2; }`
    /// where an `Int` was wanted said "expected `Int`, found `()`" and
    /// underlined the whole block, which names neither the `;` nor the value
    /// the reader can see is there. The same for an `if` with no `else`.
    ///
    /// The `;` is only blamed after an expression that has the type wanted.
    /// After any other, `print("done");` say, taking it away mends nothing.
    ///
    /// Whether it did, so that a caller with several places to look stops at
    /// the first.
    fn blame_lost_value(&mut self, id: ExprId, wanted: &Type, found: &Type) -> bool {
        let (wanted, found) = (self.unifier.zonk(wanted), self.unifier.zonk(found));
        if !matches!(found, Type::Unit) || matches!(wanted, Type::Unit) {
            return false;
        }
        let Some((at, why)) = self.lost_value(id, &wanted) else { return false };
        let range = self.body.range(at);
        if let Some(said) = self.errors.last_mut() {
            said.message.push_str(why);
            said.range = range;
        }
        true
    }

    /// Where in `id` a value of type `wanted` was dropped, and what to say.
    fn lost_value(&self, id: ExprId, wanted: &Type) -> Option<(ExprId, &'static str)> {
        match self.body.expr(id) {
            Expr::Block { tail: Some(tail), .. } => self.lost_value(*tail, wanted),
            Expr::Block { stmts, tail: None } => {
                let Some(Stmt::Expr(last)) = stmts.last() else { return None };
                let ty = self.unifier.zonk(self.exprs.get(last)?);
                could_be(&ty, wanted).then_some((
                    *last,
                    ". The `;` after this drops its value; remove the `;` to keep it",
                ))
            }
            Expr::If { else_branch: None, .. } => Some((
                id,
                ". This `if` has no `else`, so it gives nothing when its condition is false; \
                 add an `else`, and give a value in both",
            )),
            Expr::If { then_branch, else_branch: Some(other), .. } => {
                self.lost_value(*then_branch, wanted).or_else(|| self.lost_value(*other, wanted))
            }
            Expr::Match { arms, .. } => {
                arms.iter().find_map(|arm| self.lost_value(arm.body, wanted))
            }
            _ => None,
        }
    }

    /// Reports a literal that cannot be the fixed-width integer being asked of
    /// it.
    ///
    /// A compile-time version of the overflow trap, and the same reasoning:
    /// `let b: U8 = 300` is a mistake with one right answer, and truncating it
    /// silently to 44 is the kind of thing that is found in production.
    fn check_literal_fits(&mut self, text: &str, kind: IntKind, range: TextRange) {
        let Ok(value) = khora_syntax::number::int_literal_signed(text) else {
            // Too wide for even an i128, so certainly too wide for this.
            // [`Self::check_int_literal`] is the `Int` path's version. A
            // malformed literal never gets here: the parser refused it.
            self.error(format!("`{text}` does not fit in `{}`", kind.name()), range);
            return;
        };
        let (lo, hi) = kind.range();
        if value < lo || value > hi {
            self.error(
                format!(
                    "`{text}` does not fit in `{}`, which holds {lo} to {hi}",
                    kind.name()
                ),
                range,
            );
        }
    }

    /// Whether a literal with no fixed-width hint fits in an `Int`.
    ///
    /// `Int` is 64 bits and signed, in every base: `0xFFFF_FFFF_FFFF_FFFF` is
    /// eighteen quintillion and does not fit, rather than being read as the
    /// bit pattern of `-1`. A literal meant as bits says which type it is.
    /// Written separately from [`Self::check_literal_fits`] because the
    /// fixed-width one has a range to name and this one does not: every `Int`
    /// has the same bounds, and printing them is what tells a reader whether
    /// their number is close or absurd.
    ///
    /// The code generator keeps its own copy, which is now an assertion about
    /// what reaches it rather than the only place the rule lives.
    fn check_int_literal(&mut self, text: &str, range: TextRange) {
        let fits = khora_syntax::number::int_literal_signed(text)
            .is_ok_and(|value| i64::try_from(value).is_ok());
        if !fits {
            self.error(
                format!(
                    "`{text}` does not fit in an `Int`, which holds {} to {}",
                    i64::MIN,
                    i64::MAX
                ),
                range,
            );
        }
    }

    /// Unifies two types for the information, not for the verdict.
    ///
    /// Used to push an expected type into a call before its arguments are
    /// checked. A failure is dropped: the caller is speculating, and the real
    /// check happens where the expectation came from.
    ///
    /// The deferred-projection bookkeeping still happens: `settle_projections`
    /// pairs the unifier's deferred list with `self.projections` by position, so
    /// leaving one out slides every later diagnostic onto the wrong range.
    fn hint_at(&mut self, expected: &Type, found: &Type, range: TextRange) {
        let before = self.unifier.deferred_len();
        let _ = self.unifier.unify(expected, found);
        for _ in before..self.unifier.deferred_len() {
            self.projections.push((range, "this call".to_string()));
        }
    }

    /// Reports any type the checker finished without working out.
    ///
    /// **`Unknown` is a silence, not a type.** Being compatible with everything
    /// is what makes it useful downstream of an error — one mistake should not
    /// become five — and what makes it invisible when nothing went wrong.
    /// Errata 24, 26, 27, 30 and 40 are the same sentence about different
    /// holes, the last found by the *code generator* three layers away.
    ///
    /// So a body the checker finished cleanly must have no `Unknown` left in
    /// it. One that is there means either an ambiguity nothing reported or a
    /// gap in the checker, and both are worth a sentence where they happened.
    ///
    /// Run **only when the body is otherwise clean**: after an error `Unknown`
    /// is doing its job. "Clean" means more than this pass being quiet — an
    /// unresolved name or an unparsed fragment leaves one behind too, and those
    /// were reported by a different pass whose errors are not in this list.
    /// Refuses a mention of a generic whose type arguments nothing decided.
    ///
    /// `decode(Raw::Absent)` names `decode<A: Decode>` and nothing in the
    /// program says which `A`. Every use of `A` is behind the bound, so
    /// unification has nothing to work from and leaves the variable free --
    /// which is not an `Unknown` and so was invisible to every check here.
    ///
    /// Monomorphization then has to pick an impl for a type it does not have,
    /// and picked the trait's own method, whose body is the declaration.
    ///
    /// **A `Param` is not undetermined.** Inside a generic function an
    /// instantiation at that function's own parameter is exactly right: `A` is
    /// decided by whoever calls it. Only a unification variable that survived
    /// the body is a question nobody answered.
    fn refuse_undetermined_instantiations(&mut self) {
        let mut blamed: Vec<(TextRange, String)> = Vec::new();
        for (id, (name, args)) in &self.instantiations {
            // **Only a *bounded* parameter, because only a bound dispatches.**
            // `Router::bound<'ef>` declares a row nothing in its signature
            // mentions, so its argument is undetermined for ever and harmless:
            // an unconstrained row is the empty one, and no code is chosen by
            // it. A parameter with a bound is the opposite -- the bound is how
            // the body reaches an impl, and not knowing the type means not
            // having one.
            let Some(signature) = self.types.method_signature_in(name, self.static_homes.get(id)) else {
                continue;
            };
            let bounded = args.iter().enumerate().any(|(at, arg)| {
                signature.bounds.get(at).is_some_and(|traits| !traits.is_empty())
                    && undetermined(&self.unifier.zonk(arg))
            });
            if !bounded {
                continue;
            }
            blamed.push((self.body.range(*id), name.clone()));
        }
        // Narrowest first, and then by position, so one program reports the
        // same way twice: `instantiations` is a hash map and its order is not
        // the program's. Errata 33 is the same argument about a different map.
        blamed.sort_by_key(|(range, name)| (range.len(), range.start(), name.clone()));
        let Some((range, name)) = blamed.first().cloned() else { return };
        self.error(self.why_undetermined(&name), range);
    }

    /// Why nothing decided a bounded type argument — which is two situations
    /// with two different fixes, and one of them cannot be fixed at the call
    /// at all.
    ///
    /// Usually the call is under-annotated, and saying the type fixes it. But
    /// a *trait method that never mentions `Self`* can never be decided from
    /// outside: no argument carries it, no result carries it, and an
    /// annotation has nothing to attach to. That is what a receiver renamed
    /// from `self` to `_self` produces — the trait still compiles, the impls
    /// still compile, and every call site in files nobody touched reports
    /// this. `unused-binding` used to suggest exactly that rename and does not
    /// any more; a hand-written `_self` still reaches here, and now hears what
    /// is wrong instead of being told to annotate, which would not have helped.
    fn why_undetermined(&self, key: &str) -> String {
        // `Map::new`, never the `#Map::new` it is filed under: the message is
        // a line to write.
        let name = traits::readable_key(key);
        let declared = name.split_once("::").and_then(|(owner, method)| {
            self.types.traits.traits.get(owner).and_then(|def| def.method(method))
        });
        if let Some(method) = declared {
            let uses_self = method
                .signature
                .params
                .iter()
                .chain(std::iter::once(&method.signature.ret))
                .any(|ty| crate::traits::mentions_param(ty, "Self"));
            if !uses_self {
                return format!(
                    "`{name}` never mentions `Self`, so no call can say which impl to use \
                     and no annotation can either. A method's first parameter has to be \
                     `self`; anything else — `_self` included — is an ordinary parameter, \
                     and it takes the method away"
                );
            }
        }
        format!(
            "nothing here decides what type `{name}` is used at, and its bound is \
             the only thing that would -- so there is no impl to call. Annotate it: \
             `let value: TheType = {name}(..)`, or say it at the call"
        )
    }

    /// Refuses `Opaque` anywhere but inside a `Raised`, and a named `catch`
    /// arm over `Opaque` at a generic type nothing decided.
    ///
    /// **`Opaque` has no cases and so no drop glue.** A bare value of it
    /// freed the error it carried without releasing what that error owned (a
    /// leak per failure), and raising it said `Opaque` where the error was an
    /// `InventoryError`, so every `catch` after it missed. So a type with
    /// `Opaque` in it anywhere but a `Raised`'s row is refused: an
    /// expression's type, or a generic's type argument -- `Raised::only` at
    /// `E := Opaque`, or `fn f<E>(.. raises E)` handed a `raises Opaque` body.
    ///
    /// **A generic arm must be decided all the way down.** An arm such as
    /// `Gx::X(Option::Some(_))` over a forgotten row is typed only by its
    /// pattern; an argument left a variable anywhere inside it, `Gx<Option<?>>`,
    /// gave the arm an error id of its own, and the `Gx<Option<Int>>` that
    /// arrived went past it to the catch-all.
    ///
    /// The first offending expression in the source is the one reported,
    /// which is where the bare `Opaque` was made.
    pub(crate) fn refuse_bare_opaque(&mut self) {
        fn bare(ty: &Type) -> bool {
            match ty {
                Type::Adt { .. } if crate::is_std_opaque(ty) => true,
                Type::Adt { .. } if crate::raised_row(ty).is_some() => false,
                Type::Adt { args, .. } => args.iter().any(bare),
                Type::Fn { params, ret, .. } => params.iter().any(bare) || bare(ret),
                Type::Tuple(items) => items.iter().any(bare),
                Type::Applied { head, args } => bare(head) || args.iter().any(bare),
                Type::Int
                | Type::Fixed(_)
                | Type::Float
                | Type::Bool
                | Type::Char
                | Type::Str
                | Type::Unit
                | Type::Ptr
                | Type::Never
                | Type::Param(_)
                | Type::Var(_)
                | Type::Const(_)
                | Type::Assoc { .. }
                | Type::Row { .. }
                | Type::Unknown => false,
            }
        }
        fn undecided(ty: &Type) -> bool {
            match ty {
                Type::Var(_) | Type::Unknown => true,
                Type::Adt { args, .. } => args.iter().any(undecided),
                Type::Tuple(items) => items.iter().any(undecided),
                Type::Fn { params, ret, .. } => params.iter().any(undecided) || undecided(ret),
                Type::Applied { head, args } => undecided(head) || args.iter().any(undecided),
                Type::Int
                | Type::Fixed(_)
                | Type::Float
                | Type::Bool
                | Type::Char
                | Type::Str
                | Type::Unit
                | Type::Ptr
                | Type::Never
                | Type::Param(_)
                | Type::Const(_)
                | Type::Assoc { .. }
                | Type::Row { .. } => false,
            }
        }
        let undecided_arms: Vec<(String, TextRange)> = self
            .opaque_arms
            .iter()
            .filter_map(|(ty, range)| {
                let ty = self.unifier.zonk(ty);
                match &ty {
                    Type::Adt { name, args, .. } if args.iter().any(undecided) => Some((name.clone(), *range)),
                    _ => None,
                }
            })
            .collect();
        for (name, range) in undecided_arms {
            self.error(
                format!(
                    "this arm catches `{name}` from a failure that forgot its row, and \
                     nothing says which `{name}` it is. An error is matched by its exact \
                     type, so an arm here could miss the one that arrives: bind a field \
                     whose type decides it, or catch `{name}` before the row is forgotten"
                ),
                range,
            );
        }
        let mut at: Vec<TextRange> = Vec::new();
        for (id, ty) in &self.exprs {
            if bare(&self.unifier.zonk(ty)) {
                at.push(self.body.range(*id));
            }
        }
        for (id, (_, args)) in &self.instantiations {
            if args.iter().any(|a| {
                let a = self.unifier.zonk(a);
                !matches!(a, Type::Row { .. }) && bare(&a)
            }) {
                at.push(self.body.range(*id));
            }
        }
        at.sort_by_key(|r| (r.start(), r.len()));
        if let Some(range) = at.first().copied() {
            self.error(
                "`Opaque` is only ever held inside a `Raised`: a failure that forgot its \
                 row has no type of its own to be used at. Keep it as `Raised<Opaque>`, \
                 and raise that into a `catch` to get at the error"
                    .to_string(),
                range,
            );
        }
    }

    pub(crate) fn check_unknowns(&mut self) {

        if !self.errors.is_empty() || !self.body.errors.is_empty() {
            return;
        }
        let visited: Vec<ExprId> = self.exprs.keys().copied().collect();
        if visited
            .iter()
            .any(|id| matches!(self.body.expr(*id), Expr::Missing | Expr::Unresolved(_)))
        {
            return;
        }

        // **A generic call whose type argument nothing decided.** This is not
        // an `Unknown` -- inference made a variable for it and simply never
        // solved it -- so the walk below cannot see it, and it used to reach
        // the backend, which picked the trait's own bodyless method and said
        // ``Decode::schema` has no body` against the blank line after the end
        // of the program.
        //
        // That is the check/build split this repository has closed twice: an
        // ambiguity is a type error, and a type error belongs to `khora check`.
        // Reported before the walk because it is the cause; an undetermined
        // argument usually leaves nothing else to see.
        self.refuse_undetermined_instantiations();
        if !self.errors.is_empty() {
            return;
        }

        let mut found: Vec<TextRange> = Vec::new();
        for id in visited {
            let ty = self.exprs[&id].clone();
            if matches!(self.unifier.zonk(&ty), Type::Unknown) {
                found.push(self.body.range(id));
            }
        }
        // One report, at the *narrowest* expression. They cascade — an
        // expression of unknown type makes the block around it one too — and
        // the smallest range is the innermost, which is where the trail starts.
        found.sort_by_key(|r| (r.len(), r.start()));
        let Some(range) = found.first().copied() else { return };

        // The const is looked for across *every* unknown expression rather
        // than only the narrowest, because it is usually not the narrowest.
        // `with { clock: fixed_clock }` binds a local from the constant, and
        // the shortest range with no type is the later use of `clock` — a
        // symptom two lines below the cause. Reporting the cause is the whole
        // point of the special case.
        if let Some((at, name)) = found.iter().find_map(|r| self.const_at(*r).map(|n| (*r, n))) {

            // **A constant from another module with no type written on it has
            // a fix, and the generic message below does not name it.** What a
            // file learns of another is read off its syntax, before anything
            // is inferred, so a constant there has the type its annotation
            // says or none. Sending somebody to report that as a gap in the
            // compiler costs them an hour; the annotation costs a word.
            self.error(
                format!(
                    "`{name}` is a `const` declared in another module with no type written on \
                     it, and its type is not worked out from here. Write it where the constant \
                     is declared: `pub const {name}: TheType = ..`"
                ),
                at,
            );
            return;
        }

        self.error(
            "the type of this expression was never worked out, and nothing else was \
             reported — so either it needs an annotation, or this is a gap in the \
             compiler worth reporting"
                .to_string(),
            range,
        );
    }

    /// The name of the `const` at `range`, if that is what is there.
    ///
    /// By range rather than by id because that is what [`Self::check_unknowns`]
    /// has left by the time it reports: the ids were consumed picking the
    /// narrowest one.
    ///
    /// Always one from another module: lowering replaces a mention of this
    /// file's own with its initializer, so no path to it is left to find.
    fn const_at(&self, range: TextRange) -> Option<String> {
        self.body.exprs().find_map(|(id, expr)| {
            if self.body.range(id) != range {
                return None;
            }
            match expr {
                khora_hir::body::Expr::Path(khora_hir::Resolution::Item {
                    name,
                    kind: khora_hir::ItemKind::Const,
                    ..
                }) => Some(name.clone()),
                _ => None,
            }
        })
    }

    /// Why a field read did not find its field.
    ///
    /// Usually the plain answer, but not always. `type_of_syntax` reads a name
    /// out of a signature without checking that anything answers to it, while
    /// the type's *fields* arrive only with the import. So a file annotating
    /// `List<Pair<K, V>>` without importing `Pair` checks the annotation and
    /// then reports that `Pair` has no field `key` — a sentence about the wrong
    /// thing, since the fields are not missing, the type is.
    ///
    /// The two halves should agree, and until they do this at least says which
    /// of them went wrong.
    ///
    /// **A failure held as a `Raised` is not its error**, and that is said
    /// first. The rest of this sent the reader of `trouble.message` to import
    /// `Raised`, and then, with the import there, to "has no field `message`".
    fn why_no_field(&self, base: ExprId, owner: &Type, name: &str) -> String {
        let owner = &self.unifier.zonk(owner);
        if let Some(row) = crate::raised_row(owner) {
            return self.why_not_the_errors_field(base, owner, row, name);
        }
        if let Some(type_name) = self.undeclared_adt(owner) {
            if let Some((whose, instead)) = self.under_a_second_name(owner) {
                return format!("`{whose}` is not in scope here, so nothing is known about its fields: {instead}");
            }
            return format!(
                "`{type_name}` is not in scope here, so nothing is known about its fields \
                 — add it to an `import`"
            );
        }
        format!("`{owner}` has no field `{name}`{}", self.near_field(owner, name))
    }

    /// What to write for `failure.name`, where `failure` is a `Raised`.
    fn why_not_the_errors_field(&self, base: ExprId, owner: &Type, row: &Type, name: &str) -> String {
        let held = match self.body.expr(base) {
            Expr::Local(local) => self.body.local(*local).name.clone(),
            _ => "failure".to_string(),
        };
        let errors: Vec<&Type> = match row {
            Type::Row { fields, .. } => fields.iter().map(|(_, ty)| ty).collect(),
            _ => Vec::new(),
        };
        let written = crate::raised_written(row);
        let import = self.raised_import(owner);
        match errors.as_slice() {
            // `Raised::only` answers for exactly one type.
            [one] if !crate::is_std_opaque(one) => format!(
                "a `Raised<{written}>` holds an error and has no field `{name}` of its own; write \
                 `Raised::only({held}).{name}`{import}"
            ),
            _ => format!(
                "a `Raised<{written}>` holds one of several errors and has no field `{name}` of its \
                 own. `Raised::only` is for a failure of one type; here, raise it into a `catch` \
                 with an arm for each, `(raise {held}) catch {{ .. }}`"
            ),
        }
    }

    /// What to add to advice that names `Raised`, in a file that has not
    /// imported it. `failure` is the `Raised`'s type.
    fn raised_import(&self, failure: &Type) -> &'static str {
        match self.undeclared_adt(failure) {
            Some(_) => ", with `Raised` imported from `std::core`",
            None => "",
        }
    }

    /// The first name in `ty` that a signature mentions and this module never
    /// imported, if there is one.
    ///
    /// The same split [`Self::why_no_field`] describes: `type_of_syntax` reads
    /// a name out of a signature whether or not anything here answers to it,
    /// while the *declaration* — fields, impls, everything else that is known
    /// about it — arrives only with the import. Every question asked of such a
    /// type gets the answer "no", and every one of those answers is a sentence
    /// about the wrong thing.
    ///
    /// The head only, deliberately. An argument that is not in scope is the
    /// caller's business when the container's impl needs it, and asking about
    /// one here would name a type the message is not about.
    pub(crate) fn undeclared_adt<'t>(&self, ty: &'t Type) -> Option<&'t str> {
        let Type::Adt { name, home, .. } = ty else { return None };
        // **By its declaration, not its name.** A file with a `Health` of its
        // own, reading a field of the `Health` another module's function
        // returned, was told that `Health` has no such field: true of its own,
        // which was not the one in hand. A type with no home is the
        // compiler's or never resolved, and only its name can be asked about.
        let here = match (home, self.types.homes.of(name)) {
            (Some(home), Some((module, declared))) => &module == home && &declared == name,
            (None, _) | (_, None) => self.types.adts.contains_key(name),
        };
        let known = here
            || self
                .types
                .variants
                .iter()
                .any(|v| &v.type_name == name && (home.is_none() || v.home.is_none() || &v.home == home));
        (!known).then_some(name.as_str())
    }

    /// For an undeclared type whose name this file uses for another: the type
    /// with its module, and the import that brings it in beside the other.
    ///
    /// **What this prevents: advice that is refused.** "Add `Health` to an
    /// `import`" in a file with a `Health` of its own is two types under one
    /// name.
    pub(crate) fn under_a_second_name(&self, ty: &Type) -> Option<(String, String)> {
        let name = self.undeclared_adt(ty)?;
        self.types.homes.of(name)?;
        let Type::Adt { home: Some(home), .. } = ty else { return None };
        let module = home.segments().join("::");
        let mut letters = home.segments().last()?.chars();
        let prefix: String = letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect();
        Some((
            format!("{module}::{name}"),
            format!(
                "`{name}` here is another type. Import it under a second name, as \
                 `import {module}::{{{name} as {prefix}{name}}};`"
            ),
        ))
    }

    /// The type argument that cost a generic its `Show`, if that is the story.
    ///
    /// **Which type the reader has to change.** `Show for Option<A>` is
    /// written `impl<A: Show>`, so `Option<Count>` has no `Show` exactly when
    /// `Count` has none — and a message naming `Option<Count>` sends somebody
    /// to fix a type they did not declare and may not touch. Both of the
    /// suggestions it then makes are refused: `derive(Show)` wants a
    /// declaration site, and a second `impl Show for Option<..>` collides with
    /// the one `std` already wrote.
    ///
    /// Answers only when the head itself is fine and exactly one argument is
    /// not, which is the case worth a different sentence. Two bad arguments
    /// would make "because `X` has none" a half-truth, and there the general
    /// message is the honest one.
    pub(crate) fn unshowable_argument(&mut self, ty: &Type) -> Option<String> {
        let Type::Adt { args, .. } = ty else { return None };
        let mut culprits = args.iter().filter(|a| !self.satisfies(SHOW, a));
        let first = culprits.next()?;
        if culprits.next().is_some() {
            return None;
        }
        // A variable has no `Show` because nothing is known about it yet, not
        // because it lacks an impl, and telling somebody to `derive(Show)` on
        // `A` is not a thing they can write.
        if matches!(first, Type::Var(_) | Type::Unknown) {
            return None;
        }
        Some(first.to_string())
    }

    /// Whether these two are one name, one of which did not resolve.
    ///
    /// [`Type::Adt`]'s `home` is `None` for a name nothing answered to, and
    /// that failure is reported where it happened. When such a phantom is
    /// then compared against the real declaration it stands in for, both
    /// sides print the same word, the mismatch qualifies them to tell them
    /// apart, and the reader is shown a type disagreeing with itself.
    pub(crate) fn is_phantom_of(&self, left: &Type, right: &Type) -> bool {
        let (
            Type::Adt { name: left_name, home: left_home, .. },
            Type::Adt { name: right_name, home: right_home, .. },
        ) = (left, right)
        else {
            return false;
        };
        left_name == right_name && (left_home.is_none() || right_home.is_none())
    }

    /// Whether `ty` mentions anywhere a name that did not resolve.
    ///
    /// [`Type::Adt`]'s `home` is `None` for exactly that, and its own note
    /// says the failure is "an error already reported" — so a caller here is
    /// deciding whether to stay quiet, not whether to look further.
    ///
    /// **Every shape, not just the head.** The phantom is usually somewhere
    /// inside: `raises EnvError` without the import puts it in a row, and the
    /// row is what the call site compares against.
    pub(crate) fn unresolved_adt(&self, ty: &Type) -> bool {
        match ty {
            Type::Adt { home, args, .. } => {
                home.is_none() || args.iter().any(|arg| self.unresolved_adt(arg))
            }
            Type::Row { fields, tail } => {
                fields.iter().any(|(_, t)| self.unresolved_adt(t))
                    || tail.as_deref().is_some_and(|t| self.unresolved_adt(t))
            }
            Type::Tuple(items) => items.iter().any(|t| self.unresolved_adt(t)),
            Type::Applied { head, args } => {
                self.unresolved_adt(head) || args.iter().any(|t| self.unresolved_adt(t))
            }
            Type::Fn { params, ret, requires, raises } => {
                params.iter().any(|t| self.unresolved_adt(t))
                    || self.unresolved_adt(ret)
                    || self.unresolved_adt(requires)
                    || self.unresolved_adt(raises)
            }
            Type::Assoc { owner, .. } => self.unresolved_adt(owner),
            _ => false,
        }
    }

    /// Whether an assignment's target may be written.
    ///
    /// Lowering already rejects the targets that are wrong on their face — a
    /// literal, a call, a binding that is not `mut`. What is left is a *field*,
    /// and whether that may be written is a question about its record's
    /// declaration, which only the checker has read.
    fn check_writable(&mut self, target: ExprId, range: TextRange) {
        let Expr::Field { base, name } = self.body.expr(target).clone() else { return };
        let owner = self.infer(base);
        let owner = self.unifier.zonk(&owner);
        let Some(variant) = self.types.record_of(&owner) else { return };
        if variant.field(&name).is_none() || variant.is_mut(&name) {
            return;
        }
        self.error(
            format!(
                "cannot assign to `{name}`, which `{}` does not declare `mut`",
                variant.type_name
            ),
            range,
        );
    }

    /// Retries the projections that were waiting on their owner.
    ///
    /// Run after the body, for the same reason `check_effects` is: the fact
    /// that settles `?A` in `extract(Num::spec())` is the call's return type,
    /// and that is not known until the expression it sits in has been
    /// inferred. `docs/design/associated-items.md` decides this (D3).
    pub(crate) fn settle_projections(&mut self) {
        let sites = std::mem::take(&mut self.projections);
        for ((_, why), (range, context)) in self.unifier.settle().into_iter().zip(sites) {
            let Some(why) = why else { continue };
            self.error(format!("{context}: {why}"), range);
        }
    }

    /// Checks every integer literal pattern against the type its value
    /// settled to: a `Fixed` against its range, an `Int` -- or a variable
    /// nothing solved, which is defaulted to `Int` -- against `Int`'s.
    ///
    /// **Every literal is held to the value's type too.** Nothing compared
    /// them: `1` over a `String` passed `khora check` and panicked the code
    /// generator, and `true` over an `Int` made a module LLVM refuses.
    pub(crate) fn settle_literal_patterns(&mut self) {
        for (pat, ty) in std::mem::take(&mut self.literal_pats) {
            let Pat::Literal(literal) = self.body.pat(pat).clone() else { continue };
            let range = self.body.pat_range(pat);
            let found = self.unifier.zonk(&ty);
            let own = match (&literal, &found) {
                (Literal::Int(text), Type::Fixed(kind)) => {
                    self.check_literal_fits(text, *kind, range);
                    continue;
                }
                (Literal::Int(text), Type::Int | Type::Var(_)) => {
                    self.check_int_literal(text, range);
                    continue;
                }
                // No type to disagree with: somebody else's error, or a value
                // that never arrives.
                (_, Type::Unknown | Type::Var(_) | Type::Never) => continue,
                (Literal::Int(_), _) => Type::Int,
                (Literal::Float(_), _) => Type::Float,
                (Literal::Bool(_), _) => Type::Bool,
                (Literal::Char(_), _) => Type::Char,
                (Literal::Str(_), _) => Type::Str,
            };
            if own == found {
                continue;
            }
            let advice = match (&literal, &found) {
                (Literal::Int(text), Type::Float) => format!(". Write `{text}.0`"),
                _ => String::new(),
            };
            self.error(
                format!("this pattern is a literal `{own}`, and the value here is a `{found}`{advice}"),
                range,
            );
            self.broken_pats.insert(pat);
        }
    }

    /// Checks every `match` for coverage, now that the types are settled.
    ///
    /// **Run after the body rather than during it**, and that ordering is the
    /// whole of the fix. Exhaustiveness is a question about the scrutinee's
    /// type: to know that `Err(NotFound(id))` covers every `Err`, the checker
    /// has to know the error type is `UserError` and that `NotFound` is its
    /// only case. Asked mid-inference, the answer was `Result<String, ?12>` --
    /// an unsolved variable has no constructors, so the arm covered part of
    /// `Err`'s space and the rest was reported missing.
    ///
    /// That made the idiom `testing.md` teaches fail to compile:
    ///
    /// ```khora
    /// let result = attempt(fn () => load_user(999)!);
    /// match result {
    ///   Result::Ok(_) => assert(false),
    ///   Result::Err(UserError::NotFound(id)) => assert(id == 999),
    /// }
    /// ```
    ///
    /// `pattern Err(_) not covered`, for a type with one variant. The error
    /// row reaches `?12` through `attempt`'s signature and a lambda's
    /// `raises`, which is a deferred constraint -- so it was still a variable
    /// at the `match` and was `UserError` a few lines later. Annotating the
    /// `let` made it compile, which is what told everybody it was a bug rather
    /// than a rule.
    ///
    /// After `settle_projections`, for the same reason that one runs after the
    /// body: `?A` in `extract(Num::spec())` is settled by the call it sits in.
    pub(crate) fn settle_coverage(&mut self) {
        for mut asked in std::mem::take(&mut self.coverage) {
            asked.scrutinee = self.unifier.zonk(&asked.scrutinee);
            self.report_match_coverage(&asked);
        }
        self.settle_lets();
    }
}

/// Whether a value of type `found` would do where `wanted` is, going by what
/// is known of both: a hole in either could be anything.
///
/// For wording a message, never for deciding whether to give one. The unifier
/// answers that, and asking it here would solve variables as a side effect.
fn could_be(found: &Type, wanted: &Type) -> bool {
    match (found, wanted) {
        // It never gets as far as its `;`.
        (Type::Never, _) => false,
        (Type::Var(_) | Type::Unknown, _) | (_, Type::Var(_) | Type::Unknown) => true,
        (Type::Adt { name: a, home: x, args: p }, Type::Adt { name: b, home: y, args: q }) => {
            a == b && x == y && p.len() == q.len() && p.iter().zip(q).all(|(p, q)| could_be(p, q))
        }
        (Type::Tuple(p), Type::Tuple(q)) => {
            p.len() == q.len() && p.iter().zip(q).all(|(p, q)| could_be(p, q))
        }
        _ => found == wanted,
    }
}

/// Whether a type still holds a unification variable nothing solved.
///
/// Distinct from `settled`: a `Param` is settled from this angle -- it is a
/// type somebody else chooses, which is an answer -- while a `Var` that
/// survived the body is a question that was never put to anybody.
fn undetermined(ty: &Type) -> bool {
    match ty {
        Type::Var(_) | Type::Unknown => true,
        Type::Adt { args, .. } | Type::Applied { args, .. } => args.iter().any(undetermined),
        Type::Tuple(items) => items.iter().any(undetermined),
        Type::Fn { params, ret, .. } => params.iter().any(undetermined) || undetermined(ret),
        _ => false,
    }
}

/// One `match`, or the arms of a `catch` over one error type, whose coverage
/// is still to be checked.
pub(crate) struct Coverage {
    pub(crate) scrutinee: Type,
    pub(crate) arms: Vec<khora_hir::body::MatchArm>,
    pub(crate) range: TextRange,
    /// Whether these are a `catch`'s arms, so that a missing one is said of
    /// the word the reader wrote.
    pub(crate) of_catch: bool,
    /// A `catch` has an arm for whatever these leave, so only the arms among
    /// them that nothing reaches are worth reporting.
    pub(crate) rest_taken: bool,
}
