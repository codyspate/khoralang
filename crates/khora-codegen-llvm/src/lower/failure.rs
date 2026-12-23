//! Failure, cancellation, and the tagged return that carries both.
//!
//! A fallible function returns `{ which, payload }`. Zero is a value, and the
//! two reserved values are an error and a cancellation — which travels the same
//! channel deliberately, so that a `catch` that names error constructors cannot
//! swallow one. `docs/design/effect-runtime.md` §6.

use super::*;

impl<'ctx> Lower<'_, 'ctx> {
    /// Boxes a failure's `which` and `word` as a `Raised` with no note. The
    /// word is moved in: whoever held it no longer does.
    pub(super) fn make_raised(&mut self, which: IntValue<'ctx>, word: IntValue<'ctx>) -> PointerValue<'ctx> {
        use crate::backend::raised::{RAISED_NOTE, RAISED_WHICH, RAISED_WORD, RAISED_WORDS};
        let object = self.allocate(RAISED_WORDS, 0, "raised");
        let which64 = self
            .be
            .builder
            .build_int_z_extend(which, self.be.ctx.i64_type(), "which.64")
            .expect("widening the id");
        let slot = runtime::field_pointer(self.be.ctx, &self.be.builder, object, RAISED_WHICH);
        self.be.builder.build_store(slot, which64).expect("storing the id");
        let slot = runtime::field_pointer(self.be.ctx, &self.be.builder, object, RAISED_WORD);
        self.be.builder.build_store(slot, word).expect("storing the word");
        let slot = runtime::field_pointer(self.be.ctx, &self.be.builder, object, RAISED_NOTE);
        let none = self.be.null_pointer();
        self.be.builder.build_store(slot, none).expect("no note yet");
        object
    }

    /// The note a `Raised` holds, borrowed: a `String`, or null.
    fn raised_note(&mut self, object: PointerValue<'ctx>) -> PointerValue<'ctx> {
        let ptr = self.be.ctx.ptr_type(AddressSpace::default());
        let slot = runtime::field_pointer(self.be.ctx, &self.be.builder, object, crate::backend::raised::RAISED_NOTE);
        self.be.builder.build_load(ptr, slot, "raised.note").expect("reading the note").into_pointer_value()
    }

    /// A reference of this frame's own to the error a borrowed `word`
    /// carries. `types` are the row's, given ids now so that the copier is
    /// emitted knowing them.
    fn copy_error_word(&mut self, which: IntValue<'ctx>, word: IntValue<'ctx>, types: &[Type]) -> IntValue<'ctx> {
        for ty in types {
            if matches!(ty, Type::Adt { .. }) && !khora_types::is_std_opaque(ty) {
                let _ = self.be.error_id(ty);
            }
        }
        let copier = self.be.copy_error();
        self.be
            .builder
            .build_call(copier, &[which.into(), word.into()], "error.copy")
            .expect("copying an error")
            .try_as_basic_value()
            .basic()
            .expect("a word")
            .into_int_value()
    }

    /// Takes the error out of a `Raised` this frame holds a reference to,
    /// and lets go of that reference: an owned word, and no box any more.
    ///
    /// **Moved when the box is unique, copied when it is not.** Whether it
    /// is unique is read *before* anything is let go of. A box nobody else
    /// holds cannot gain a holder while this frame has it, so the answer
    /// stands: its shell is freed with only the note released, and the word
    /// is this frame's. A box somebody else holds -- a failure two fibers
    /// joined -- is copied from while this frame's reference still keeps it
    /// alive, and only then let go of. Decrementing first, as the prototype
    /// did, let the other holder free the box between the decrement and the
    /// copy.
    fn take_raised(
        &mut self,
        object: PointerValue<'ctx>,
        which: IntValue<'ctx>,
        word: IntValue<'ctx>,
        types: &[Type],
    ) -> IntValue<'ctx> {
        let i64_type = self.be.ctx.i64_type();
        let header = self
            .be
            .builder
            .build_load(i64_type, object, "raised.rc")
            .expect("reading a refcount")
            .into_int_value();
        let load = header.as_instruction().expect("a load is an instruction");
        load.set_alignment(8).expect("a count word is 8-aligned");
        load.set_atomic_ordering(AtomicOrdering::Monotonic).expect("a relaxed load");
        let count = self
            .be
            .builder
            .build_and(header, i64_type.const_int(khora_rt::KHORA_COUNT_MASK, false), "raised.count")
            .expect("isolating a refcount");
        let unique = self
            .be
            .builder
            .build_int_compare(IntPredicate::EQ, count, i64_type.const_int(1, false), "raised.unique")
            .expect("comparing a refcount");
        let moved = self.block("raised.moved");
        let shared = self.block("raised.shared");
        let join = self.block("raised.taken");
        self.be.builder.build_conditional_branch(unique, moved, shared).expect("on the count");

        self.at(moved);
        let note_glue = self.be.raised_note_glue();
        let previous = self.adjust_count(object, -1);
        self.be
            .builder
            .build_call(self.be.rt.drop_last, &[object.into(), note_glue.into(), previous.into()], "")
            .expect("freeing the box");
        let from_moved = self.here();
        self.br(join);

        self.at(shared);
        let copied = self.copy_error_word(which, word, types);
        let raised_ty = khora_types::raised_of(Type::empty_row());
        self.drop(object.into(), &raised_ty);
        let from_shared = self.here();
        self.br(join);

        self.at(join);
        let phi = self.be.builder.build_phi(i64_type, "raised.word.owned").expect("a phi");
        phi.add_incoming(&[(&word, from_moved), (&copied, from_shared)]);
        phi.as_basic_value().into_int_value()
    }

    /// The failure that arrived at a handler, with the error inside a
    /// `Raised` box when it came in one: its id, its word (both borrowed
    /// from the box), and whether it did.
    ///
    /// Only asked in a program that attaches context ([`Backend::noted`]);
    /// elsewhere no failure arrives in a box, and the pair is used as it is.
    pub(super) fn open_failure(
        &mut self,
        which: IntValue<'ctx>,
        word: IntValue<'ctx>,
    ) -> (IntValue<'ctx>, IntValue<'ctx>, IntValue<'ctx>) {
        let noted = self.be.ctx.i32_type().const_int(runtime::NOTED_WHICH, false);
        let is_noted = self
            .be
            .builder
            .build_int_compare(IntPredicate::EQ, which, noted, "failure.noted")
            .expect("testing for context");
        let open = self.block("failure.open");
        let plain = self.block("failure.plain");
        let join = self.block("failure.opened");
        self.be.builder.build_conditional_branch(is_noted, open, plain).expect("on the tag");
        self.at(open);
        let ptr = self.be.ctx.ptr_type(AddressSpace::default());
        let object = self.be.builder.build_int_to_ptr(word, ptr, "failure.box").expect("the box");
        let (inner_which, inner_word) = self.be.raised_pair(object);
        let from_open = self.here();
        self.br(join);
        self.at(plain);
        let from_plain = self.here();
        self.br(join);
        self.at(join);
        let w = self.be.builder.build_phi(self.be.ctx.i32_type(), "failure.which").expect("a phi");
        w.add_incoming(&[(&inner_which, from_open), (&which, from_plain)]);
        let p = self.be.builder.build_phi(self.be.ctx.i64_type(), "failure.word").expect("a phi");
        p.add_incoming(&[(&inner_word, from_open), (&word, from_plain)]);
        (w.as_basic_value().into_int_value(), p.as_basic_value().into_int_value(), is_noted)
    }

    /// The failure that arrived, owned as a `Raised`: the box it traveled
    /// in, note and all, or a new box the error is moved into.
    ///
    /// Takes over the arrived failure; nothing may read `arrived_word` after.
    pub(super) fn raised_value(
        &mut self,
        arrived: (IntValue<'ctx>, IntValue<'ctx>),
        opened: (IntValue<'ctx>, IntValue<'ctx>, Option<IntValue<'ctx>>),
    ) -> PointerValue<'ctx> {
        let (which, word, is_noted) = opened;
        let Some(is_noted) = is_noted else { return self.make_raised(which, word) };
        let kept = self.block("raised.kept");
        let boxed = self.block("raised.boxed");
        let join = self.block("raised.value");
        self.be.builder.build_conditional_branch(is_noted, kept, boxed).expect("on the tag");
        self.at(kept);
        let ptr = self.be.ctx.ptr_type(AddressSpace::default());
        let held = self.be.builder.build_int_to_ptr(arrived.1, ptr, "raised.kept.box").expect("the box");
        let from_kept = self.here();
        self.br(join);
        self.at(boxed);
        let made = self.make_raised(which, word);
        let from_boxed = self.here();
        self.br(join);
        self.at(join);
        let phi = self.be.builder.build_phi(ptr, "raised.box").expect("a phi");
        phi.add_incoming(&[(&held, from_kept), (&made, from_boxed)]);
        phi.as_basic_value().into_pointer_value()
    }

    /// The failure that arrived, as a `Raised` of this frame's own, leaving
    /// the arrived failure where it is: for a guarded binding, whose guard
    /// may hand the failure on untouched.
    pub(super) fn raised_copy(
        &mut self,
        arrived: (IntValue<'ctx>, IntValue<'ctx>),
        opened: (IntValue<'ctx>, IntValue<'ctx>, Option<IntValue<'ctx>>),
        types: &[Type],
    ) -> PointerValue<'ctx> {
        let (which, word, is_noted) = opened;
        let Some(is_noted) = is_noted else {
            let copy = self.copy_error_word(which, word, types);
            return self.make_raised(which, copy);
        };
        let kept = self.block("raised.shared.kept");
        let boxed = self.block("raised.shared.boxed");
        let join = self.block("raised.shared.value");
        self.be.builder.build_conditional_branch(is_noted, kept, boxed).expect("on the tag");
        self.at(kept);
        let ptr = self.be.ctx.ptr_type(AddressSpace::default());
        let held = self.be.builder.build_int_to_ptr(arrived.1, ptr, "raised.kept.box").expect("the box");
        self.dup(held.into());
        let from_kept = self.here();
        self.br(join);
        self.at(boxed);
        let copy = self.copy_error_word(which, word, types);
        let made = self.make_raised(which, copy);
        let from_boxed = self.here();
        self.br(join);
        self.at(join);
        let phi = self.be.builder.build_phi(ptr, "raised.box").expect("a phi");
        phi.add_incoming(&[(&held, from_kept), (&made, from_boxed)]);
        phi.as_basic_value().into_pointer_value()
    }

    /// `Raised::type_name`, `describe`, `note`, `with_note`, `forget` and
    /// `only`: the operations the backend implements on a failure value.
    pub(super) fn raised_intrinsic(&mut self, name: &str, args: &[ExprId], site: ExprId, range: TextRange) -> Flow<'ctx> {
        let failure = match (name, args) {
            ("with_note", [failure, _]) | (_, [failure]) => *failure,
            _ => return self.fail(format!("`Raised::{name}` takes the failure"), range),
        };
        let ty = self.types.of(failure).clone();
        let Some(row) = khora_types::raised_row(&ty).cloned() else {
            return self.fail(
                format!("`Raised::{name}` was given a `{ty}`, which is not a `Raised`; this is a compiler bug"),
                range,
            );
        };
        let row_types: Vec<Type> = match &row {
            Type::Row { fields, .. } => fields.iter().map(|(_, t)| t.clone()).collect(),
            _ => Vec::new(),
        };
        // **The failure and the note are operands, held like any others**:
        // a note that raises, is canceled or diverges leaves with the failure
        // released by the unwind, rather than leaking it, or releasing it
        // after the block's terminator (which failed LLVM verification).
        let values = self.operands(args)?;
        let object = values[0].into_pointer_value();
        let (which, word) = self.be.raised_pair(object);
        let answer: BasicValueEnum<'ctx> = match name {
            "type_name" => {
                let namer = self.be.error_type_name();
                self.be
                    .builder
                    .build_call(namer, &[which.into()], "type.name")
                    .expect("naming the type")
                    .try_as_basic_value()
                    .basic()
                    .expect("a string")
            }
            "describe" => {
                let describer = self.be.describe_error();
                let pair = self
                    .be
                    .builder
                    .build_call(describer, &[which.into(), word.into()], "described")
                    .expect("describing the error")
                    .try_as_basic_value()
                    .basic()
                    .expect("a pair")
                    .into_struct_value();
                let tag = self
                    .be
                    .builder
                    .build_extract_value(pair, 0, "described.which")
                    .expect("the tag")
                    .into_int_value();
                let text = self.be.builder.build_extract_value(pair, 1, "described.text").expect("the text");
                // **A cancellation inside the error's `Show` leaves here**,
                // with the failure released, before the text -- null on that
                // path -- is read by anyone (exit 139 otherwise).
                let stop = self.block("describe.stopped");
                let go_on = self.block("describe.ok");
                let stopped = self.raised(tag);
                self.be.builder.build_conditional_branch(stopped, stop, go_on).expect("on the tag");
                self.at(stop);
                self.release_unless_lent(failure, object.into(), &ty);
                if self.can_leave_on_a_cancel() || !self.catches.is_empty() {
                    let none = self.be.ctx.i64_type().const_zero();
                    self.leave_with(tag, none);
                } else {
                    self.trap_fatal("a cancellation reached a frame that cannot be canceled; this is a compiler bug");
                }
                self.at(go_on);
                text
            }
            "note" => {
                // `""` for none: a static, so it needs no count.
                let note = self.raised_note(object);
                let empty = self.be.static_string("");
                let is_none = self.be.builder.build_is_null(note, "no.note").expect("testing the note");
                let with = self.block("note.some");
                let without = self.block("note.none");
                let join = self.block("note.end");
                self.be.builder.build_conditional_branch(is_none, without, with).expect("on the note");
                self.at(with);
                self.dup(note.into());
                let from_with = self.here();
                self.br(join);
                self.at(without);
                let from_without = self.here();
                self.br(join);
                self.at(join);
                let ptr = self.be.ctx.ptr_type(AddressSpace::default());
                let phi = self.be.builder.build_phi(ptr, "note").expect("a phi");
                phi.add_incoming(&[(&note, from_with), (&empty, from_without)]);
                phi.as_basic_value()
            }
            "only" => {
                // The checker made the row one closed type, so the word is
                // that type's: no switch on the id. A lent `Raised` is not
                // this frame's to empty, and is copied from.
                let result_ty = self.types.of(site).clone();
                let owned = if self.plan.borrowed.contains(&failure) {
                    self.copy_error_word(which, word, &row_types)
                } else {
                    self.take_raised(object, which, word, &row_types)
                };
                return Some(self.be.word_to_value(owned, &result_ty));
            }
            "with_note" | "forget" => {
                // A new box over a copy of the error: the old one may be
                // held elsewhere, so its word cannot be moved out of it.
                let copy = self.copy_error_word(which, word, &row_types);
                let fresh = self.make_raised(which, copy);
                let note: PointerValue<'ctx> = match values.get(1) {
                    Some(given) => given.into_pointer_value(),
                    None => {
                        let held = self.raised_note(object);
                        // `retain` takes a null, which the guard in `dup`
                        // passes over.
                        self.dup(held.into());
                        held
                    }
                };
                let slot = runtime::field_pointer(
                    self.be.ctx,
                    &self.be.builder,
                    fresh,
                    crate::backend::raised::RAISED_NOTE,
                );
                self.be.builder.build_store(slot, note).expect("storing the note");
                fresh.into()
            }
            _ => return self.fail(format!("`Raised::{name}` is not an operation the backend knows"), range),
        };
        self.release_unless_lent(failure, object.into(), &ty);
        Some(answer)
    }

    /// `raise f` of a failure value: send the error on as the type it is.
    ///
    /// **With a note, the box itself travels**, under
    /// [`runtime::NOTED_WHICH`], so the context reaches whatever handles the
    /// failure next; this frame's reference goes with it. Without one, the
    /// error leaves as itself, taken out of the box.
    fn raise_raised(&mut self, error: ExprId, row: &Type) -> Flow<'ctx> {
        let object = self.expr(error)?.into_pointer_value();
        let (which, word) = self.be.raised_pair(object);
        let types: Vec<Type> = match row {
            Type::Row { fields, .. } => fields.iter().map(|(_, t)| t.clone()).collect(),
            _ => Vec::new(),
        };
        if self.be.noted() {
            let note = self.raised_note(object);
            let has_note = self.be.builder.build_is_not_null(note, "raise.noted").expect("testing the note");
            let boxed = self.block("raise.boxed");
            let bare = self.block("raise.bare");
            self.be.builder.build_conditional_branch(has_note, boxed, bare).expect("on the note");
            self.at(boxed);
            let noted = self.be.ctx.i32_type().const_int(runtime::NOTED_WHICH, false);
            let as_word = self.be.to_word(object.into());
            self.leave_with(noted, as_word);
            self.at(bare);
        }
        let owned = self.take_raised(object, which, word, &types);
        self.leave_with(which, owned);
        None
    }

    /// Whether a failure can arrive in its `Raised` box here, as the third
    /// element `open_failure` answers: `None` in a program that attaches no
    /// context, where none can.
    pub(super) fn maybe_open(
        &mut self,
        which: IntValue<'ctx>,
        word: IntValue<'ctx>,
    ) -> (IntValue<'ctx>, IntValue<'ctx>, Option<IntValue<'ctx>>) {
        if !self.be.noted() {
            return (which, word, None);
        }
        let (w, p, n) = self.open_failure(which, word);
        (w, p, Some(n))
    }
}

