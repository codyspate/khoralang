//! Lowering one function body to LLVM IR.
//!
//! # The two conventions everything else follows from
//!
//! **Divergence is `None`.** Lowering an expression returns
//! `Option<BasicValueEnum>`, and `None` means control does not continue past
//! it — a `return`, a `break`, a block that ended in one. The current basic
//! block already has a terminator at that point, and appending to a terminated
//! block is invalid IR that LLVM only notices at verification, a long way from
//! the mistake. Threading it through the return type makes the compiler refuse
//! to let a caller ignore it.
//!
//! **A boxed value is owned by whoever holds it.** `khora-perceus` says a read
//! of a boxed local `dup`s and a block `drop`s what it declared; the gaps it
//! leaves — a discarded temporary, a `match` scrutinee, an overwritten `mut`
//! binding, an early exit past a scope — are closed here, because they are
//! properties of the control flow graph rather than of the HIR. Every one of
//! them is marked in the code below.
//!
//! # Reading the `build_*` calls
//!
//! inkwell returns `Result<_, BuilderError>` from every builder method and this
//! module unwraps all of them. A `BuilderError` means an unset insertion point
//! or mismatched operand types: both are bugs in this file, never in the
//! program being compiled. Anything a Khora program can cause goes through
//! [`Backend::error`] and comes back as a `BuildError`.

use std::collections::HashMap;

use inkwell::basic_block::BasicBlock;
use inkwell::types::BasicTypeEnum;
use inkwell::values::{BasicValueEnum, FunctionValue, IntValue, PointerValue};
use inkwell::{AddressSpace, AtomicOrdering, AtomicRMWBinOp, IntPredicate};

use khora_hir::body::{
    BinOp, Body, Expr, ExprId, Literal, LocalId, MatchArm, Pat, PatId, Stmt, UnOp,
};
use khora_perceus::{is_boxed, owns_a_reference, RcPlan};
use khora_types::{BodyTypes, Type, VariantInfo};
use text_size::TextRange;

use crate::backend::{
    can_raise, evidence_of, Backend, CLOSURE_ADAPTER_TAG,
};
use crate::runtime::{self, FIELD_WORD, STRING_BYTES_OFFSET, STRING_LEN_FIELD, STRING_TAG};

/// The result of lowering an expression: `None` when control diverged.
type Flow<'ctx> = Option<BasicValueEnum<'ctx>>;

/// Emits the body of one Khora function.
pub(crate) fn emit_function<'ctx>(
    be: &mut Backend<'ctx>,
    name: &str,
    body: &Body,
    plan: Option<&RcPlan>,
    types: &BodyTypes,
    mono: &khora_types::mono::Instances,
) {
    let Some(function) = be.definition(name) else { return };
    // `name` is a specialization's symbol, so the signature has to come from
    // the instance table rather than from the source signatures.
    let Some(signature) = be.signature_of(name) else { return };
    let empty = RcPlan::default();
    let raises = can_raise(&signature);
    let tagged = !raises && !be.untagged.contains(name);
    let entry_poll = be.poll_at_entry.contains(name);

    let entry = be.ctx.append_basic_block(function, "entry");
    be.builder.position_at_end(entry);

    let mut lower = Lower {
        be,
        body,
        plan: plan.unwrap_or(&empty),
        types,
        mono,
        function,
        owner: name.to_string(),
        ret: signature.ret.clone(),
        raises,
        tagged,
        entry_poll,
        slots: HashMap::new(),
        scopes: Vec::new(),
        reuse: None,
        loops: Vec::new(),
        catches: Vec::new(),
        incoming: HashMap::new(),
        aborted: false,
        asserts: 0,
        plain_exit: None,
    };

    lower.allocate_slots();
    lower.take_evidence(&signature);
    lower.bind_parameters();
    // `std::core::acquire`: the hold on the `Scope` handler's entry poll,
    // taken here and given back by a cleanup of the outermost scope, so the
    // normal return, an unwind from the handler and every other way out end
    // it. `Backend::acquire_holds`.
    if lower.be.acquire_holds.contains(name) {
        let begin = lower.be.rt.acquire_begin;
        lower.be.builder.build_call(begin, &[], "").expect("taking acquire's hold");
        if let Some(outermost) = lower.scopes.last_mut() {
            outermost.push(Cleanup::AcquireHold);
        }
    }
    // A body that is not a block has no scope of its own to poll inside, and
    // owns no binding the poll's unwind would have to release but the
    // parameters, which `take_evidence`'s scope and the plan cover.
    if lower.entry_poll && !matches!(body.root.map(|r| body.expr(r)), Some(Expr::Block { .. })) {
        lower.entry_poll = false;
        lower.check_cancellation_at_entry();
    }

    let value = match body.root {
        Some(root) => lower.expr(root),
        None => Some(lower.be.unit_value()),
    };
    // The scope `take_evidence` opened for the capabilities this body cannot
    // name. Left on the ordinary path here; `unwind_to` covers a `return` and
    // a `raise`, which is why they are a scope rather than a list.
    if value.is_some() {
        lower.leave_scope();
    }
    lower.finish(value);
}

