//! Calls, and the evidence that travels with them.
//!
//! What a call *is* depends on what the callee turns out to be: a constructor,
//! an intrinsic the backend fills in, a closure, or an ordinary named function.
//! Deciding that is `call`, and it decides once — a method somebody wrote wins
//! over one the backend implements, and the test is that nothing else filled it
//! in first.
//!
//! Capabilities are extra arguments appended here, per
//! `docs/design/effect-runtime.md` §2, which is why installing a handler needs
//! no runtime machinery at all.

use super::*;

impl<'ctx> Lower<'_, 'ctx> {
    pub(super) fn call(
        &mut self,
        site: ExprId,
        callee: ExprId,
        args: &[ExprId],
        range: TextRange,
    ) -> Flow<'ctx> {
        match self.body.expr(callee).clone() {
            Expr::Path(khora_hir::Resolution::Variant { module, type_name, name }) => {
                self.construct(site, Some(&module), &type_name, &name, args, range)
            }
            Expr::Path(khora_hir::Resolution::TraitItem { owner, name }) => {
                // **A method somebody wrote wins over one the backend
                // implements.** An intrinsic is a *declaration the backend
                // fills in*, so the test is that nothing else filled it in
                // first — `Int::to_string` is written in `std::core`, and
                // keying `Int::` on the owner alone sent it to the two-argument
                // integer operations and asked a `String` to be an `i64`.
                //
                // The same rule `attempt` already needed, applied where it
                // belongs: once, before any of them.
                if let Some(symbol) = self.mono.callee(&self.owner.clone(), callee) {
                    if self.be.is_defined(&symbol) {
                        return self.call_named(&symbol, site, args, range);
                    }
                }
                if let Some(flow) = self.intrinsic(&owner, &name, site, args, range) {
                    return flow;
                }
                match self.mono.callee(&self.owner.clone(), callee) {
                    Some(symbol) => self.call_named(&symbol, site, args, range),
                    None => self.fail(
                        format!("`{name}` was not resolved to an impl; that is a compiler bug"),
                        range,
                    ),
                }
            }
            Expr::Path(khora_hir::Resolution::Item { module, name, .. }) => {
                // A generic callee resolves to the specialization this call
                // site asked for; a concrete one keeps its own name.
                let symbol = self
                    .mono
                    .callee(&self.owner.clone(), callee)
                    .unwrap_or_else(|| name.clone());

                // An intrinsic is a *declaration the backend implements*, so
                // the test is that nothing else does. A program with its own
                // `attempt` — the tests in this repository have one — gets its
                // own, and the name means what it was written to mean.
                let is_intrinsic = !self.be.is_defined(&symbol) && args.len() == 1;
                let is_intrinsic2 = !self.be.is_defined(&symbol) && args.len() == 2;
                // `attempt`, `within_deadline` and `contain_run` build an
                // answer of std's type, so only std's: a program's own
                // declaration of another type was read as std's. The checker
                // refuses those first (`khora_types::unimplemented`); this is
                // the second guard, for a caller that skipped it.
                let core = module.segments() == ["std", "core"];
                if is_intrinsic && name == "print" {
                    self.print(args[0], range)
                } else if is_intrinsic && name == "assert" {
                    self.assert(args[0], range)
                } else if is_intrinsic2 && name == "assert_that" {
                    self.assert_that(args[0], args[1], range)
                } else if is_intrinsic && core && name == "attempt" {
                    self.attempt(site, args[0], range)
                } else if is_intrinsic && core && name == "contain_run" {
                    self.contain_run(site, args[0], range)
                } else if is_intrinsic2 && core && name == "within_deadline" {
                    self.within_deadline(site, args[0], args[1], range)
                } else {
                    self.call_named(&symbol, site, args, range)
                }
            }
            // `a.show()` — the receiver becomes the first argument, and which
            // impl runs was settled by monomorphization.
            //
            // Unless the callee is a *field* holding a function, which wins
            // over a method of the same name (D2). The checker decided that
            // already, and recorded it by typing the field access as a
            // function; monomorphization has nothing for such a site.
            Expr::Field { base, name } => {
                let resolved = self.mono.callee(&self.owner.clone(), callee);

                // **`cell.get()` has to reach the same place `Shared::get(cell)`
                // does.** An intrinsic is a declaration the backend fills in,
                // and only the namespaced spelling used to look for one -- so
                // the method spelling resolved to a symbol with no body and
                // said so, telling the caller to give a `std` function a body
                // they do not own. The checker was happy either way, which is
                // the part that made it bad: `khora check` was green and
                // `khora build` was not.
                //
                // The receiver becomes the first argument, which is what every
                // intrinsic already expects of the namespaced form.
                let has_body = resolved.as_ref().is_some_and(|s| self.be.is_defined(s));
                if !has_body {
                    if let Some(owner) = intrinsic_owner(self.types.of(base)) {
                        let mut all = vec![base];
                        all.extend_from_slice(args);
                        if let Some(flow) = self.intrinsic(&owner, &name, site, &all, range) {
                            return flow;
                        }
                    }
                }

                match resolved {
                    Some(symbol) => {
                        let mut all = vec![base];
                        all.extend_from_slice(args);
                        self.call_named(&symbol, site, &all, range)
                    }
                    None if matches!(self.types.of(callee), Type::Fn { .. }) => {
                        let shape = FnShape::of(self.types.of(callee))
                            .expect("guarded by the match arm");
                        self.call_closure(site, callee, &shape, args, range)
                    }
                    None => self.fail(
                        "this method call was not resolved to an impl; that is a compiler bug",
                        range,
                    ),
                }
            }
            // A value of function type: a closure, called indirectly.
            _ if matches!(self.types.of(callee), Type::Fn { .. }) => {
                let shape =
                    FnShape::of(self.types.of(callee)).expect("guarded by the match arm");
                self.call_closure(site, callee, &shape, args, range)
            }
            _ => self.fail(
                "only a named function or a constructor can be called; there are no function \
                 values until closures land",
                range,
            ),
        }
    }

    /// The backend's own implementation of `owner::name`, if it has one.
    ///
    /// **Reached from both spellings of a call.** `Shared::get(cell)` arrives
    /// as a path and `cell.get()` as a field, and before this only the first
    /// looked here -- so the second resolved to a declaration with no body and
    /// failed at code generation, after `khora check` had said the program was
    /// fine.
    ///
    /// A ladder rather than a table because the arms do not have one shape:
    /// some need the call site to know what type to build, some take the
    /// owner's name as well as the method's, and two of them are one method of
    /// a type whose others are ordinary Khora.
    ///
    /// `None` means nothing here implements it, and the caller should look for
    /// a body.
    fn intrinsic(
        &mut self,
        owner: &str,
        name: &str,
        site: ExprId,
        args: &[ExprId],
        range: TextRange,
    ) -> Option<Flow<'ctx>> {
        if owner == runtime::REGION_TYPE {
            return Some(self.region_intrinsic(name, args, range));
        }
        if owner == runtime::FIBER_TYPE {
            return Some(self.fiber_intrinsic(site, name, args, range));
        }
        if owner == runtime::FIBERS_TYPE {
            return Some(self.nursery_intrinsic(name, args, range));
        }
        if owner == runtime::SHARED_FN_TYPE {
            return Some(self.shared_fn_intrinsic(site, name, args, range));
        }
        if owner == runtime::SHARED_TYPE {
            return Some(self.shared_intrinsic(site, name, args, range));
        }
        if owner == runtime::CHANNEL_TYPE {
            return Some(self.channel_intrinsic(site, name, args, range));
        }
        if owner == runtime::HANDOFF_TYPE {
            return Some(self.handoff_intrinsic(site, name, args, range));
        }
        if owner == runtime::SELECTION_TYPE {
            return Some(self.selection_intrinsic(name, args, range));
        }
        if owner == runtime::ARRAY_TYPE {
            return Some(self.array_intrinsic(site, name, args, range));
        }
        if owner == khora_types::RAISED_TYPE
            && matches!(name, "type_name" | "describe" | "note" | "with_note" | "forget" | "only")
        {
            return Some(self.raised_intrinsic(name, args, site, range));
        }
        if let Some(shape) = int_owner(owner) {
            return Some(self.int_intrinsic(shape, owner, name, site, args, range));
        }
        if owner == "Char" && khora_types::is_named_intrinsic(owner, name) {
            return Some(self.char_intrinsic(name, args, range));
        }
        // `String`, `Ptr`, `Char` and `Float` are lowered by name, and the
        // names are `khora_types::NAMED_INTRINSICS`, the table `khora check`
        // reads: one this does not lower falls through to an ordinary call,
        // and is refused there as a function with no body, as `check`
        // refuses it.
        if owner == "String" && name == "with_data" {
            return Some(self.with_data(site, args, range));
        }
        if owner == "String" && name == "with_c_string" {
            return Some(self.with_c_string(site, args, range));
        }
        if owner == "String" && name == "from_bytes" {
            return Some(self.string_from_bytes(args, range));
        }
        if owner == "Float" && name == "to_int" {
            return Some(self.float_to_int(args, range));
        }
        if owner == "String" && khora_types::is_named_intrinsic(owner, name) {
            return Some(self.string_intrinsic(name, args, range));
        }
        if owner == "Ptr" && khora_types::is_named_intrinsic(owner, name) {
            return Some(self.ptr_intrinsic(name, args, range));
        }
        None
    }

    /// Releases an argument, unless the plan passed it as a borrow.
    ///
    /// These intrinsics only *look at* their receiver — the runtime keeps the
    /// finalizer, not the region; the closure, not the cell. They were handed
    /// an owned reference anyway and dropped it here, which cancels out and
    /// costs two atomic operations. Where the plan could see that the argument
    /// is a binding that outlives the call, it now makes no reference and this
    /// releases nothing. `khora_perceus::borrowed_arguments`.
    ///
    /// Still a real release for anything else, because a temporary handed to a
    /// borrowing call is owned by nobody: `Region::defer(Region::open(), f)`
    /// has to be released by somebody and there is no binding to do it.
    pub(super) fn release_unless_lent(&mut self, arg: ExprId, value: BasicValueEnum<'ctx>, ty: &Type) {
        if self.plan.borrowed.contains(&arg) {
            return;
        }
        self.drop(value, ty);
    }

    /// The capabilities a call needs, read out of the caller's own bindings.
    ///
    /// A label is in scope because the caller declared it in its own `with`
    /// clause or bound it in a `with` block — both are locals by the time
    /// lowering runs, which is why installation needs no runtime of its own.
    pub(super) fn evidence_for(
        &mut self,
        name: &str,
        site: ExprId,
        range: TextRange,
    ) -> Option<Vec<BasicValueEnum<'ctx>>> {
        let signature = self.be.signature_of(name)?;
        self.evidence_from_row(&signature.requires, name, site, range)
    }

    /// The same, given a row rather than a signature.
    ///
    /// This is what a call *through a value* uses: the requirement is part of
    /// the callee's type, so the evidence a closure is handed is worked out
    /// exactly as it is for a direct call — same labels, same order, same
    /// ownership.
    pub(super) fn evidence_from_row(
        &mut self,
        requires: &Type,
        name: &str,
        site: ExprId,
        range: TextRange,
    ) -> Option<Vec<BasicValueEnum<'ctx>>> {
        let Type::Row { fields: wanted, .. } = requires else { return Some(Vec::new()) };
        if wanted.is_empty() {
            return Some(Vec::new());
        }

        let wanted = wanted.clone();
        let mut out = Vec::with_capacity(wanted.len());
        for (label, ty) in wanted {
            // By name first, then by type. A capability installed as
            // `with MyDatabase { .. }` is bound under the path that was
            // written, so no lookup by label finds it; the checker matched it
            // to this label and recorded which binding won.
            // `docs/design/capability-installation.md`.
            // Handed to the lambda this call is in, which then has it as an
            // incoming argument: a binding of that label outside the lambda
            // is the wrong capability. `BodyTypes::is_handed`, which is keyed
            // by the callee, as the checker's demands are.
            let key = match self.body.expr(site) {
                Expr::Call { callee, .. } => *callee,
                _ => site,
            };
            let handed = self.types.is_handed(key, &label);
            let found = if handed {
                None
            } else {
                self.body.capability_at(site, &label).or_else(|| {
                    self.body
                        .by_type_at(site)
                        .into_iter()
                        .find(|local| self.types.local(*local) == &ty)
                })
            };
            let Some(local) = found else {
                // Not a binding this body can name, but possibly one it was
                // handed: a `with 'r` clause forwards capabilities it has no
                // name for. Passed on as it arrived, with a `dup` to match the
                // ownership every other argument has.
                if let Some(value) = self.incoming.get(&label).copied() {
                    self.retain(value, &ty);
                    out.push(value);
                    continue;
                }
                self.fail(
                    format!(
                        "`{}` needs the capability `{label}`, which is not in scope",
                        self.written_callee(key, name)
                    ),
                    range,
                );
                return None;
            };
            let (Some(slot), Some(llvm_ty)) =
                (self.slots.get(&local).copied(), self.be.llvm_type(&ty))
            else {
                self.fail(format!("`{label}` has no storage, which is a compiler bug"), range);
                return None;
            };
            let value = self
                .be
                .builder
                .build_load(llvm_ty, slot, &format!("{label}.evidence"))
                .expect("reading a capability");
            // Passed owned, as every other argument is: the callee's plan
            // releases it where its body ends, so the caller hands over a
            // reference of its own rather than lending the one it holds.
            self.retain(value, &ty);
            out.push(value);
        }
        Some(out)
    }

    /// The callee at `callee` as the source spells it, for a diagnostic;
    /// `symbol`, what the caller had, when it is not a name.
    ///
    /// **What this prevents: a refusal naming a symbol nobody wrote.** A
    /// direct call reaches this with the emitted symbol (`m$make_log`,
    /// `std$core$unwrap_or$Int`), which is a fine key and a poor thing to
    /// show the person whose file says `make_log`.
    fn written_callee(&self, callee: ExprId, symbol: &str) -> String {
        match self.body.expr(callee) {
            Expr::Path(resolution) => match resolution {
                khora_hir::Resolution::Item { name, .. } => khora_types::as_written(name),
                khora_hir::Resolution::Variant { type_name, name, .. } => {
                    format!("{type_name}::{name}")
                }
                khora_hir::Resolution::TraitItem { owner, name } => format!("{owner}::{name}"),
                khora_hir::Resolution::Unsupported(_) => symbol.to_string(),
            },
            Expr::Local(local) => self.body.local(*local).name.clone(),
            Expr::Field { name, .. } => name.clone(),
            _ => symbol.to_string(),
        }
    }

    pub(super) fn call_named(
        &mut self,
        name: &str,
        site: ExprId,
        args: &[ExprId],
        range: TextRange,
    ) -> Flow<'ctx> {
        // `callee` first: it refuses a bodiless declaration by name, which
        // has no signature for the line below to find.
        let function = match self.be.callee(name) {
            Ok(function) => function,
            Err(message) => return self.fail(message, range),
        };
        // The signature `callee` declared the function from. Asking
        // `signature_of` instead read a same-named Khora function's for a C
        // call. `Backend::call_signature`.
        let Some(signature) = self.be.call_signature(name) else {
            return self.fail(format!("`{name}` has no signature to call through"), range);
        };

        let mut values: Vec<inkwell::values::BasicMetadataValueEnum<'ctx>> =
            self.operands(args)?.into_iter().map(Into::into).collect();
        // Then the capabilities, which the source never writes: the row said
        // which and in what order.
        //
        // Except across the C ABI, where a `with` clause is a *permission*
        // rather than an argument — a foreign function has no use for a Khora
        // record of closures, and requiring one it never receives is how the
        // boundary is governed. Decision 3 in `docs/design/ffi.md`; the
        // checker has already charged the row to this frame either way.
        if self.be.is_defined(name) {
            for capability in self.evidence_for(name, site, range)? {
                values.push(capability.into());
            }
        }

        // **A runtime trap a `std` body reaches by a foreign call**, in a
        // frame that can leave: see [`RuntimeTrap`].
        let foreign = signature.is_extern && !self.be.is_defined(name);
        let runtime_trap = if foreign && self.can_leave_on_a_cancel() {
            RuntimeTrap::of(name)
        } else {
            None
        };
        if let Some(RuntimeTrap::Returning(instead)) = runtime_trap {
            let instead = match instead {
                Never::Todo => self.be.rt.todo_contain,
                Never::Bounds => self.be.rt.bounds_contain,
                Never::RaceEmpty => self.be.rt.race_empty_contain,
            };
            self.be.builder.build_call(instead, &values, "").expect("a trap that can be contained");
            self.leave_trapped();
            return None;
        }

        let call = self.be.builder.build_call(function, &values, "call").expect("a call");
        let result = call.try_as_basic_value().basic();
        if let Some(RuntimeTrap::Answering) = runtime_trap {
            self.leave_if_a_runtime_trap_was_contained();
        }

        // A fallible callee handed back `{ raised, payload }`. Splitting it is
        // the branch `!` marks, and the error path is where this frame's
        // bindings are released on the way out.
        if can_raise(&signature) {
            let result = result.expect("a fallible call returns a tagged value");
            return self.split_tagged(result, &signature.ret, range);
        }
        // An infallible Khora callee that can reach a cancellation point hands
        // back a cancellation tag; C, and a callee that cannot, do not.
        if self.be.is_tagged(name) {
            let result = result.expect("a tagged call returns a pair");
            return Some(self.split_canceled(result, &signature.ret));
        }
        // **A runtime call that gave up on a cancel is not an ordinary
        // return.** The blocking runtime exports come back early when the
        // fiber is canceled, with an answer that looks like a real one: a
        // sleep that looks finished, a `-1` that looks like a broken peer, a
        // null that looks like a failed handshake. Without a look at the flag
        // the caller's tail runs on it -- counting an I/O error that did not
        // happen, or doing one more step of the work it was told to abandon.
        //
        // **Only on the failure value**, as a channel op does: a read that
        // got bytes has to hand them over, and leaving there would drop them.
        // A "gave up" answer is always the failure value, so nothing real is
        // lost on that path. `gives_up_on_cancel` is the list, and a blocking
        // export not on it stops at the next cancellation point after it
        // instead -- one step late, never not at all.
        if signature.is_extern && !self.be.is_defined(name) {
            if let Some(gave_up) = gives_up_on_cancel(name) {
                self.check_cancellation_on(gave_up, result, range);
            }
        }

        Some(match signature.ret {
            Type::Unit => self.be.unit_value(),
            _ => result.unwrap_or_else(|| self.be.unit_value()),
        })
    }
}