impl<'ctx> Lower<'_, 'ctx> {
    /// The `within_deadline` intrinsic behind `std::core::timeout`: run a
    /// computation on this fiber with a deadline armed, and make the deadline
    /// cutting it short a `None`.
    ///
    /// **On the calling fiber**, so the body keeps the caller's regions and
    /// capabilities and its answer needs no `Share`. The runtime cancels this
    /// fiber at the deadline (`khora_rt`'s `timeout` module), the body unwinds
    /// the way any cancellation unwinds it, and the end of the scope says
    /// whether that cancellation was the deadline's own. Only then is it a
    /// `None`; any other way the body came back is handed on as itself.
    ///
    /// **The scope is closed before anything leaves.** The call's tag is
    /// taken whole, `khora_timeout_end` runs, and only then is the tag read.
    /// A cancellation unwinding past an armed deadline would leave a scope
    /// open on the fiber, which fires on whatever the caller did next.
    pub(super) fn within_deadline(
        &mut self,
        site: ExprId,
        millis: ExprId,
        body: ExprId,
        range: TextRange,
    ) -> Flow<'ctx> {
        let Some(shape) = FnShape::of(self.types.of(body)) else {
            return self.fail("`timeout` takes a function to run", range);
        };
        let option_ty = self.types.of(site).clone();
        let held = shape.ret.clone();
        let both = self.operands(&[millis, body])?;
        let (millis, closure) = (both[0], both[1].into_pointer_value());

        let begin = self.be.rt.timeout_begin;
        let scope = self
            .be
            .builder
            .build_call(begin, &[millis.into()], "deadline")
            .expect("arming a deadline")
            .try_as_basic_value()
            .basic()
            .expect("a deadline's id")
            .into_int_value();
        let (raw, fallible) =
            self.invoke_closure_unsplit(site, body, closure, &shape, Vec::new(), range)?;
        let end = self.be.rt.timeout_end;
        let cut = self
            .be
            .builder
            .build_call(end, &[scope.into()], "deadline.cut")
            .expect("closing a deadline")
            .try_as_basic_value()
            .basic()
            .expect("whether the deadline cut the body")
            .into_int_value();

        let pair = raw
            .expect("a tagged closure returns a pair")
            .into_struct_value();
        let which = self
            .be
            .builder
            .build_extract_value(pair, 0, "deadline.which")
            .expect("reading the tag")
            .into_int_value();
        let half = self
            .be
            .builder
            .build_extract_value(pair, 1, "deadline.half")
            .expect("reading the answer");

        let answered = self.block("deadline.answered");
        let not = self.block("deadline.not");
        let none = self.block("deadline.none");
        let onward = self.block("deadline.onward");
        let merge = self.block("deadline.end");
        let ok = self
            .be
            .builder
            .build_int_compare(
                IntPredicate::EQ,
                which,
                self.be.ctx.i32_type().const_zero(),
                "deadline.ok",
            )
            .expect("testing the tag");
        self.be
            .builder
            .build_conditional_branch(ok, answered, not)
            .expect("branching on the tag");

        // An answer, whatever the deadline did: one that came due after the
        // body's last cancellation point cut nothing.
        self.at(answered);
        let word = if fallible {
            half.into_int_value()
        } else {
            match &held {
                Type::Unit | Type::Never => self.be.ctx.i64_type().const_zero(),
                _ => self.be.to_word(half),
            }
        };
        let answered_end = self.here();
        self.br(merge);

        // A cancellation, and this scope's deadline the only one behind it.
        self.at(not);
        let canceled = self
            .be
            .builder
            .build_int_compare(
                IntPredicate::EQ,
                which,
                self.be
                    .ctx
                    .i32_type()
                    .const_int(runtime::CANCELED_WHICH, false),
                "deadline.canceled",
            )
            .expect("testing for a cancellation");
        let mine = self
            .be
            .builder
            .build_int_compare(
                IntPredicate::NE,
                cut,
                self.be.ctx.i8_type().const_zero(),
                "deadline.mine",
            )
            .expect("testing whose cancellation");
        let timed_out = self
            .be
            .builder
            .build_and(canceled, mine, "deadline.timed.out")
            .expect("both");
        self.be
            .builder
            .build_conditional_branch(timed_out, none, onward)
            .expect("branching on whose");

        self.at(none);
        self.br(merge);

        // An error, or somebody else's cancellation: handed on as itself.
        self.at(onward);
        let payload = if fallible {
            half.into_int_value()
        } else {
            self.be.ctx.i64_type().const_zero()
        };
        self.leave_with(which, payload);

        self.at(merge);
        let present = self
            .be
            .builder
            .build_phi(self.be.ctx.bool_type(), "deadline.present")
            .expect("a phi");
        let yes = self.be.ctx.bool_type().const_int(1, false);
        let no = self.be.ctx.bool_type().const_zero();
        present.add_incoming(&[(&yes, answered_end), (&no, none)]);
        let words = self
            .be
            .builder
            .build_phi(self.be.ctx.i64_type(), "deadline.word")
            .expect("a phi");
        let zero = self.be.ctx.i64_type().const_zero();
        words.add_incoming(&[(&word, answered_end), (&zero, none)]);
        // The scope `invoke_closure_unsplit` opened for the closure.
        self.leave_scope();
        self.option_of_word(
            present.as_basic_value().into_int_value(),
            words.as_basic_value().into_int_value(),
            &held,
            &option_ty,
        )
    }

    /// The `contain_run` intrinsic behind `std::core::contain`: run a
    /// computation on this fiber with a `contain` frame open, and make a trap
    /// in it a `None`.
    ///
    /// **The frame is the runtime's count, and it is closed before anything
    /// is read.** `khora_contain_enter` raises this fiber's depth, so a trap
    /// site under the body returns from the runtime and leaves its frame under
    /// [`runtime::TRAPPED_WHICH`] (`khora_rt::fibertrap`). The body's frames
    /// each release what they own on the way, as a cancellation's do. The
    /// call's tag is taken whole, `khora_contain_exit` runs on every way out
    /// of the call -- there is no branch between the two -- and only then is
    /// the tag read: an answer is `Some`, the trap tag is `None`, and anything
    /// else (an error, a cancellation, a failed assertion) leaves as itself.
    ///
    /// What it costs, past the call: two runtime calls for the frame and the
    /// `Option`, which is an allocation where the answer is not held inline.
    pub(super) fn contain_run(&mut self, site: ExprId, body: ExprId, range: TextRange) -> Flow<'ctx> {
        let Some(shape) = FnShape::of(self.types.of(body)) else {
            return self.fail("`contain` takes a function to run", range);
        };
        let option_ty = self.types.of(site).clone();
        let held = shape.ret.clone();
        let given = self.operands(&[body])?;
        let closure = given[0].into_pointer_value();

        let enter = self.be.rt.contain_enter;
        self.be.builder.build_call(enter, &[], "").expect("opening a contain frame");
        let (raw, fallible) =
            self.invoke_closure_unsplit(site, body, closure, &shape, Vec::new(), range)?;
        let exit = self.be.rt.contain_exit;
        self.be.builder.build_call(exit, &[], "").expect("closing a contain frame");

        let pair = raw.expect("a tagged closure returns a pair").into_struct_value();
        let which = self
            .be
            .builder
            .build_extract_value(pair, 0, "contain.which")
            .expect("reading the tag")
            .into_int_value();
        let half = self
            .be
            .builder
            .build_extract_value(pair, 1, "contain.half")
            .expect("reading the answer");

        let answered = self.block("contain.answered");
        let not = self.block("contain.not");
        let trapped = self.block("contain.trapped");
        let onward = self.block("contain.onward");
        let merge = self.block("contain.end");
        let zero = self.be.ctx.i32_type().const_zero();
        let ok = self
            .be
            .builder
            .build_int_compare(IntPredicate::EQ, which, zero, "contain.ok")
            .expect("testing the tag");
        self.be.builder.build_conditional_branch(ok, answered, not).expect("branching on the tag");

        self.at(answered);
        let word = if fallible {
            half.into_int_value()
        } else {
            match &held {
                Type::Unit | Type::Never => self.be.ctx.i64_type().const_zero(),
                _ => self.be.to_word(half),
            }
        };
        let answered_end = self.here();
        self.br(merge);

        self.at(not);
        let trap_tag = self.be.ctx.i32_type().const_int(runtime::TRAPPED_WHICH, false);
        let is_trap = self
            .be
            .builder
            .build_int_compare(IntPredicate::EQ, which, trap_tag, "contain.is.trap")
            .expect("testing for a contained trap");
        self.be
            .builder
            .build_conditional_branch(is_trap, trapped, onward)
            .expect("branching on a trap");

        self.at(trapped);
        self.br(merge);

        // An error, a cancellation or a failed assertion: handed on as itself.
        self.at(onward);
        let payload =
            if fallible { half.into_int_value() } else { self.be.ctx.i64_type().const_zero() };
        self.leave_with(which, payload);

        self.at(merge);
        let present = self
            .be
            .builder
            .build_phi(self.be.ctx.bool_type(), "contain.present")
            .expect("a phi");
        let yes = self.be.ctx.bool_type().const_int(1, false);
        let no = self.be.ctx.bool_type().const_zero();
        present.add_incoming(&[(&yes, answered_end), (&no, trapped)]);
        let words = self.be.builder.build_phi(self.be.ctx.i64_type(), "contain.word").expect("a phi");
        let none = self.be.ctx.i64_type().const_zero();
        words.add_incoming(&[(&word, answered_end), (&none, trapped)]);
        // The scope `invoke_closure_unsplit` opened for the closure.
        self.leave_scope();
        self.option_of_word(
            present.as_basic_value().into_int_value(),
            words.as_basic_value().into_int_value(),
            &held,
            &option_ty,
        )
    }

    /// The `attempt` intrinsic: run a computation and make its failure a value.
    ///
    /// The tagged return is already "an error or a value"; this is the same
    /// thing with a name the type system can see. An intrinsic rather than a
    /// library function because catching *whatever* a body raises is not
    /// something `catch` can express — `catch` names constructors, and this
    /// names none.
    ///
    /// It is what makes retrying possible at all: a policy that runs a
    /// computation again cannot know what the computation failed with.
    pub(super) fn attempt(&mut self, site: ExprId, body: ExprId, range: TextRange) -> Flow<'ctx> {
        let Some(shape) = FnShape::of(self.types.of(body)) else {
            return self.fail("`attempt` takes a function to run", range);
        };
        let result_ty = self.types.of(site).clone();
        let Type::Adt { name: result_name, .. } = result_ty.clone() else {
            return self.fail("`attempt` produces a `Result`", range);
        };
        let (Some((ok_tag, ok_info)), Some((err_tag, err_info))) = (
            self.be.variant_of(&result_name, "Ok").map(|(t, i)| (t, i.clone())),
            self.be.variant_of(&result_name, "Err").map(|(t, i)| (t, i.clone())),
        ) else {
            return self.fail("`attempt` produces a `Result`, which has `Ok` and `Err`", range);
        };

        let Invoked { raw, fallible } = self.invoke_closure(site, body, &shape, &[], range)?;
        let slot = self.result_slot(&result_ty);

        if !fallible {
            // Nothing to catch. Still a `Result`, because the *type* says so:
            // a caller reading one should not have to know whether the body it
            // passed happened to be infallible.
            let value = raw.unwrap_or_else(|| self.be.unit_value());
            let held = self.field_types(&result_ty, "Ok").unwrap_or_else(|| ok_info.fields.clone());
            let (_, words) = self.be.field_layout(&held);
            let object = self.allocate(words, ok_tag, &result_name);
            let field = held.first().cloned().unwrap_or(Type::Unit);
            self.store_field(object, 0, value, &field);
            self.leave_scope();
            return Some(object.into());
        }

        let tagged = raw.expect("a fallible closure returns a tagged value");
        let (which, word) = self.read_tagged(tagged);
        let raised = self.raised(which);
        let failed = self.block("attempt.err");
        let succeeded = self.block("attempt.ok");
        let merge = self.block("attempt.end");
        self.be
            .builder
            .build_conditional_branch(raised, failed, succeeded)
            .expect("branching on the tag");

        self.at(succeeded);
        let ok_held = self.field_types(&result_ty, "Ok").unwrap_or_else(|| ok_info.fields.clone());
        let ok_field = ok_held.first().cloned().unwrap_or(Type::Unit);
        let value = self.be.word_to_value(word, &ok_field);
        let (_, ok_words) = self.be.field_layout(&ok_held);
        let object = self.allocate(ok_words, ok_tag, &result_name);
        self.store_field(object, 0, value, &ok_field);
        self.store_result(slot, object.into());
        self.br(merge);

        // Three things travel this channel without being errors, and `catch`
        // routes each of them back to propagating -- see `lower_catch`, where
        // a `_` arm sends `CANCELED_WHICH`, `FAILED_WHICH` and
        // `TRAPPED_WHICH` to `onward` by name. `attempt` is the *other* total
        // handler, and one that missed a tag would be a hole in the same rule:
        // `effect-runtime.md` §6 says a cancellation cannot be swallowed
        // because nothing a program writes names it, and `attempt` names
        // nothing at all.
        //
        // It was worse than a swallow. A cancellation carries no payload, so
        // the word is zero, and the `Err` built from it held a null typed as
        // the body's error — `Result::Err(problem)` whose `problem.show()`
        // reads through it. Found by 13.3, whose rolled-back transaction ran
        // fallible work in a finalizer and got back `Err` from a body that had
        // been canceled rather than having failed.
        self.at(failed);
        let escape = self.block("attempt.onward");
        let erred = self.block("attempt.raised");
        let canceled = self.be.ctx.i32_type().const_int(runtime::CANCELED_WHICH, false);
        let aborted = self.be.ctx.i32_type().const_int(runtime::FAILED_WHICH, false);
        let is_cancel = self
            .be
            .builder
            .build_int_compare(IntPredicate::EQ, which, canceled, "attempt.canceled")
            .expect("testing for a cancellation");
        let is_abort = self
            .be
            .builder
            .build_int_compare(IntPredicate::EQ, which, aborted, "attempt.aborted")
            .expect("testing for a failed assertion");
        let not_an_error = self
            .be
            .builder
            .build_or(is_cancel, is_abort, "attempt.escapes")
            .expect("either of the two");
        // A contained trap is a bug on its way to its `contain`, not a
        // failure of the body's: an `Err` built from it would hold a null
        // typed as the body's error, which is the swallow described above.
        let trapped = self.be.ctx.i32_type().const_int(runtime::TRAPPED_WHICH, false);
        let is_trap = self
            .be
            .builder
            .build_int_compare(IntPredicate::EQ, which, trapped, "attempt.trapped")
            .expect("testing for a contained trap");
        let not_an_error = self
            .be
            .builder
            .build_or(not_an_error, is_trap, "attempt.escapes.trap")
            .expect("any of the three");
        self.be
            .builder
            .build_conditional_branch(not_an_error, escape, erred)
            .expect("branching on the tag");

        self.at(escape);
        self.leave_with(which, word);

        self.at(erred);
        let err_held =
            self.field_types(&result_ty, "Err").unwrap_or_else(|| err_info.fields.clone());
        let err_field = err_held.first().cloned().unwrap_or(Type::Unit);
        // **`attempt` hands back a `Raised`**: whatever the body raised, in
        // a box that remembers which type it is. A failure that arrived in
        // its box already, with a note, is handed back as that box.
        let opened = self.maybe_open(which, word);
        let error: BasicValueEnum<'ctx> = if khora_types::raised_row(&err_field).is_some() {
            self.raised_value((which, word), opened).into()
        } else {
            self.be.word_to_value(word, &err_field)
        };
        let (_, err_words) = self.be.field_layout(&err_held);
        let object = self.allocate(err_words, err_tag, &result_name);
        self.store_field(object, 0, error, &err_field);
        self.store_result(slot, object.into());
        self.br(merge);

        self.at(merge);
        self.leave_scope();
        Some(self.load_result(slot, &result_ty))
    }

    /// The `assert` intrinsic.
    ///
    /// A false assertion leaves the test the way a raise leaves a function:
    /// release what this frame owns, and return with a tag. The tag is
    /// reserved, so no `catch` can name a failed assertion and only the runner
    /// reads it.
    ///
    /// Only inside a test, and inside one it needs no `!`. That is the one
    /// place the mark rule bends, and it is bounded here rather than in the
    /// checker so that the bend is impossible to reach from ordinary code.
    pub(super) fn assert(&mut self, condition: ExprId, range: TextRange) -> Flow<'ctx> {
        if !khora_hir::is_test(&self.owner) {
            return self.fail(
                "`assert` is only allowed inside a `test` block; elsewhere, `raise` says the \
                 same thing and says where it goes"
                    .to_string(),
                range,
            );
        }

        // Counted before the condition is lowered, so a nested `assert` in a
        // closure cannot renumber the one it is inside.
        self.asserts += 1;
        let ordinal = self.asserts;

        let held = self.expr(condition)?.into_int_value();
        let failed = self.block("assert.failed");
        let held_ok = self.block("assert.ok");
        self.be
            .builder
            .build_conditional_branch(held, held_ok, failed)
            .expect("branching on an assertion");

        self.at(failed);
        // **Which one.** A failing test used to say only that it had failed,
        // so finding out which of six assertions it was meant deleting them
        // one at a time.
        let say = self.be.rt.assert_failed;
        let ordinal = self.be.ctx.i32_type().const_int(u64::from(ordinal), false);
        // **The line, as an immediate.** It is known here and costs a constant
        // in the call, so it works in a release build exactly as it does in a
        // debug one — which was the objection to reporting one at all, on the
        // belief that a line has to come from debug information. It does not.
        let line = self.be.ctx.i32_type().const_int(u64::from(line_of(&self.be.source, range)), false);
        let (file, file_len) = self.file_named();
        self.be
            .builder
            .build_call(say, &[ordinal.into(), line.into(), file.into(), file_len.into()], "")
            .expect("reporting which assertion failed");
        let which = self.be.ctx.i32_type().const_int(runtime::FAILED_WHICH, false);
        let none = self.be.ctx.i64_type().const_zero();
        self.leave_with(which, none);

        self.at(held_ok);
        Some(self.be.unit_value())
    }

    /// The path of the file being emitted, as a pointer and a length for the
    /// runtime to print.
    fn file_named(&mut self) -> (PointerValue<'ctx>, inkwell::values::IntValue<'ctx>) {
        let path = self.be.source_path.clone();
        let text = self
            .be
            .builder
            .build_global_string_ptr(&path, "assert.file")
            .expect("naming a test's file")
            .as_pointer_value();
        (text, self.be.ctx.i64_type().const_int(path.len() as u64, false))
    }

    /// `assert_that(condition, message)` — an assertion that says what it saw.
    ///
    /// **The same branch, plus a sentence.** `assert` reports an ordinal and a
    /// line, which says *which* assertion failed and not *why*; recovering the
    /// value meant adding a `print` and building again, and on a program that
    /// links `std` that is the better part of a minute for a fact the test
    /// already had in its hand.
    ///
    /// The message is only evaluated on the failing path. It is built by string
    /// interpolation at the call site -- `assert_that(ok, "port ${l.port}")` --
    /// so it costs nothing at all in a passing test, which is every test almost
    /// every time.
    ///
    /// **A message rather than `assert_eq`'s two rendered values.** An
    /// `assert_eq<A: Show>` was the other candidate and is the worse trade: the
    /// `Show` bound excludes types a test may legitimately compare, and
    /// "left/right" is the wrong sentence whenever the useful thing to say is
    /// neither operand -- which key was missing, which input produced this.
    /// Interpolation already exists, already composes, and needs no bound.
    pub(super) fn assert_that(
        &mut self,
        condition: ExprId,
        message: ExprId,
        range: TextRange,
    ) -> Flow<'ctx> {
        if !khora_hir::is_test(&self.owner) {
            return self.fail(
                "`assert_that` is only allowed inside a `test` block; elsewhere, `raise` says \
                 the same thing and says where it goes"
                    .to_string(),
                range,
            );
        }

        // Counted with `assert`'s, and before the condition is lowered, so the
        // ordinals a reader sees are the order the assertions are written in
        // whichever form they take.
        self.asserts += 1;
        let ordinal = self.asserts;

        let held = self.expr(condition)?.into_int_value();
        let failed = self.block("assert.failed");
        let held_ok = self.block("assert.ok");
        self.be
            .builder
            .build_conditional_branch(held, held_ok, failed)
            .expect("branching on an assertion");

        self.at(failed);
        // **Built on this side of the branch**, which is the whole reason the
        // message is an expression rather than a string the caller formats
        // first: a passing assertion never allocates it.
        let text = self.expr(message)?.into_pointer_value();
        let length_slot =
            runtime::field_pointer(self.be.ctx, &self.be.builder, text, STRING_LEN_FIELD);
        let length = self
            .be
            .builder
            .build_load(self.be.ctx.i64_type(), length_slot, "assert.len")
            .expect("reading the message length");
        let bytes = runtime::byte_offset(
            self.be.ctx,
            &self.be.builder,
            text,
            STRING_BYTES_OFFSET,
            "assert.bytes",
        );

        let say = self.be.rt.assert_that_failed;
        let ordinal = self.be.ctx.i32_type().const_int(u64::from(ordinal), false);
        let line = self
            .be
            .ctx
            .i32_type()
            .const_int(u64::from(line_of(&self.be.source, range)), false);
        let (file, file_len) = self.file_named();
        self.be
            .builder
            .build_call(
                say,
                &[
                    ordinal.into(),
                    line.into(),
                    bytes.into(),
                    length.into(),
                    file.into(),
                    file_len.into(),
                ],
                "",
            )
            .expect("reporting which assertion failed");
        // The message is this frame's to release, and the frame is leaving.
        self.drop(text.into(), &Type::Str);
        let which = self.be.ctx.i32_type().const_int(runtime::FAILED_WHICH, false);
        let none = self.be.ctx.i64_type().const_zero();
        self.leave_with(which, none);

        self.at(held_ok);
        Some(self.be.unit_value())
    }

    /// `raise e` — leave the function carrying the error.
    ///
    /// Everything the frame owns is released first, exactly as an early
    /// `return` releases it. A raise *is* a return, with a tag.
    pub(super) fn lower_raise(&mut self, error: ExprId, range: TextRange) -> Flow<'ctx> {
        // An enclosing `catch` is the other place an error can go, so a
        // function with no `raises` clause may still contain a `raise` — as
        // long as something between here and the signature handles it. The
        // checker has already decided that; this only has to agree.
        if !self.raises && self.catches.is_empty() {
            return self.fail(
                "this function has no `raises` clause, so it cannot raise: add `raises` \
                 with what this sends -- `raises E`, or `raises 'er` for a failure the caller \
                 chose -- or catch it here",
                range,
            );
        }
        // Which error type this is comes from the checker's record, not from
        // the expression's shape: `raise e` may raise a bound variable whose
        // type only inference knows.
        let which = match self.types.of(error) {
            ty if khora_types::raised_row(ty).is_some() => {
                let row = khora_types::raised_row(ty).cloned().expect("tested");
                return self.raise_raised(error, &row);
            }
            ty @ Type::Adt { .. } => {
                let ty = ty.clone();
                self.be.error_id(&ty)
            }
            other => {
                let other = other.clone();
                return self
                    .fail(format!("`{other}` is not an error type, so it cannot be raised"), range);
            }
        };
        let value = self.expr(error)?;
        let which = self.be.ctx.i32_type().const_int(u64::from(which), false);
        let word = self.be.to_word(value);
        self.leave_with(which, word);
        None
    }

    /// Returns a value from a fallible function without raising.
    pub(super) fn return_ok(&mut self, payload: BasicValueEnum<'ctx>) {
        let none = self.be.ctx.i32_type().const_zero();
        self.return_tagged(none, payload);
    }

    /// Returns `{ which, answer }` from an infallible function that carries a
    /// cancellation tag. `answer` is at the function's own answer type, or an
    /// `i64` zero for `()`.
    ///
    /// Every such return branches to one exit block (see
    /// [`super::Lower::plain_exit`] for the failure that prevents).
    pub(super) fn return_plain_tagged(&mut self, which: IntValue<'ctx>, answer: BasicValueEnum<'ctx>) {
        let exit = match self.plain_exit {
            Some(exit) => exit,
            None => {
                let from = self.here();
                let shape = self.plain_pair_type();
                let answer_type = shape.get_field_type_at_index(1).expect("an answer field");
                let block = self.block("t.return");
                self.at(block);
                let which_phi = self
                    .be
                    .builder
                    .build_phi(self.be.ctx.i32_type(), "t.which.in")
                    .expect("a phi for the tag");
                let answer_phi = self.be.builder.build_phi(answer_type, "t.answer.in").expect("a phi for the answer");
                let value = self
                    .be
                    .builder
                    .build_insert_value(shape.get_undef(), which_phi.as_basic_value(), 0, "t.which")
                    .expect("setting the tag");
                let value = self
                    .be
                    .builder
                    .build_insert_value(value, answer_phi.as_basic_value(), 1, "t.answer")
                    .expect("setting the answer");
                self.be
                    .builder
                    .build_return(Some(&value.into_struct_value()))
                    .expect("returning a tagged answer");
                self.at(from);
                let exit = super::PlainExit { block, which: which_phi, answer: answer_phi };
                self.plain_exit = Some(exit);
                exit
            }
        };
        let from = self.here();
        exit.which.add_incoming(&[(&which, from)]);
        exit.answer.add_incoming(&[(&answer, from)]);
        self.br(exit.block);
    }

    /// The ordinary way out of a tagged infallible function: its answer, with
    /// a zero tag. `()` and `Never` travel as the `i64` zero.
    pub(super) fn return_plain_ok(&mut self, value: BasicValueEnum<'ctx>) {
        let answer = match self.ret {
            Type::Unit | Type::Never => self.be.ctx.i64_type().const_zero().into(),
            _ => value,
        };
        let ok = self.be.ctx.i32_type().const_zero();
        self.return_plain_tagged(ok, answer);
    }

    /// The pair this function returns. Only asked of a tagged function.
    pub(super) fn plain_pair_type(&self) -> inkwell::types::StructType<'ctx> {
        self.function
            .get_type()
            .get_return_type()
            .expect("a tagged function returns a pair")
            .into_struct_type()
    }

    /// A zero of this function's answer type: the answer half of a pair whose
    /// tag says there is no answer. Nobody reads it.
    fn plain_answer_zero(&self) -> BasicValueEnum<'ctx> {
        let field = self.plain_pair_type().get_field_type_at_index(1).expect("an answer field");
        match field {
            BasicTypeEnum::PointerType(p) => p.const_null().into(),
            BasicTypeEnum::IntType(i) => i.const_zero().into(),
            BasicTypeEnum::FloatType(f) => f.const_zero().into(),
            BasicTypeEnum::StructType(s) => s.const_zero().into(),
            BasicTypeEnum::ArrayType(a) => a.const_zero().into(),
            BasicTypeEnum::VectorType(v) => v.const_zero().into(),
            BasicTypeEnum::ScalableVectorType(v) => v.const_zero().into(),
        }
    }

    /// Leaves on `which` if it is not 0, and carries on if it is.
    ///
    /// For a runtime call that hands back a change function's cancellation
    /// tag rather than the pair a Khora callee returns: `Shared::update` and
    /// `modify`. The same branch [`Self::split_canceled`] emits, without an
    /// answer half to take.
    pub(super) fn leave_if_stopped(&mut self, which: IntValue<'ctx>) {
        let stopped = self.raised(which);
        let stop = self.block("t.canceled");
        let carry_on = self.block("t.ok");
        self.be
            .builder
            .build_conditional_branch(stopped, stop, carry_on)
            .expect("branching on the tag");
        self.at(stop);
        let none = self.be.ctx.i64_type().const_zero();
        self.leave_with(which, none);
        self.at(carry_on);
    }

    /// The branch after a call to a tagged infallible Khora function: unwind
    /// if it came back canceled, take the answer if it did not.
    ///
    /// The branch `split_tagged` emits, with the answer at its own type. It
    /// needs no `raises` clause, because every frame that reaches it has a way
    /// out: a fallible one's row, a tagged one's pair, or a `catch`, which
    /// sends the cancellation on rather than handling it.
    pub(super) fn split_canceled(&mut self, result: BasicValueEnum<'ctx>, ret: &Type) -> BasicValueEnum<'ctx> {
        let pair = result.into_struct_value();
        let which = self
            .be
            .builder
            .build_extract_value(pair, 0, "t.which")
            .expect("reading the tag")
            .into_int_value();
        let answer = self
            .be
            .builder
            .build_extract_value(pair, 1, "t.answer")
            .expect("reading the answer");
        self.leave_if_stopped(which);
        match ret {
            Type::Unit | Type::Never => self.be.unit_value(),
            _ => answer,
        }
    }

    /// Returns `{ which, payload }` from a fallible function.
    ///
    /// `which` is 0 to return normally and otherwise the error's type id. It
    /// is a value rather than a constant because propagating an error onward
    /// passes through whatever id arrived, which no frame in the middle knows.
    pub(super) fn return_tagged(&mut self, which: IntValue<'ctx>, payload: BasicValueEnum<'ctx>) {
        let tagged = self.be.tagged_type();
        let word = self.be.to_word(payload);

        let value = self
            .be
            .builder
            .build_insert_value(tagged.get_undef(), which, 0, "tagged.which")
            .expect("setting the tag");
        let value = self
            .be
            .builder
            .build_insert_value(value, word, 1, "tagged")
            .expect("setting the payload");
        self.be
            .builder
            .build_return(Some(&value.into_struct_value()))
            .expect("returning a tagged value");
    }

    /// Takes a tagged return apart into its `which` and its payload word.
    pub(super) fn read_tagged(
        &mut self,
        result: BasicValueEnum<'ctx>,
    ) -> (IntValue<'ctx>, IntValue<'ctx>) {
        let aggregate = result.into_struct_value();
        let which = self
            .be
            .builder
            .build_extract_value(aggregate, 0, "which")
            .expect("reading the tag")
            .into_int_value();
        let word = self
            .be
            .builder
            .build_extract_value(aggregate, 1, "payload")
            .expect("reading the payload")
            .into_int_value();
        (which, word)
    }

    /// Whether a `which` says the call raised — that is, whether it is not 0.
    pub(super) fn raised(&mut self, which: IntValue<'ctx>) -> IntValue<'ctx> {
        let none = self.be.ctx.i32_type().const_zero();
        self.be
            .builder
            .build_int_compare(IntPredicate::NE, which, none, "raised")
            .expect("testing the tag")
    }

    /// Whether this frame has a way out for a cancellation: a `raises` row or
    /// a cancellation tag.
    ///
    /// **False only in a function [`crate::backend::can_stop`] pruned**, and
    /// such a function has no cancellation point to emit, by the definition of
    /// pruned. So a false here that mattered would be a disagreement between
    /// the analysis and the lowering, and the cost of one is a cancellation
    /// observed a frame later rather than a miscompile.
    pub(super) fn can_leave_on_a_cancel(&self) -> bool {
        (self.raises || self.tagged) && !self.aborted
    }

    /// Leaves at a cancellation point if a cancellation is pending.
    ///
    /// Emitted wherever this function can hand a cancellation on, which is
    /// every function that can reach a cancellation point:
    /// [`Self::can_leave_on_a_cancel`].
    ///
    /// **Behind [`Self::poll`], so a `!` in a loop is not a call per trip.**
    /// Only the count of canceled fibers is consulted here, not the pool
    /// half, because a `!` has no safepoint to take.
    pub(super) fn check_cancellation(&mut self, range: TextRange) {
        if !self.can_leave_on_a_cancel() {
            return;
        }
        let _ = range;
        let (slow, carry_on) = self.poll(Some(runtime::POLL_CANCELED));
        self.at(slow);
        self.ask_about_cancellation();
        self.br(carry_on);
        self.at(carry_on);
    }

    /// [`Self::check_cancellation`] for a function's entry poll, which asks
    /// `khora_entry_canceled` instead.
    ///
    /// **An entry poll never stops a finalizer.** It is a point the compiler
    /// adds to a function in a call cycle, or to a lambda lifted from a body
    /// that calls through a function value, and every finalizer under
    /// `Fiber::abort` passes through some: its own, a wrapper's (`acquire`'s
    /// `fn () => release(value)`), its first callee's. Stopping there skipped
    /// the finalizer whole. The runtime answers 0 here while a finalizer is
    /// running and `khora_canceled`'s answer otherwise, so outside cleanup
    /// nothing changes; inside it the first back-edge, `!` or blocking wait
    /// is where a force stops it.
    pub(super) fn check_cancellation_at_entry(&mut self) {
        if !self.can_leave_on_a_cancel() {
            return;
        }
        let (slow, carry_on) = self.poll(Some(runtime::POLL_CANCELED));
        self.at(slow);
        let asker = self.be.rt.entry_canceled;
        self.ask_about_cancellation_with(asker);
        self.br(carry_on);
        self.at(carry_on);
    }

    /// [`Self::check_cancellation`] after a runtime export that gives up on a
    /// cancel, asked only when `result` is the answer a give-up can be.
    /// `super::calls::GaveUp` says which that is. The answer is a machine
    /// word or a raw pointer the runtime owns, so leaving drops nothing.
    pub(super) fn check_cancellation_on(
        &mut self,
        gave_up: super::calls::GaveUp,
        result: Option<BasicValueEnum<'ctx>>,
        range: TextRange,
    ) {
        use super::calls::GaveUp;
        if !self.can_leave_on_a_cancel() {
            return;
        }
        let failed = match (gave_up, result) {
            (GaveUp::Always, _) => None,
            (GaveUp::Negative, Some(BasicValueEnum::IntValue(n))) => Some(
                self.be
                    .builder
                    .build_int_compare(IntPredicate::SLT, n, n.get_type().const_zero(), "gave.up")
                    .expect("testing for a failure"),
            ),
            (GaveUp::Null, Some(BasicValueEnum::PointerValue(p))) => Some(
                self.be.builder.build_is_null(p, "gave.up").expect("testing for a null"),
            ),
            // An export on the list declared with an answer of a different
            // shape: checking every answer would drop a real one, so this
            // asks nothing, and the fiber stops a step later.
            (GaveUp::Negative | GaveUp::Null, _) => return,
        };
        let Some(failed) = failed else {
            self.check_cancellation(range);
            return;
        };
        let ask = self.block("gave.up.ask");
        let carry_on = self.block("gave.up.no");
        self.be
            .builder
            .build_conditional_branch(failed, ask, carry_on)
            .expect("branching on the failure value");
        self.at(ask);
        self.check_cancellation(range);
        self.br(carry_on);
        self.at(carry_on);
    }

    /// Calls `khora_canceled` and leaves if it says so. The slow half of
    /// every cancellation check; the caller has already decided to ask.
    pub(super) fn ask_about_cancellation(&mut self) {
        let asker = self.be.rt.canceled;
        self.ask_about_cancellation_with(asker);
    }

    /// The same, asking `asker`, which answers 1 when this frame should stop.
    /// `khora_back_edge` is the other one: the safepoint and this question in
    /// one call.
    pub(super) fn ask_about_cancellation_with(&mut self, asker: FunctionValue<'ctx>) {
        let asked = self
            .be
            .builder
            .build_call(asker, &[], "canceled")
            .expect("reading the cancellation flag")
            .try_as_basic_value()
            .basic()
            .expect("a flag is a value")
            .into_int_value();
        let zero = self.be.ctx.i8_type().const_zero();
        let pending = self
            .be
            .builder
            .build_int_compare(IntPredicate::NE, asked, zero, "cancel.pending")
            .expect("testing the cancellation flag");

        let stop = self.block("cancel.stop");
        let carry_on = self.block("cancel.no");
        self.be
            .builder
            .build_conditional_branch(pending, stop, carry_on)
            .expect("branching on the cancellation flag");

        // The same way out an error takes: release what this frame owns — the
        // regions among it, so their finalizers run — and hand the tag on.
        self.at(stop);
        let which = self.be.ctx.i32_type().const_int(runtime::CANCELED_WHICH, false);
        let none = self.be.ctx.i64_type().const_zero();
        self.leave_with(which, none);

        self.at(carry_on);
    }

    /// A cancellation point on the path where a blocking channel operation
    /// gave up.
    ///
    /// `Channel::send` and `Channel::receive` are cancellation points, but
    /// only when they come back **empty-handed**: a receive that got a value
    /// hands it over, and the fiber stops at its next cancellation point
    /// instead. Unwinding while holding the value would drop it on the floor
    /// -- a message taken off the channel and seen by nobody.
    ///
    /// The runtime keeps the other half of that bargain: it checks the
    /// cancellation flag only once it has established there is nothing to
    /// take, so a send racing the cancellation still wins.
    pub(super) fn canceled_empty_handed(&mut self, moved: IntValue<'ctx>, range: TextRange) {
        if !self.can_leave_on_a_cancel() {
            return;
        }
        let empty = self.block("moved.not");
        let carry_on = self.block("moved.yes");
        self.be
            .builder
            .build_conditional_branch(moved, carry_on, empty)
            .expect("branching on whether the channel moved");

        self.at(empty);
        self.check_cancellation(range);
        self.br(carry_on);

        self.at(carry_on);
    }

    /// Sends an error on from the block it was found in.
    ///
    /// Out of the function, releasing the whole frame — or, inside a `catch`,
    /// into that `catch`'s handler, releasing only what the operand opened.
    /// The frame stays alive in the second case, which is the entire
    /// difference between handling an error and propagating one.
    pub(super) fn leave_with(&mut self, which: IntValue<'ctx>, word: IntValue<'ctx>) {
        // **A reuse token held here is freed on the way out.** An arm that
        // may build in its matched cell takes the cell at its head and spends
        // it at its constructor; a cancellation point between the two -- the
        // recursive call in `Cons(h, walk(t))` is one -- leaves with the
        // token in hand, and the token is memory no counter and no owner can
        // see. Only a cancellation reaches here holding one: an arm that can
        // leave on an error, a `break` or a `return` is never given a token
        // (`khora_perceus` `may_leave_early`). Emitted on the leaving path
        // only, so the path that reaches the constructor pays nothing.
        if let Some((_, token)) = self.reuse.clone() {
            let free_reuse = self.be.rt.free_reuse;
            self.be
                .builder
                .build_call(free_reuse, &[token.into()], "")
                .expect("freeing a reuse token on the way out");
        }
        match self.catches.last() {
            Some(frame) => {
                let (handler, depth) = (frame.handler, frame.scope_depth);
                let (which_phi, word_phi) = (frame.which, frame.word);
                self.unwind_to(depth);
                let from = self.here();
                which_phi.add_incoming(&[(&which, from)]);
                word_phi.add_incoming(&[(&word, from)]);
                self.br(handler);
            }
            // **A tagged frame hands the cancellation on.** Every Khora
            // function that can reach a cancellation point returns a tag,
            // whatever its row, so this is the ordinary way out of one: release
            // the whole frame -- the regions among it, so their finalizers run
            // -- and return the tag. The answer half is never read, because
            // the caller branches on the tag first. An *error* cannot get
            // here: the checker has ruled out an unhandled one in a function
            // with no row.
            None if !self.raises && self.tagged => {
                self.unwind_to(0);
                let answer = self.plain_answer_zero();
                self.return_plain_tagged(which, answer);
            }
            // **Nowhere left: a frame `can_stop` pruned, with no `catch`
            // around this point.** Refused rather than emitted, because
            // nothing correct can be emitted here: the frame has no tag to
            // hand a cancellation on with and no row to hand an error on with.
            //
            // Nothing sound calls this. A pruned frame contains no
            // cancellation point and calls nothing tagged, so no
            // `CANCELED_WHICH` exists in it; the checker has ruled out an
            // unhandled error in a function with no row; and `assert`, the
            // one source of `FAILED_WHICH`, is only allowed in a test, which
            // has a row. A `catch`'s fall-through was the one site that
            // emitted this path anyway, and [`Self::lower_catch`] seals it
            // itself in such a frame.
            //
            // A call that arrives here is `can_stop` and the lowering
            // disagreeing about the frame. It used to become a call that
            // returned a zero nobody computed, or ended the process; a
            // compiler panic is the direction that cannot ship. A frame that
            // has already failed to lower is exempt: the error it reported is
            // the one to show.
            None if !self.raises => {
                assert!(
                    self.aborted,
                    "`{}`: a frame with no `raises` row and no cancellation tag has nowhere to \
                     send an error or a cancellation; `can_stop` pruned a frame the lowering \
                     leaves from",
                    self.owner
                );
                self.be.builder.build_unreachable().expect("sealing a frame that already failed");
            }
            None => {
                self.unwind_to(0);
                let error = self.be.word_to_value(word, &Type::Str);
                self.return_tagged(which, error);
            }
        }
    }

    /// Splits a fallible call's result: propagate the error, or take the value.
    ///
    /// This is the branch `!` marks. On the error path every binding this frame
    /// owns is released and the error is returned onward, which is the whole of
    /// unwinding — no tables, no personality routine.
    pub(super) fn split_tagged(
        &mut self,
        result: BasicValueEnum<'ctx>,
        ret: &Type,
        range: TextRange,
    ) -> Flow<'ctx> {
        if !self.raises && !self.tagged && self.catches.is_empty() {
            return self.fail(
                "this call can leave the function, but the function has no `raises` clause",
                range,
            );
        }

        let (which, word) = self.read_tagged(result);

        let propagate = self.block("raised");
        let continue_to = self.block("ok");
        let raised = self.raised(which);
        self.be
            .builder
            .build_conditional_branch(raised, propagate, continue_to)
            .expect("branching on the tag");

        self.at(propagate);
        self.leave_with(which, word);

        self.at(continue_to);
        Some(self.be.word_to_value(word, ret))
    }

    /// [`Self::split_tagged`] for a word some structure keeps: the answer is
    /// read with [`Backend::reload_kept`] rather than taken over.
    ///
    /// A fiber's stored answer is the case. The read is on the answer's side
    /// of the branch only, because on the other side the word may be the zero
    /// a stopped child leaves, and counting what a kept value holds loads
    /// through the word.
    pub(super) fn split_tagged_kept(
        &mut self,
        result: BasicValueEnum<'ctx>,
        ret: &Type,
        range: TextRange,
    ) -> Flow<'ctx> {
        if !self.raises && !self.tagged && self.catches.is_empty() {
            return self.fail(
                "this call can leave the function, but the function has no `raises` clause",
                range,
            );
        }

        let (which, word) = self.read_tagged(result);

        let propagate = self.block("raised");
        let continue_to = self.block("ok");
        let raised = self.raised(which);
        self.be
            .builder
            .build_conditional_branch(raised, propagate, continue_to)
            .expect("branching on the tag");

        self.at(propagate);
        self.leave_with(which, word);

        self.at(continue_to);
        Some(self.be.reload_kept(word, ret))
    }
}

/// The one-based line `at` starts on, or 0 when there is no source to count in.
///
/// Counting newlines rather than keeping a table: an `assert` is rare, this
/// runs once per one at compile time, and a table would have to be built for
/// every file whether or not it had any.
fn line_of(source: &str, at: TextRange) -> u32 {
    if source.is_empty() {
        return 0;
    }
    let offset = usize::from(at.start()).min(source.len());
    u32::try_from(source[..offset].bytes().filter(|b| *b == b'\n').count() + 1)
        .unwrap_or(0)
}