/// Emits the function one lambda was lifted to.
///
/// The lambda's body is an expression in the *enclosing* function's arena, so
/// this is the same `Body`, the same `BodyTypes` and the same reference-counting
/// plan — only the entry point differs. Captures are read out of the closure
/// object into the slots the body already expects them in, which is what makes
/// the body's own lowering need no notion of a capture at all.
pub(crate) fn emit_closure<'ctx>(
    be: &mut Backend<'ctx>,
    site: &crate::backend::ClosureSite,
    body: &Body,
    plan: Option<&RcPlan>,
    types: &BodyTypes,
    mono: &khora_types::mono::Instances,
) {
    let Some(function) = be.definition(&site.symbol) else { return };
    let Expr::Lambda { evidence, params, body: root, .. } = body.expr(site.expr).clone() else {
        return;
    };
    let empty = RcPlan::default();
    let raises = !matches!(
        &site.raises,
        Type::Row { fields, tail } if fields.is_empty() && tail.is_none()
    );
    // A handle rather than a borrow: `be` is about to be held mutably by the
    // lowering, and the answer to "is this boxed" is needed inside it.
    let unboxed = be.unboxed.clone();
    // A lambda lifted out of a body that calls through a function value may
    // be the far end of that call -- `let f = fn n => .. f(n - 1)` -- so it
    // polls when entered. `Backend::lambdas_poll_in`.
    let entry_poll = be.lambdas_poll_in.contains(&site.owner);

    let entry = be.ctx.append_basic_block(function, "entry");
    be.builder.position_at_end(entry);

    let mut lower = Lower {
        be,
        body,
        plan: plan.unwrap_or(&empty),
        types,
        mono,
        function,
        owner: site.owner.clone(),
        ret: site.ret.clone(),
        raises,
        tagged: !raises,
        entry_poll,
        slots: HashMap::new(),
        scopes: Vec::new(),
        reuse: None,
        loops: Vec::new(),
        catches: Vec::new(),
        incoming: HashMap::new(),
        aborted: false,
        asserts: 0,
        plain_exit: None,
    };

    lower.allocate_slots();

    // Captures first: the closure lends them for the duration of the call, so
    // they are stored without a `dup` and released by the closure's own drop
    // glue rather than here.
    let closure = function.get_nth_param(0).expect("a lifted lambda takes its closure");
    let held: Vec<Type> = site.captures.iter().map(|(_, ty)| ty.clone()).collect();
    let (at, _) = lower.be.capture_layout(&held);
    for (index, (local, ty)) in site.captures.iter().enumerate() {
        let Some(slot) = lower.slots.get(local).copied() else { continue };
        let value = lower.load_field(closure.into_pointer_value(), at[index], ty);
        lower.be.builder.build_store(slot, value).expect("storing a capture");
    }

    // The lambda's own parameters are owned by it, exactly as a function's are.
    // They sit in a scope of their own so that every path out — falling off the
    // end, or an early `return` — releases them.
    let mut owned = Vec::new();
    for (index, pat) in params.iter().enumerate() {
        let Pat::Bind(local) = body.pat(*pat).clone() else { continue };
        let Some(slot) = lower.slots.get(&local).copied() else { continue };
        let Some(value) = function.get_nth_param(index as u32 + 1) else { continue };
        lower.be.builder.build_store(slot, value).expect("storing a lambda parameter");
        // **Owning, not being a pointer.** A parameter held inline is not
        // counted itself and still holds what its fields hold, so a lambda
        // handed one and never released it leaked what it was given -- once a
        // call, which a `fold` over a map turns into once an entry.
        if owns_a_reference(types.local(local), &unboxed) {
            owned.push(Cleanup::Local(local));
        }
    }

    // Then whatever the closure is *handed* rather than captured: a capability
    // that did not exist where the lambda was written, supplied by whoever
    // calls it. `docs/design/capability-passing.md`.
    //
    // Most have no binding: the source required them without naming them,
    // which is what a call inside the lambda does, so they go straight into
    // `incoming` where `evidence_from_row` looks. Owned like every other
    // argument, and released here because there is no local to hang a
    // reference-counting plan on.
    //
    // **The ones the source did name get a slot as well**, exactly as a named
    // function's do, so `nursery.adopt(f)` inside a lambda reads its binding
    // like any other. Those are *not* held as temporaries: the local owns the
    // reference and the plan already covers it, and releasing both is a double
    // free. Same reasoning as `take_evidence`.
    let named: Vec<String> = evidence.iter().map(|(label, _)| label.clone()).collect();
    let handed = crate::backend::evidence_of(&site.requires_signature());
    let base = params.len() + 1;
    for (offset, (label, ty)) in handed.into_iter().enumerate() {
        let Some(value) = function.get_nth_param((base + offset) as u32) else { continue };
        if !named.contains(&label) && owns_a_reference(&ty, &unboxed) {
            owned.push(Cleanup::Temp(value, ty));
        }
        lower.incoming.insert(label, value);
    }

    // Matched by label rather than by position, because the row's order is the
    // contract and a body that named only some of them would otherwise bind
    // the wrong ones.
    //
    // Released as a *local* rather than as a temporary, because that is what
    // it now is: the slot holds the reference and every path out of the
    // closure goes through this scope. Storing it and releasing nothing leaked
    // three objects per call, which a growing `khora_live_count` found — the
    // named-function form beside it stayed flat.
    for (label, pat) in &evidence {
        let Pat::Bind(local) = body.pat(*pat).clone() else { continue };
        let Some(slot) = lower.slots.get(&local).copied() else { continue };
        let Some(value) = lower.incoming.get(label).copied() else { continue };
        lower.be.builder.build_store(slot, value).expect("storing a named capability");
        // **Owning, not being a pointer.** A parameter held inline is not
        // counted itself and still holds what its fields hold, so a lambda
        // handed one and never released it leaked what it was given -- once a
        // call, which a `fold` over a map turns into once an entry.
        if owns_a_reference(types.local(local), &unboxed) {
            owned.push(Cleanup::Local(local));
        }
    }
    lower.scopes.push(owned);
    // As in `emit_function`: a body that is not a block has no scope of its
    // own to poll inside, so the poll goes here, where an unwind from it
    // releases the parameters just pushed.
    if lower.entry_poll && !matches!(body.expr(root), Expr::Block { .. }) {
        lower.entry_poll = false;
        lower.check_cancellation_at_entry();
    }

    let value = lower.expr(root);
    if value.is_some() {
        lower.leave_scope();
    }
    lower.finish(value);
}