/// What a foreign call into the runtime that can trap does inside a
/// `contain`, so the frame calling it leaves rather than ending the process.
///
/// **The list is every runtime export a `std` body reaches that traps on a
/// program's bug**, and nothing else: an entry here costs its callers a load
/// and a branch, or a different call. An export that is not here and traps
/// still ends the process, which is the safe direction.
#[derive(Clone, Copy)]
pub(super) enum RuntimeTrap {
    /// A `-> Never` export, called through its returning twin instead: it
    /// returns only when a `contain` takes the trap, and the frame leaves.
    Returning(Never),
    /// An export that answers a value, and inside a `contain` answers a
    /// meaningless one and marks the trap; the frame leaves before it is
    /// read ([`Lower::leave_if_a_runtime_trap_was_contained`]). The six
    /// `Decimal` operations that can trap. The ones that cannot -- `high`,
    /// `cmp`, `scale`, the `checked_` forms -- are not here, and pay nothing.
    Answering,
}

/// The `-> Never` runtime traps `std` calls, each with a returning twin.
#[derive(Clone, Copy)]
pub(super) enum Never {
    /// `khora_todo`, and `khora_todo_contain`.
    Todo,
    /// `khora_bounds_fail`, and `khora_bounds_contain`.
    Bounds,
    /// `khora_race_empty`, and `khora_race_empty_contain`.
    RaceEmpty,
}