/// One scope's worth of pending releases.
///
/// A scope is left on more than one path — normally, by `return`, by `break` —
/// and the releases have to happen on all of them, so they are held here rather
/// than emitted at the point the scope is created.
#[derive(Clone)]
enum Cleanup<'ctx> {
    /// A local whose slot owns a reference.
    Local(LocalId),
    /// An owned temporary: a `match` scrutinee held while the guards run, a
    /// closure callee or `with_data` subject, or an operand evaluated and
    /// waiting for the operands after it (`Lower::operands`).
    Temp(BasicValueEnum<'ctx>, Type),
    /// The captures of a closure built in this frame rather than on the heap
    /// (`ClosureHome::Frame`). Its count never reaches zero, so nothing else
    /// would release what it holds; this runs the closure drop glue on it
    /// directly, on every way out of the call it was built for.
    Captures(PointerValue<'ctx>),
    /// The box an inline error of this type crossed in, released with what
    /// it holds. A `catch` reads a named arm's error where it stands rather
    /// than taking it out, so that a case no named arm takes reaches the
    /// catch-all still in its box; this is the release once an arm has run.
    Spilled(PointerValue<'ctx>, Type),
    /// A failure a `catch` arm reads in place, released by the id it arrived
    /// under once the arm has run. For a program that attaches context,
    /// where it may have arrived in its `Raised` box
    /// ([`runtime::NOTED_WHICH`]): the arm reads the error inside, and this
    /// lets go of the box, the error and the note together.
    Failure(IntValue<'ctx>, IntValue<'ctx>),
    /// `std::core::acquire`'s hold on the `Scope` handler's entry poll,
    /// given back with `khora_acquire_end`.
    ///
    /// **A cleanup rather than a call before the return, so it runs on every
    /// way out.** Ended only on the normal return, a handler unwound by a
    /// stop that never asked `khora_canceled` (a `Fiber::wait` that gave up,
    /// a `!` whose fast path ran before the cancel landed) left the hold
    /// standing, and the next unrelated function's entry poll was let past a
    /// pending cancel.
    AcquireHold,
}

/// Where [`Lower::make_closure`] puts a closure object.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClosureHome {
    /// `khora_alloc`, counted and freed like any other object. Anything that
    /// can outlive the expression that built it has to live here.
    Heap,
    /// An entry-block slot of the function being lowered, for a closure
    /// nothing can reach once one call returns: the body of `with_data`
    /// written in place. What it saves is one allocation and one free per
    /// call. What it costs is that frame's size, one slot per such call site,
    /// held for the whole of the function.
    Frame,
}

/// The value a set of arms is dispatching on, and who releases it.
///
/// A `match` releases it at the head of each arm, so that the count can reach
/// zero before the arm's own constructor — `docs/design/reuse.md` §2. A `catch`
/// does not: it has no static type for the error and releases by the runtime
/// tag once the arms are done, in `lower_catch`.
#[derive(Clone)]
struct Scrutinee<'ctx> {
    value: BasicValueEnum<'ctx>,
    ty: Type,
    released_by_arms: bool,
    /// Where a value no arm takes goes: a `catch`'s catch-all, for an error
    /// whose named arms take only some of its cases. `None` is the trap,
    /// for arms the checker made exhaustive.
    unmatched: Option<BasicBlock<'ctx>>,
}

/// A closure call that has happened, before anything is decided about its tag.
///
/// The scope holding the closure's reference is still open — the caller closes
/// it — because what happens next differs: propagating an error leaves through
/// a branch that must see the scope, and capturing one does not.
struct Invoked<'ctx> {
    raw: Option<BasicValueEnum<'ctx>>,
    fallible: bool,
}

/// What a `Type::Fn` says about how to call it.
///
/// The same four facts a `Signature` gives a direct call, which is the point:
/// a value's calling convention follows its type the way a named function's
/// follows its signature, so neither has a shape the other cannot express.
struct FnShape {
    params: Vec<Type>,
    ret: Type,
    requires: Type,
    raises: Type,
}

impl FnShape {
    fn of(ty: &Type) -> Option<FnShape> {
        match ty {
            Type::Fn { params, ret, requires, raises } => Some(FnShape {
                params: params.clone(),
                ret: (**ret).clone(),
                requires: (**requires).clone(),
                raises: (**raises).clone(),
            }),
            _ => None,
        }
    }
}

/// The labeled entries of a row, or none for anything that is not one.
fn row_fields(ty: &Type) -> Vec<(String, Type)> {
    match ty {
        Type::Row { fields, .. } => fields.clone(),
        _ => Vec::new(),
    }
}

/// Whether a row asks for nothing at all.
fn row_is_empty(ty: &Type) -> bool {
    match ty {
        Type::Row { fields, tail } => fields.is_empty() && tail.is_none(),
        _ => true,
    }
}

/// A `catch` whose operand is being lowered.
///
/// While one of these is on the stack, an error leaving a `!` inside the
/// operand goes to `handler` instead of out of the function. The two phis
/// collect it, one incoming edge per `!` — the operand may contain several,
/// and they are all the same branch as far as the arms are concerned.
struct CatchFrame<'ctx> {
    handler: BasicBlock<'ctx>,
    which: inkwell::values::PhiValue<'ctx>,
    word: inkwell::values::PhiValue<'ctx>,
    /// Scopes above this index were opened inside the operand, so they are
    /// released on the way to the handler. Scopes below it belong to the
    /// enclosing function, which the error is no longer leaving.
    scope_depth: usize,
}

/// A loop that `break` and `continue` can target.
struct LoopFrame<'ctx> {
    continue_to: BasicBlock<'ctx>,
    break_to: BasicBlock<'ctx>,
    /// Scopes above this index belong to the loop and are left by a `break`.
    scope_depth: usize,
    /// Whether anything actually branches to `break_to`, which decides whether
    /// the block after the loop is reachable at all.
    breaks: usize,
    /// Where a `break` with a value puts it, and where the block after the
    /// loop reads it from.
    ///
    /// `None` for a `while`, which has no value, and for a `loop` whose type
    /// is `()` — which is every loop nobody breaks out of with something.
    result: Option<PointerValue<'ctx>>,
}

struct Lower<'a, 'ctx> {
    be: &'a mut Backend<'ctx>,
    body: &'a Body,
    plan: &'a RcPlan,
    types: &'a BodyTypes,
    mono: &'a khora_types::mono::Instances,
    function: FunctionValue<'ctx>,
    /// The symbol being emitted. A lambda site is keyed by this plus the
    /// expression, because one lambda in a generic body becomes a different
    /// closure in every specialization.
    owner: String,
    ret: Type,
    /// Whether *this* function returns a tagged pair.
    ///
    /// Not `can_raise(signature_of(owner))`: a lifted lambda's `owner` is the
    /// function it was written inside, whose `raises` row is not the lambda's.
    /// A closure type carries no row, so a lifted lambda cannot raise at all
    /// — and reading the enclosing signature made it emit its enclosing
    /// function's calling convention over its own.
    raises: bool,
    /// Whether this function returns `{ which, answer }` although it cannot
    /// raise, so that a cancellation has a way out of it.
    /// [`crate::backend::can_stop`] decides for a named function; a lifted
    /// lambda is always tagged, because it is called through a pointer by
    /// callers that cannot know which lambda they hold.
    tagged: bool,
    /// Set until the entry poll of a function in a call cycle is emitted, at
    /// the head of its outermost block, where the parameters it owns are
    /// already in a scope that the unwind releases.
    entry_poll: bool,
    /// How many `assert`s have been lowered in this body so far.
    ///
    /// Written order, which is the order a reader counts them in. Nothing
    /// about the emitted code preserves that, so it is counted here.
    asserts: u32,
    slots: HashMap<LocalId, PointerValue<'ctx>>,
    scopes: Vec<Vec<Cleanup<'ctx>>>,
    /// A cell a `match` arm was handed back, and the constructor it is for.
    ///
    /// Set at the head of an arm that reaches a constructor unconditionally,
    /// spent by that exact expression, and empty everywhere else. There is
    /// never more than one outstanding: an arm nested inside another arm's
    /// constructor arguments would be a second, and `reuse_site` declines to
    /// promise one while a promise is already open.
    reuse: Option<(Vec<ExprId>, PointerValue<'ctx>)>,
    loops: Vec<LoopFrame<'ctx>>,
    catches: Vec<CatchFrame<'ctx>>,
    /// The evidence this function was handed, by label.
    ///
    /// Needed because a `with 'r` clause names nothing: the body has no
    /// binding for `ledger`, cannot mention it, and only has to forward it.
    /// Which labels `'r` turned out to be is a fact about the *specialization*,
    /// so it is read from the instantiated signature rather than from the
    /// source, and it is what makes a row-polymorphic function able to pass
    /// its caller's capabilities to a function value it was given.
    incoming: HashMap<String, BasicValueEnum<'ctx>>,
    /// Set once something could not be lowered. Everything after is skipped:
    /// the module is discarded anyway, and continuing would build IR against
    /// values that were never produced.
    aborted: bool,
    /// The one block a tagged infallible function returns through, with a
    /// phi for the tag and one for the answer. Made on the first return.
    ///
    /// **What this prevents: a tag test left on the hot path of every caller
    /// that inlines a leaf that can trap.** Returning the `{ tag, answer }`
    /// pair from each exit leaves LLVM to merge the returns into a phi *of
    /// pairs*, and the caller's tag test reads a field of that phi. A phi
    /// with two users (the tag and the answer) is one InstCombine will not
    /// fold through, so the constant 0 the hot path returns never reaches
    /// the branch, and `xor; test; jne` stays in the loop. Phis of the two
    /// halves, and one pair built after them, fold to a phi of constants that
    /// jump threading removes. Costs nothing: it is the block LLVM would
    /// have made, built before rather than after.
    plain_exit: Option<PlainExit<'ctx>>,
}

/// See [`Lower::plain_exit`].
#[derive(Clone, Copy)]
struct PlainExit<'ctx> {
    block: inkwell::basic_block::BasicBlock<'ctx>,
    which: inkwell::values::PhiValue<'ctx>,
    answer: inkwell::values::PhiValue<'ctx>,
}