impl RuntimeTrap {
    fn of(name: &str) -> Option<RuntimeTrap> {
        match name {
            "khora_todo" => Some(RuntimeTrap::Returning(Never::Todo)),
            "khora_bounds_fail" => Some(RuntimeTrap::Returning(Never::Bounds)),
            "khora_race_empty" => Some(RuntimeTrap::Returning(Never::RaceEmpty)),
            "khora_decimal_add"
            | "khora_decimal_sub"
            | "khora_decimal_mul"
            | "khora_decimal_divide"
            | "khora_decimal_rescale"
            | "khora_decimal_truncated" => Some(RuntimeTrap::Answering),
            _ => None,
        }
    }
}

/// Which answer of a blocking runtime export can be a "gave up on a cancel".
#[derive(Clone, Copy)]
pub(super) enum GaveUp {
    /// Every answer: there is no value to lose. `khora_sleep`.
    Always,
    /// A negative number, the answer every failure of it gives.
    Negative,
    /// A null pointer.
    Null,
}

/// The runtime exports that come back early when their fiber is canceled,
/// and which of their answers that can be.
///
/// **A list, and deliberately short.** Every other `khora_` export either does
/// not block -- `khora_print`, and `khora_cancel` itself: checking after those
/// would make every `print` a cancellation point -- or does not give up on a
/// cancel: process wait is a blocking `wait`, a stated limit. TLS reads and
/// writes go through `khora_net_recv` and `khora_net_send`, so they give up the
/// same way, and so does the handshake an upgrade runs over a caller's socket;
/// both connects wait on the reactor for the socket to become writable.
fn gives_up_on_cancel(name: &str) -> Option<GaveUp> {
    match name {
        "khora_sleep" => Some(GaveUp::Always),
        "khora_net_accept" | "khora_net_recv" | "khora_net_send" | "khora_net_connect"
        | "khora_tls_read" | "khora_tls_write" => Some(GaveUp::Negative),
        "khora_tls_accept" | "khora_tls_connect" | "khora_tls_connect_over" => Some(GaveUp::Null),
        _ => None,
    }
}