// One module per lowering responsibility. This was 5,872 lines in one file and
// one `impl Lower` of 5,500, whose own section banners had grown to the point
// where "Calls" covered three thousand lines of string, array, effect and
// closure work. Roadmap 9.6.2.
//
// Rust lets an inherent impl be split across modules of one crate, so each file
// below opens `impl<'ctx> Lower<'_, 'ctx>` again and adds its own methods. The
// struct and everything shared stay here, where a child module can see them.
mod array;
mod calls;
mod closure;
mod control;
mod effects;
mod expr;
mod failure;
mod num;
mod objects;
mod operators;
mod pattern;
mod rc;
mod text;

impl<'ctx> Lower<'_, 'ctx> {
    /// Gives every local a stack slot, zeroed.
    ///
    /// All of them in the entry block, including the ones a `match` arm binds
    /// deep inside a loop: an `alloca` reached repeatedly grows the stack every
    /// time, so an allocation inside a loop body is a leak with a different
    /// name. Zeroing matters for the boxed ones — a null slot is what makes a
    /// `drop` on a path that never reached the binding a no-op instead of a
    /// wild free.
    fn allocate_slots(&mut self) {
        let locals: Vec<(LocalId, String)> =
            self.body.locals().map(|(id, l)| (id, l.name.clone())).collect();

        for (id, name) in locals {
            let ty = self.types.local(id).clone();
            let Some(llvm_ty) = self.be.llvm_type(&ty) else {
                let range = self.body.local(id).range;
                // **An unknown type and an unsupported one are different
                // problems**, and saying the second when it is the first sends
                // the reader to the backend's capabilities instead of to their
                // own missing annotation. It happened twice while writing
                // `std/db.kh`: a `transaction` whose body only ever returned
                // `Err` left its success type undetermined, and the message
                // talked about what phase 2 can represent — which was not the
                // matter at all. `vision.md` non-negotiable 4.
                let message = if matches!(ty, Type::Unknown | Type::Var(_)) {
                    format!(
                        "the type of `{name}` is not determined — nothing in this function \
                         says what it is. An annotation on the binding, or on the call that \
                         produces it, is what settles it; a generic whose result is never used \
                         is the usual reason"
                    )
                } else {
                    format!(
                        "`{name}` has type `{ty}`, which the backend cannot represent yet; \
                         phase 2 handles `Int`, `Bool`, `String`, `()` and ADTs"
                    )
                };
                self.fail(message, range);
                continue;
            };
            let slot = self.be.builder.build_alloca(llvm_ty, &name).expect("a local slot");
            let zero = self.be.zero_value(&ty);
            self.be.builder.build_store(slot, zero).expect("zeroing a local slot");
            // Named for the debugger while the slot and its type are both in
            // hand. `dbg.declare` rather than `dbg.value` because an `alloca`
            // has one address for the whole frame — see `crate::debug`.
            if self.be.debug.is_some() {
                let range = self.body.local(id).range;
                let block = self.be.builder.get_insert_block().expect("a block");
                let ctx = self.be.ctx;
                if let Some(debug) = self.be.debug.as_mut() {
                    debug.declare_local(&name, slot, &ty, range, ctx, block);
                }
            }
            self.slots.insert(id, slot);
        }
    }

    /// Records the evidence parameters this specialization receives.
    ///
    /// Capabilities follow the written parameters, in label order, which is
    /// the order `function_type` declared them in. Which labels those are
    /// comes from the *instantiated* signature: a body written `with 'r` has
    /// no labels of its own, and its caller's are only known once `'r` is.
    fn take_evidence(&mut self, signature: &khora_types::Signature) {
        let base = self.body.params.len();
        let named: Vec<String> =
            self.body.evidence.iter().map(|(label, _)| label.clone()).collect();

        // Evidence is passed owned, so this frame has to release it. The ones
        // the source named are locals, and the reference-counting plan already
        // covers them; the ones a `with 'r` clause brought have no binding to
        // hang a plan on, so they are held here as temporaries of the
        // outermost scope and released on every path out.
        let mut owned = Vec::new();
        for (offset, (label, ty)) in evidence_of(signature).into_iter().enumerate() {
            let Some(value) = self.function.get_nth_param((base + offset) as u32) else {
                continue;
            };
            if !named.contains(&label) && self.be.owns_a_reference(&ty) {
                owned.push(Cleanup::Temp(value, ty));
            }
            self.incoming.insert(label, value);
        }
        self.scopes.push(owned);
    }

    /// Moves the incoming arguments into their slots.
    ///
    /// Parameters are owned by the callee, so nothing is `dup`ed here; the
    /// matching `drop` is in the plan's releases for the outermost block.
    fn bind_parameters(&mut self) {
        for (index, pat) in self.body.params.clone().into_iter().enumerate() {
            let Pat::Bind(local) = self.body.pat(pat).clone() else { continue };
            let Some(slot) = self.slots.get(&local).copied() else { continue };
            let Some(value) = self.function.get_nth_param(index as u32) else { continue };
            self.be.builder.build_store(slot, value).expect("storing a parameter");
        }

        // A capability the source *named* also gets a slot, so `ledger.balance`
        // reads it like any other binding. Matched by label rather than by
        // position: the signature's order is the contract, and a body that
        // named only some of them would otherwise bind the wrong ones.
        for (label, pat) in self.body.evidence.clone() {
            let Pat::Bind(local) = self.body.pat(pat).clone() else { continue };
            let Some(slot) = self.slots.get(&local).copied() else { continue };
            let Some(value) = self.incoming.get(&label).copied() else { continue };
            self.be.builder.build_store(slot, value).expect("storing a capability");
        }
    }

    /// The checked type of the expression the body ends with.
    ///
    /// `Unknown` when there is no root, which keeps the caller's fallback the
    /// one that reports rather than this one silently swallowing it.
    fn tail_type(&self) -> Type {
        match self.body.root {
            Some(root) => self.types.of(root).clone(),
            None => Type::Unknown,
        }
    }

    /// Emits the function's `ret`, and repairs the IR if lowering gave up.
    fn finish(&mut self, value: Flow<'ctx>) {
        // **A body whose value is not of the type it promises is refused in the
        // tagged and `raises` arms, as in the plain one**, instead of being
        // packed into the answer. A body that lowered to the unit placeholder
        // where a pointer was due gave the caller a null closure, and its first
        // call crashed. `Unit` and `Never` have nothing to produce, so for them
        // a zero is the answer and not a stand-in.
        if (self.raises || self.tagged)
            && !self.aborted
            && !matches!(self.ret, Type::Unit | Type::Never)
            && !matches!(self.tail_type(), Type::Never)
        {
            let expected = if self.raises {
                self.be.llvm_type(&self.ret)
            } else {
                self.plain_pair_type().get_field_type_at_index(1)
            };
            let wrong = match value {
                Some(value) => expected != Some(value.get_type()),
                None => self.here().get_terminator().is_none(),
            };
            if wrong {
                self.refuse_a_body_with_no_value();
                self.seal_if_aborted();
                return;
            }
        }
        // A fallible function always returns the tagged pair, so falling off
        // the end of the body is the *ok* case rather than a bare return.
        if self.raises {
            if let Some(value) = value {
                self.return_ok(value);
            } else if self.here().get_terminator().is_none() {
                let zero = self.be.ctx.i64_type().const_zero();
                self.return_ok(zero.into());
            }
            return;
        }
        if self.tagged {
            // The ordinary way out of a tagged function is its answer with a
            // zero tag. A body that ended by leaving already returned.
            if let Some(value) = value {
                self.return_plain_ok(value);
            } else if self.here().get_terminator().is_none() && !self.aborted {
                let zero = self.be.ctx.i64_type().const_zero();
                self.return_plain_ok(zero.into());
            }
            self.seal_if_aborted();
            return;
        }
        if let Some(value) = value {
            let expected = self.function.get_type().get_return_type();
            match (&self.ret, expected) {
                (Type::Unit, _) => {
                    self.be.builder.build_return(None).expect("returning unit");
                }
                (_, Some(expected)) if expected == value.get_type() => {
                    self.be.builder.build_return(Some(&value)).expect("returning a value");
                }
                // **A body that always diverges has nothing to return.** A
                // function whose tail is a call marked `noreturn` -- `todo()`,
                // or anything else ending in `Never` -- produces a value of no
                // useful type, and returning it is what LLVM has `unreachable`
                // for. Without this the only way to write an always-failing
                // helper was to give it a branch that returns, which is a
                // branch that cannot be taken.
                _ if matches!(self.tail_type(), Type::Never) => {
                    self.be.builder.build_unreachable().expect("a body that cannot return");
                }
                _ => self.refuse_a_body_with_no_value(),
            }
        }

        // A function whose lowering aborted can be left with blocks that were
        // created but never terminated. The module is about to be discarded,
        // but it still passes through inkwell, so leave it structurally sound.
        self.seal_if_aborted();
    }

    /// Reachable when a body's type is `Unknown`, or when its tail lowered to
    /// no value. The checker accepts `Unknown` anywhere, so it cannot have
    /// caught either.
    fn refuse_a_body_with_no_value(&mut self) {
        let ret = self.ret.clone();
        let range = self.body.root.map(|r| self.body.range(r)).unwrap_or_default();
        self.fail(
            format!(
                "this body does not produce the `{ret}` its signature promises in a \
                 form the backend can return; annotate it or restructure the \
                 expression it ends with"
            ),
            range,
        );
    }

    fn seal_if_aborted(&mut self) {
        if self.aborted {
            for block in self.function.get_basic_blocks() {
                if block.get_terminator().is_none() {
                    self.be.builder.position_at_end(block);
                    self.be.builder.build_unreachable().expect("sealing a block");
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Small helpers
    // -----------------------------------------------------------------------

    fn fail(&mut self, message: impl Into<String>, range: TextRange) -> Flow<'ctx> {
        self.be.error(message, range);
        self.aborted = true;
        None
    }

    fn block(&mut self, name: &str) -> BasicBlock<'ctx> {
        self.be.ctx.append_basic_block(self.function, name)
    }

    fn here(&self) -> BasicBlock<'ctx> {
        self.be.builder.get_insert_block().expect("the builder is always positioned")
    }

    fn at(&self, block: BasicBlock<'ctx>) {
        self.be.builder.position_at_end(block);
    }

    fn br(&self, target: BasicBlock<'ctx>) {
        self.be.builder.build_unconditional_branch(target).expect("an unconditional branch");
    }

    /// What a loop back-edge does: offer the worker back, then look for a
    /// cancellation.
    ///
    /// **A loop back-edge is a cancellation point**, in a function that can
    /// raise. It was only a safepoint, and the difference hung a nursery.
    ///
    /// ```text
    /// fn ticker() with { clock: Clock } raises Stop {
    ///   loop { clock.sleep(200); }
    /// }
    /// ```
    ///
    /// is how every periodic job in every language is written, and that fiber
    /// could not be stopped: the runtime woke it out of the sleep, correctly,
    /// and it went round again without ever asking why it had woken. A nursery
    /// that had to unwind past one waited for ever, and a service whose
    /// listener failed to bind printed statistics until somebody killed it.
    ///
    /// The check goes *after* the safepoint, so a cancellation that arrives
    /// while the worker is away is seen on the way back rather than a whole
    /// iteration later.
    ///
    /// Every function with a loop has a way out for the cancellation: a loop is
    /// a reason [`crate::backend::can_stop`] tags a function, so an infallible
    /// one returns a cancellation tag and a fallible one its row.
    fn back_edge(&mut self) {
        let asks_safepoint = !self.be.single_threaded;
        let asks_cancel = self.can_leave_on_a_cancel();
        if !asks_safepoint && !asks_cancel {
            return;
        }
        // One load, one branch, for both questions. `khora_rt::poll`.
        let (slow, carry_on) = self.poll(None);
        self.at(slow);
        if asks_safepoint && asks_cancel {
            // Both questions in one call: two calls behind the branch cost
            // more than the two unconditional calls this replaced, on the
            // scheduler backend, where the branch is always taken.
            let both = self.be.rt.back_edge;
            self.ask_about_cancellation_with(both);
        } else if asks_cancel {
            self.ask_about_cancellation();
        } else {
            self.safepoint();
        }
        self.br(carry_on);
        self.at(carry_on);
    }

    /// Loads the poll word, and branches to a new slow block when it is
    /// non-zero -- masked by `mask` first, when given -- and to a new
    /// fast block otherwise. Returns both, positioned nowhere.
    ///
    /// **What this prevents: a loop paying for a call per trip to be told
    /// nothing has happened.** Both questions a back-edge asks were calls,
    /// and on a short loop the calls were most of the loop. The runtime keeps
    /// the word zero whenever both answers are certainly "no".
    ///
    /// A relaxed load, not a plain one: a plain load of a global the loop
    /// never writes is one LLVM may hoist out of the loop, and then the loop
    /// never sees a cancellation at all. Relaxed is what stops the hoist, and
    /// on x86-64 and AArch64 it is the same instruction as a plain load.
    ///
    /// The slow branch is weighted as never taken, so the fast path is the
    /// fall-through and the slow block is laid out away from the loop body.
    pub(super) fn poll(&mut self, mask: Option<u64>) -> (BasicBlock<'ctx>, BasicBlock<'ctx>) {
        let i64t = self.be.ctx.i64_type();
        let word = match self.be.module.get_global(runtime::POLL_WORD) {
            Some(global) => global,
            None => {
                let global = self.be.module.add_global(i64t, None, runtime::POLL_WORD);
                global.set_linkage(inkwell::module::Linkage::External);
                global
            }
        };
        let loaded = self
            .be
            .builder
            .build_load(i64t, word.as_pointer_value(), "poll")
            .expect("reading the poll word")
            .into_int_value();
        let instruction = loaded.as_instruction().expect("a load is an instruction");
        instruction
            .set_atomic_ordering(AtomicOrdering::Monotonic)
            .expect("a relaxed load");
        instruction.set_alignment(8).expect("a word-aligned load");
        let looked = match mask {
            Some(mask) => self
                .be
                .builder
                .build_and(loaded, i64t.const_int(mask, false), "poll.masked")
                .expect("masking the poll word"),
            None => loaded,
        };
        let asks = self
            .be
            .builder
            .build_int_compare(IntPredicate::NE, looked, i64t.const_zero(), "poll.asks")
            .expect("testing the poll word");
        let slow = self.block("poll.slow");
        let carry_on = self.block("poll.no");
        let branch = self
            .be
            .builder
            .build_conditional_branch(asks, slow, carry_on)
            .expect("branching on the poll word");
        self.weigh_as_never_taken(branch);
        (slow, carry_on)
    }

    /// Weights a two-way branch so its first successor is never taken: the
    /// other is the fall-through, and the first is laid out away from it.
    ///
    /// For every branch whose taken side is an exit -- a poll's slow path, a
    /// trap -- so a hot loop's straight line is the path that does not leave.
    pub(super) fn weigh_as_never_taken(&mut self, branch: inkwell::values::InstructionValue<'ctx>) {
        let weights = self.be.ctx.metadata_node(&[
            self.be.ctx.metadata_string("branch_weights").into(),
            self.be.ctx.i32_type().const_int(1, false).into(),
            self.be.ctx.i32_type().const_int(1 << 20, false).into(),
        ]);
        let kind = self.be.ctx.get_kind_id("prof");
        branch.set_metadata(weights, kind).expect("weighting a branch");
    }

    /// Gives the scheduler a chance to take the worker back.
    ///
    /// Emitted at loop back-edges, which is the only place a Khora program can
    /// run forever without doing anything the runtime already sees.
    ///
    /// **Nothing is emitted for a program that cannot spawn.** The compiler
    /// already proves that to decide whether reference counting is atomic, and
    /// the same proof says there is nobody to be fair to. So the usual program
    /// pays exactly nothing for this.
    ///
    /// In a program that can, it is emitted on [`Self::poll`]'s slow path, and
    /// reached only while a scheduler pool exists or a fiber is canceled. The
    /// thread backend has no pool and so no budget to spend.
    fn safepoint(&mut self) {
        if self.be.single_threaded {
            return;
        }
        self.be
            .builder
            .build_call(self.be.rt.safepoint, &[], "")
            .expect("a safepoint");
    }

    /// An `alloca` in the entry block, whatever block we are currently in.
    ///
    /// **Not a tidiness rule.** An `alloca` is reclaimed when the function
    /// returns and at no other point, so one emitted where the code happens to
    /// be -- inside a loop body -- takes another slot every iteration and gives
    /// none back. `Channel::poll` needed eight bytes for the word the runtime
    /// writes, took them in the loop, and a hundred thousand turns of an
    /// ordinary drain ran a one-megabyte stack out:
    ///
    /// ```text
    /// khora: the stack ran out
    /// note: a function that recurses as deep as its input will do this
    /// ```
    ///
    /// -- with no recursion anywhere in the program, and a note sending the
    /// reader to look for some. Thirty thousand was fine, which is what a
    /// budget divided by eight looks like from the outside.
    ///
    /// Anything that needs somewhere for a runtime call to write comes here.
    fn entry_slot(&self, ty: BasicTypeEnum<'ctx>, name: &str) -> PointerValue<'ctx> {
        let current = self.be.builder.get_insert_block();
        // **Put back afterwards, and that is not housekeeping.** Pointing the
        // builder *before an instruction* makes it adopt that instruction's
        // debug location, and an entry-block `alloca` has none -- so coming
        // here to make a slot cleared the location for everything emitted
        // after it, and LLVM's verifier refuses a call with no `!dbg` in a
        // function that has debug info. It fails the build rather than
        // producing a wrong line, which is the good version of this mistake.
        let location = self.be.builder.get_current_debug_location();
        let entry = self.function.get_first_basic_block().expect("an entry block");
        match entry.get_first_instruction() {
            Some(first) => self.be.builder.position_before(&first),
            None => self.be.builder.position_at_end(entry),
        }
        let slot = self.be.builder.build_alloca(ty, name).expect("a temporary slot");
        if let Some(block) = current {
            self.be.builder.position_at_end(block);
        }
        match location {
            Some(location) => self.be.builder.set_current_debug_location(location),
            None => self.be.builder.unset_current_debug_location(),
        }
        slot
    }

    /// A slot for the value of a branching expression, or `None` when there is
    /// no value worth keeping.
    ///
    /// **A closure is a value worth keeping.** `Type::Fn` sat in the `None`
    /// arm, so an `if`, `match`, `loop` or `catch` choosing between closures
    /// moved the chosen one out of its variable, stored it nowhere, and
    /// handed on `unit_value()` as the closure: calling it jumped through a
    /// null pointer, returning it was refused as a body with no value, and
    /// leaving it uncalled leaked it. A closure is a pointer like any boxed
    /// value, so it takes the same slot.
    fn result_slot(&self, ty: &Type) -> Option<PointerValue<'ctx>> {
        match ty {
            Type::Unit | Type::Never | Type::Unknown => None,
            other => self.be.llvm_type(other).map(|t| self.entry_slot(t, "result")),
        }
    }

    fn store_result(&self, slot: Option<PointerValue<'ctx>>, value: BasicValueEnum<'ctx>) {
        if let Some(slot) = slot {
            self.be.builder.build_store(slot, value).expect("storing a branch result");
        }
    }

    fn load_result(&self, slot: Option<PointerValue<'ctx>>, ty: &Type) -> BasicValueEnum<'ctx> {
        match (slot, self.be.llvm_type(ty)) {
            (Some(slot), Some(llvm_ty)) => self
                .be
                .builder
                .build_load(llvm_ty, slot, "joined")
                .expect("loading a branch result"),
            _ => self.be.unit_value(),
        }
    }
}


/// The bits of an integer literal, at 64 bits.
///
/// Read through `khora_syntax::number`, as the checker reads it, so a `0xFF`
/// cannot be one number there and another here. The answer is the bit
/// pattern, not a signed value: `U64`'s top half (`0xFFFF_FFFF_FFFF_FFFF`)
/// is a literal the checker accepts for a `U64`, and an `i64` cannot hold it;
/// the `-1` a negative `Decimal` literal's high half desugars to is all ones.
/// The caller truncates to the literal's own width. `None` is outside 64
/// bits either way, which the checker has already refused against the
/// literal's type.
fn parse_int(text: &str) -> Option<u64> {
    let value = khora_syntax::number::int_literal_signed(text).ok()?;
    if value < 0 {
        i64::try_from(value).ok().map(|v| v as u64)
    } else {
        u64::try_from(value).ok()
    }
}

/// The width and signedness of an integer type named as a path owner.
///
/// `Int` and `I64` are the same 64-bit signed integer, so `I64::to_u8` has to
/// resolve exactly as `Int::to_u8` does — see `IntKind`.
fn int_owner(owner: &str) -> Option<(u32, bool)> {
    match owner {
        "Int" | "I64" => Some((64, true)),
        other => khora_types::IntKind::parse(other).map(|k| (k.bits.into(), k.signed)),
    }
}