/// The name [`Lower::intrinsic`] is keyed on, for a receiver of this type.
///
/// Only the shapes a method call can have a backend implementation for: a
/// named type, and `String`, which is the one primitive with intrinsics whose
/// other methods are ordinary Khora. An `Int` method is written in `std::core`
/// and has a body, so it never reaches here.
fn intrinsic_owner(ty: &Type) -> Option<String> {
    match ty {
        Type::Str => Some("String".to_string()),
        Type::Adt { name, .. } => Some(name.clone()),
        // **The builtins, which were missing and are where the intrinsics
        // are.** `a.xor(3)` reported ``#Int::xor` has no body, so there is
        // nothing to call. Give it one` -- advice nobody can take about a
        // function in `std` -- while `Int::xor(a, 3)` worked. The reference
        // documents all eight of `xor`, `and`, `or`, `shl`, `shr`,
        // `wrapping_add`, `wrapping_sub` and `wrapping_mul` as `self` methods,
        // so the `self` was a lie for exactly the operations a hash or a
        // checksum is written out of.
        //
        // Only a *bodiless* declaration reaches here -- the caller checks
        // `has_body` first -- so `n.to_string()`, which is ordinary Khora in
        // `std::core`, still goes to its own body rather than being handed to
        // the integer backend to fail on.
        Type::Int => Some("Int".to_string()),
        Type::Fixed(kind) => Some(kind.name()),
        Type::Float => Some("Float".to_string()),
        Type::Ptr => Some("Ptr".to_string()),
        _ => None,
    }
}

