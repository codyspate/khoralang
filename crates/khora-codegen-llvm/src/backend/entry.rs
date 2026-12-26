//! `main`, and the two shapes it comes in.
//!
//! An ordinary program calls the Khora `main` and returns its exit status. A
//! test build registers every `test` block instead and hands them to the
//! runner. Everything between — the same monomorphization, the same lowering —
//! is shared, because a test body is a function body.

use super::*;

/// The counters a program can name, and the reason `main` switches them on.
const COUNTERS: &[&str] = &["khora_live_count", "khora_alloc_count", "khora_reset_counters"];

impl<'ctx> Backend<'ctx> {
    /// Ends the region that lasts as long as the program does.
    ///
    /// On the failing path too: a finalizer that runs only when nothing went
    /// wrong is not a finalizer, and an uncaught raise is exactly when closing
    /// a file matters.
    pub(super) fn close_root_region(&mut self) {
        let close = self.rt.region_close_root;
        self.builder.build_call(close, &[], "").expect("closing the root region");
    }

    /// `code`, or a failing status when standard output did not take all that
    /// was printed. Asked after [`Backend::close_root_region`], whose
    /// finalizers may print.
    ///
    /// The ways out that already fail -- an uncaught error, a cancellation --
    /// do not ask: their status says that the output is not to be trusted.
    fn output_checked(&mut self, code: inkwell::values::IntValue<'ctx>) -> inkwell::values::IntValue<'ctx> {
        self.builder
            .build_call(self.rt.output_status, &[code.into()], "output.status")
            .expect("asking whether the output was written")
            .try_as_basic_value()
            .basic()
            .expect("khora_output_status answers a status")
            .into_int_value()
    }

    /// Names the error that reached the entry point, on the way out.
    ///
    /// **A program that failed used to say nothing.** Exit 1, both streams
    /// empty, and the error object still holding whatever it was carrying --
    /// so the first person to write `main() raises IoError` and run it on a
    /// missing file got no output at all and went looking at their own `print`
    /// calls.
    ///
    /// A switch on the tag, the same shape as [`Backend::emit_error_releaser`]
    /// and for the same reason: the tag is a number generated code assigned,
    /// so only generated code can turn it back into a name. Sorted by id so
    /// that two compilations of one program emit the same function.
    ///
    /// **A cancellation is not one of the cases.** It reaches here with its
    /// own reserved tag, exits 130, and that status already says "interrupted"
    /// to every shell there is; a line of prose about it would be noise on the
    /// ordinary path of stopping a program with a keystroke. It falls through
    /// to the default and prints nothing.
    ///
    /// **With the value, for a type whose `Show` the build compiled**, shown
    /// by the describer a failure with context already uses
    /// ([`Backend::describe_error`]), on a line after the name: the name
    /// alone printed one line for a refused port, a host that did not
    /// resolve and a denied grant. **The name is written before the `Show`
    /// runs**, because the `Show` is user code and can trap or never return;
    /// either way the line saying which error nobody handled is already out.
    /// Not for a failure with context, whose error is inside the box `word`
    /// points at and whose `show()` [`Backend::say_its_context`] prints
    /// next; nor when the `Show` itself was canceled, which has no text.
    ///
    /// Both are named alone, as a type with no `Show` is.
    fn say_what_escaped(
        &mut self,
        main: FunctionValue<'ctx>,
        escaped: inkwell::values::IntValue<'ctx>,
        which: inkwell::values::IntValue<'ctx>,
        word: inkwell::values::IntValue<'ctx>,
    ) {
        let known = self.known_errors();
        if known.is_empty() {
            return;
        }

        // Where the caller left us, because filling in the cases moves the
        // builder and the switch has to terminate *this* block. Getting that
        // wrong leaves the failing block with no terminator, which LLVM
        // rejects with "does not have terminator" and the compiler reports as
        // a bug in itself.
        let from = self.builder.get_insert_block().expect("a block to switch from");

        let quiet = self.ctx.append_basic_block(main, "escaped.unnamed");
        let i32_type = self.ctx.i32_type();
        let mut cases = Vec::with_capacity(known.len());
        for (ty, id) in &known {
            // With its arguments: two instantiations of one type are two ids,
            // and `Gx<Int>` says which one escaped where `Gx` would not.
            let name = ty.to_string();
            let block = self.ctx.append_basic_block(main, &format!("escaped.{name}"));
            let note_line = self.ctx.append_basic_block(main, &format!("escaped.{name}.note"));
            self.builder.position_at_end(block);
            let text = self
                .builder
                .build_global_string_ptr(&name, "escaped.name")
                .expect("naming the error type")
                .as_pointer_value();
            let len = self.ctx.i64_type().const_int(name.len() as u64, false);
            let id_value = i32_type.const_int(u64::from(*id), false);
            self.builder
                .build_call(self.rt.unhandled, &[text.into(), len.into()], "")
                .expect("reporting an unhandled error");
            if self.compiled_show(ty).is_some() {
                let show = self.ctx.append_basic_block(main, &format!("escaped.{name}.show"));
                if self.noted() {
                    let noted = i32_type.const_int(runtime::NOTED_WHICH, false);
                    let is_noted = self
                        .builder
                        .build_int_compare(inkwell::IntPredicate::EQ, which, noted, "escaped.boxed")
                        .expect("testing for context");
                    self.builder
                        .build_conditional_branch(is_noted, note_line, show)
                        .expect("on the tag");
                } else {
                    self.builder.build_unconditional_branch(show).expect("on");
                }
                self.builder.position_at_end(show);
                let describer = self.describe_error();
                let described = self
                    .builder
                    .build_call(describer, &[id_value.into(), word.into()], "escaped.described")
                    .expect("describing the error")
                    .try_as_basic_value()
                    .basic()
                    .expect("a pair")
                    .into_struct_value();
                let tag = self
                    .builder
                    .build_extract_value(described, 0, "escaped.described.which")
                    .expect("the tag")
                    .into_int_value();
                let shown = self.ctx.append_basic_block(main, &format!("escaped.{name}.shown"));
                let stopped = self
                    .builder
                    .build_int_compare(inkwell::IntPredicate::NE, tag, i32_type.const_zero(), "escaped.stopped")
                    .expect("testing the tag");
                self.builder.build_conditional_branch(stopped, note_line, shown).expect("on the tag");
                self.builder.position_at_end(shown);
                let what = self
                    .builder
                    .build_extract_value(described, 1, "escaped.text")
                    .expect("the text")
                    .into_pointer_value();
                let (what_bytes, what_len) = self.string_bytes(what, "escaped.what.bytes");
                self.builder
                    .build_call(self.rt.unhandled_value, &[what_bytes.into(), what_len.into()], "")
                    .expect("showing an unhandled error");
                // `std`'s own only: a refusal by the manifest is one of these
                // types, and a program's `IoError` is not.
                if let Type::Adt { name, home: Some(home), .. } = ty {
                    let path = home.segments().join("::");
                    if path.starts_with("std::") {
                        let path = format!("{path}::{name}");
                        let text = self
                            .builder
                            .build_global_string_ptr(&path, "escaped.path")
                            .expect("naming the error type's module")
                            .as_pointer_value();
                        let len = self.ctx.i64_type().const_int(path.len() as u64, false);
                        self.builder
                            .build_call(
                                self.rt.unhandled_denied,
                                &[text.into(), len.into(), what_bytes.into(), what_len.into()],
                                "",
                            )
                            .expect("naming the grant");
                    }
                }
            }
            self.builder.build_unconditional_branch(note_line).expect("on");
            self.builder.position_at_end(note_line);
            self.builder.build_call(self.rt.unhandled_note, &[], "").expect("ending the report");
            self.builder.build_unconditional_branch(quiet).expect("leaving a report case");
            cases.push((id_value, block));
        }

        // Back where we started, so the switch ends that block; everything
        // after continues from `quiet`.
        self.builder.position_at_end(from);
        self.builder.build_switch(escaped, quiet, &cases).expect("dispatching on the error type");
        self.builder.position_at_end(quiet);
    }

    /// A `String`'s bytes and length, for a runtime call that takes both.
    fn string_bytes(
        &self,
        s: inkwell::values::PointerValue<'ctx>,
        name: &str,
    ) -> (inkwell::values::PointerValue<'ctx>, inkwell::values::IntValue<'ctx>) {
        let len_slot = runtime::field_pointer(self.ctx, &self.builder, s, runtime::STRING_LEN_FIELD);
        let len = self.builder.build_load(self.ctx.i64_type(), len_slot, name).expect("a length").into_int_value();
        let bytes = runtime::byte_offset(self.ctx, &self.builder, s, runtime::STRING_BYTES_OFFSET, name);
        (bytes, len)
    }

    /// The id of a failure that reached the entry point, read from inside
    /// the `Raised` box of one that carried context
    /// ([`runtime::NOTED_WHICH`]).
    ///
    /// **Prevents a failure with context escaping unnamed**: its tag is
    /// reserved, so [`Backend::say_what_escaped`] would print nothing for
    /// it. A program that attaches no context gets `which` back unchanged
    /// and no code.
    fn opened_escape(
        &mut self,
        which: inkwell::values::IntValue<'ctx>,
        word: inkwell::values::IntValue<'ctx>,
    ) -> inkwell::values::IntValue<'ctx> {
        if !self.noted() {
            return which;
        }
        let i32_type = self.ctx.i32_type();
        let noted = i32_type.const_int(runtime::NOTED_WHICH, false);
        let is_noted = self
            .builder
            .build_int_compare(inkwell::IntPredicate::EQ, which, noted, "escaped.noted")
            .expect("testing for context");
        let main = self.builder.get_insert_block().and_then(|b| b.get_parent()).expect("main");
        let open = self.ctx.append_basic_block(main, "escaped.open");
        let join = self.ctx.append_basic_block(main, "escaped.opened");
        let from = self.builder.get_insert_block().expect("a block");
        self.builder.build_conditional_branch(is_noted, open, join).expect("on the tag");
        self.builder.position_at_end(open);
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        let object = self.builder.build_int_to_ptr(word, ptr, "escaped.box").expect("the box");
        let (inner, _) = self.raised_pair(object);
        self.builder.build_unconditional_branch(join).expect("on");
        self.builder.position_at_end(join);
        let phi = self.builder.build_phi(i32_type, "escaped.which").expect("a phi");
        phi.add_incoming(&[(&inner, open), (&which, from)]);
        phi.as_basic_value().into_int_value()
    }

    /// Prints what a failure with context that reached the entry point
    /// was: its note and its error shown, the failure's `show()`, after
    /// [`Backend::say_what_escaped`] has named the type.
    ///
    /// **Prevents the context being dropped where an operator reads it**
    /// (`processing batch 3: shipping order 42: ShipError::Embargo(XX)`
    /// printed as `ShipError`). Only a noted failure has a box to open; a
    /// program that attaches no context gets no code, and the error and note
    /// are left for the exit to reclaim, as an escaping error always is.
    fn say_its_context(&mut self, which: inkwell::values::IntValue<'ctx>, word: inkwell::values::IntValue<'ctx>) {
        if !self.noted() {
            return;
        }
        let i32_type = self.ctx.i32_type();
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        let noted = i32_type.const_int(runtime::NOTED_WHICH, false);
        let is_noted = self
            .builder
            .build_int_compare(inkwell::IntPredicate::EQ, which, noted, "escaped.has.context")
            .expect("testing for context");
        let main = self.builder.get_insert_block().and_then(|b| b.get_parent()).expect("main");
        let open = self.ctx.append_basic_block(main, "escaped.context");
        let join = self.ctx.append_basic_block(main, "escaped.context.done");
        self.builder.build_conditional_branch(is_noted, open, join).expect("on the tag");
        self.builder.position_at_end(open);
        let object = self.builder.build_int_to_ptr(word, ptr, "escaped.box").expect("the box");
        let (inner, inner_word) = self.raised_pair(object);
        let slot = runtime::field_pointer(self.ctx, &self.builder, object, raised::RAISED_NOTE);
        let note = self.builder.build_load(ptr, slot, "escaped.note").expect("the note").into_pointer_value();
        // A box made for a failure that has no note yet carries none; there
        // is nothing to add to the type's name then.
        let has_note = self.ctx.append_basic_block(main, "escaped.has.note");
        let no_note = self.builder.build_is_null(note, "escaped.no.note").expect("testing the note");
        self.builder.build_conditional_branch(no_note, join, has_note).expect("on the note");
        self.builder.position_at_end(has_note);
        let describer = self.describe_error();
        let described = self
            .builder
            .build_call(describer, &[inner.into(), inner_word.into()], "escaped.described")
            .expect("describing the error")
            .try_as_basic_value()
            .basic()
            .expect("a pair")
            .into_struct_value();
        let tag = self
            .builder
            .build_extract_value(described, 0, "escaped.described.which")
            .expect("the tag")
            .into_int_value();
        // A `Show` canceled on the way out has no text: the type's name has
        // been said, and that is all there is to say.
        let shown = self.ctx.append_basic_block(main, "escaped.shown");
        let stopped = self
            .builder
            .build_int_compare(inkwell::IntPredicate::NE, tag, i32_type.const_zero(), "escaped.stopped")
            .expect("testing the tag");
        self.builder.build_conditional_branch(stopped, join, shown).expect("on the tag");
        self.builder.position_at_end(shown);
        let what = self
            .builder
            .build_extract_value(described, 1, "escaped.text")
            .expect("the text")
            .into_pointer_value();
        let (note_bytes, note_len) = self.string_bytes(note, "escaped.note.bytes");
        let (what_bytes, what_len) = self.string_bytes(what, "escaped.what.bytes");
        self.builder
            .build_call(
                self.rt.unhandled_context,
                &[note_bytes.into(), note_len.into(), what_bytes.into(), what_len.into()],
                "",
            )
            .expect("saying what the failure was");
        self.builder.build_unconditional_branch(join).expect("on");
        self.builder.position_at_end(join);
    }

    /// Emits a `main` that hands every test to the runner.
    ///
    /// `int main(int argc, char **argv)`, and the call that keeps them.
    ///
    /// The arguments a process was started with arrive exactly once, here, and
    /// are gone. Everything else about a program's environment has a function
    /// to ask — `getenv`, `time` — so this is the one thing the runtime has to
    /// hold on to, and the first thing generated code does is hand it over.
    pub(super) fn entry_point(&mut self) -> FunctionValue<'ctx> {
        let i32_type = self.ctx.i32_type();
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        self.module.add_function(
            "main",
            i32_type.fn_type(&[i32_type.into(), ptr.into()], false),
            None,
        )
    }

    /// Starts the runtime, before anything a program does.
    ///
    /// One call, and today it installs the handler that makes running out of
    /// stack say so — which needs to be in place before there is any stack to
    /// run out of, and which a Khora executable does not get for free the way
    /// a Rust one does. Emitted by all three entry shapes, because a program
    /// that exhausts its stack under `khora test` is as entitled to a message
    /// as one that does it on its own.
    pub(super) fn begin(&mut self) {
        let begin = self.rt.begin;
        self.builder.build_call(begin, &[], "").expect("starting the runtime");
        // Before anything is allocated, so every object a debug build makes
        // carries its fiber. See `Backend::check_owners`.
        if self.check_owners {
            self.builder
                .build_call(self.rt.rc_check_owners, &[], "")
                .expect("switching the owner check on");
        }
        // Before anything is allocated too, so the runtime's own counts of
        // local objects (drop glue, `khora_drop`) take the plain path from
        // the first one.
        if self.local_counts {
            self.builder
                .build_call(self.rt.rc_local, &[], "")
                .expect("switching local counts on in the runtime");
        }
    }

    /// Hands `argc` and `argv` to the runtime before anything else runs.
    pub(super) fn remember_arguments(&mut self, main: FunctionValue<'ctx>) {
        let (Some(argc), Some(argv)) = (main.get_nth_param(0), main.get_nth_param(1)) else {
            return;
        };
        self.builder
            .build_call(self.rt.args_set, &[argc.into(), argv.into()], "")
            .expect("recording the command line");
    }

    /// Registration is a loop of calls rather than a table, because a table
    /// would need a layout agreed with the runtime and this needs nothing: the
    /// name is a pointer and a length, and the body is a function pointer.
    pub(super) fn emit_test_main(&mut self, tests: &[(String, String)]) {
        let (register, run) = (self.rt.test_register, self.rt.test_run);
        self.emit_harness_main(tests, register, run);
    }

    /// The same, for `bench` blocks.
    pub(super) fn emit_bench_main(&mut self, benches: &[(String, String)]) {
        let (register, run) = (self.rt.bench_register, self.rt.bench_run);
        self.emit_harness_main(benches, register, run);
    }

    /// One entry point shape for both harnesses.
    ///
    /// They differ in which two runtime functions they call and in nothing
    /// else, so writing it twice would mean two places to forget
    /// `remember_arguments` or `close_root_region` — and forgetting the second
    /// means a `bench` that defers to the root region silently never runs it.
    fn emit_harness_main(
        &mut self,
        blocks: &[(String, String)],
        register: FunctionValue<'ctx>,
        run: FunctionValue<'ctx>,
    ) {
        let main = self.entry_point();
        let entry = self.ctx.append_basic_block(main, "entry");
        self.builder.position_at_end(entry);
        self.begin();
        self.remember_arguments(main);

        // **The counters, on the same terms the program entry point gives
        // them.** A module declaring `extern fn khora_live_count() -> Int;`
        // gets counting switched on; one that does not pays nothing. That was
        // written for `main` and not for this, so a `test` block asking what is
        // live got `NOT_COUNTING` -- `-1` -- and any assertion about it failed
        // with a number that looks like a corrupted count rather than like a
        // switch nobody threw.
        //
        // It surfaced converting `vector`'s tests, where several are about
        // exactly this: that a vector of a thousand integers is two objects,
        // and that a popped element dies at the pop. Those cannot move out of
        // Rust while the harness cannot count.
        if COUNTERS.iter().any(|name| self.module.get_function(name).is_some()) {
            self.builder
                .build_call(self.rt.enable_counters, &[], "")
                .expect("switching the counters on");
        }

        for (symbol, name) in blocks {
            let Some(function) = self.functions.get(symbol).copied() else { continue };
            let text = self
                .builder
                .build_global_string_ptr(name, "test.name")
                .expect("a test's name")
                .as_pointer_value();
            let len = self.ctx.i64_type().const_int(name.len() as u64, false);
            let code = function.as_global_value().as_pointer_value();
            // The trampoline, not the test itself: a tagged return does not
            // cross into the runtime. See `tagged_trampoline`.
            let call = self.tagged_trampoline(0).as_global_value().as_pointer_value();
            self.builder
                .build_call(register, &[text.into(), len.into(), code.into(), call.into()], "")
                .expect("registering a block");
        }

        let status = self
            .builder
            .build_call(run, &[], "status")
            .expect("running the harness")
            .try_as_basic_value()
            .basic()
            .expect("the runner returns a status")
            .into_int_value();
        // The root region ends here too: a test that deferred something to it
        // is as entitled to have it run as `main` is.
        self.close_root_region();
        let status = self.output_checked(status);
        self.builder.build_return(Some(&status)).expect("returning from main");
    }

    /// Emits the C `main` the operating system actually starts.
    ///
    /// Khora's `main` is an ordinary Khora function; this is the shim that
    /// gives it the signature a C runtime expects. An `Int` result becomes the
    /// exit code, truncated to `i32` because that is all a process status
    /// carries — a Khora `main` returning 2^32 exits 0, which is the same thing
    /// C does and worth knowing about.
    pub(super) fn emit_c_main(&mut self, entry: Option<&str>) {
        let Some(entry) = entry else {
            self.error(
                "this package has no `main` function, so there is no program to build. A \
                 library has none by design: `khora build --lib` makes a C shared library \
                 from its `pub extern fn`s. A program needs `pub fn main()` in \
                 `src/main.kh`",
                TextRange::empty(0.into()),
            );
            return;
        };
        let Some(signature) = self.signature_of(entry) else {
            self.error(
                "this package has no `main` function, so there is no program to build. A \
                 library has none by design: `khora build --lib` makes a C shared library \
                 from its `pub extern fn`s. A program needs `pub fn main()` in \
                 `src/main.kh`",
                TextRange::empty(0.into()),
            );
            return;
        };
        if !self.is_defined(entry) {
            self.error(
                "`main` is declared without a body, so there is nothing to run",
                TextRange::empty(0.into()),
            );
            return;
        }
        if !signature.params.is_empty() {
            self.error(
                "`main` cannot take parameters yet; command-line arguments arrive with the \
                 standard library",
                TextRange::empty(0.into()),
            );
            return;
        }
        // **An entry point is where capabilities are installed, not asked
        // for.** Nothing calls `main`, so a `with` clause on it names
        // something no caller exists to supply -- and the shim called it with
        // no arguments anyway, producing a module LLVM rejected and the
        // compiler then reported as a bug in itself:
        //
        //     the generated module is not valid LLVM IR, which is a compiler
        //     bug: "Incorrect number of arguments passed to called function!"
        //
        // Which is a true sentence about the wrong program. The check for
        // parameters above has been here from the start; a capability is a
        // parameter the signature carries somewhere else, and it needed the
        // same sentence.
        if let Type::Row { fields, .. } = &signature.requires {
            if !fields.is_empty() {
                let wanted: Vec<String> =
                    fields.iter().map(|(name, _)| format!("`{name}`")).collect();
                self.error(
                    format!(
                        "`main` requires {}, and nothing calls `main` to supply it. An \
                         entry point installs its capabilities rather than asking for \
                         them: wrap the body in a `with {{ .. }}` block",
                        wanted.join(", ")
                    ),
                    TextRange::empty(0.into()),
                );
                return;
            }
        }

        let khora_main = self.functions[entry];
        let raises = self.signature_of(entry).is_some_and(|s| can_raise(&s));
        // An infallible `main` that can reach a cancellation point hands back
        // a cancellation tag, and a non-zero one can only be a cancellation:
        // the root region's finalizers run and the program ends at 130, which
        // is what a fallible `main` does.
        let tagged = self.is_tagged(entry);
        let i32_type = self.ctx.i32_type();
        let main = self.entry_point();
        let entry = self.ctx.append_basic_block(main, "entry");
        self.builder.position_at_end(entry);
        // **Before `khora_begin`, which is what spawns the signal watcher.**
        // A `main` with no cancellation point anywhere below it would never
        // observe a signal-borne cancellation, and the program would run until
        // `SIGKILL`. The watcher falls back to the default disposition when
        // this has not been called, and the ordering is what makes the flag
        // true before there is a thread to read it.
        if raises || tagged {
            self.builder
                .build_call(self.rt.root_can_raise, &[], "")
                .expect("telling the runtime the root can carry a cancellation");
        }
        self.begin();
        self.remember_arguments(main);

        // Before anything else, and only when it is true. Generated code has
        // been counting references without atomics on the strength of this, and
        // the runtime turns a spawn that happens anyway into a message rather
        // than a race. See `Backend::single_threaded`.
        if self.single_threaded {
            self.builder
                .build_call(self.rt.single_threaded, &[], "")
                .expect("declaring the program single-threaded");
        }

        // **And only for a program that asked to count.** The allocation
        // counters cost two atomic read-modify-writes each, which is 114ms
        // against 85ms on `bench/iteration` and about a tenth of
        // `std::net::http`'s throughput -- and the reuse path pays them even
        // where nothing is allocated. Off by default, switched on here.
        //
        // Whether the program asked is whether it declared one: a bodyless
        // `extern fn khora_live_count() -> Int;` leaves a declaration in this
        // module and nothing else does. So no flag has to be passed and no
        // test had to change, which for two hundred and thirty of them
        // mattered.
        if COUNTERS.iter().any(|name| self.module.get_function(name).is_some()) {
            self.builder
                .build_call(self.rt.enable_counters, &[], "")
                .expect("switching the counters on");
        }

        let call = self.builder.build_call(khora_main, &[], "result").expect("calling main");

        // An entry point that can raise has nowhere to hand the error, so an
        // uncaught raise is a failing exit. This is what makes a program that
        // raises runnable at all before `catch` lands, and it is the behavior
        // a shell expects either way.
        let result = if raises {
            let tagged = call
                .try_as_basic_value()
                .basic()
                .expect("a fallible main returns a tagged value")
                .into_struct_value();
            let which = self
                .builder
                .build_extract_value(tagged, 0, "which")
                .expect("reading the tag")
                .into_int_value();
            let flag = self
                .builder
                .build_int_compare(
                    inkwell::IntPredicate::NE,
                    which,
                    self.ctx.i32_type().const_zero(),
                    "raised",
                )
                .expect("testing the tag");
            let word = self
                .builder
                .build_extract_value(tagged, 1, "payload")
                .expect("reading the payload")
                .into_int_value();

            let failed = self.ctx.append_basic_block(main, "raised");
            let ok = self.ctx.append_basic_block(main, "ok");
            self.builder.build_conditional_branch(flag, failed, ok).expect("branching on the tag");

            self.builder.position_at_end(failed);
            let escaped = self.opened_escape(which, word);
            self.say_what_escaped(main, escaped, which, word);
            self.say_its_context(which, word);
            self.close_root_region();
            // A cancellation that reached the entry point and an error that
            // did are different outcomes, and worth telling apart from
            // outside: 130 is 128 + SIGINT, which is what a shell already
            // means by "interrupted".
            let canceled_which =
                self.ctx.i32_type().const_int(runtime::CANCELED_WHICH, false);
            let was_canceled = self
                .builder
                .build_int_compare(
                    inkwell::IntPredicate::EQ,
                    which,
                    canceled_which,
                    "canceled",
                )
                .expect("testing for a cancellation");
            let status = self
                .builder
                .build_select(
                    was_canceled,
                    i32_type.const_int(runtime::CANCELED_EXIT, false),
                    i32_type.const_int(1, false),
                    "status",
                )
                .expect("choosing an exit status");
            self.builder.build_return(Some(&status)).expect("exiting on an uncaught raise");

            self.builder.position_at_end(ok);
            Some(word.into())
        } else if tagged {
            let pair = call
                .try_as_basic_value()
                .basic()
                .expect("a tagged main returns a pair")
                .into_struct_value();
            let which = self
                .builder
                .build_extract_value(pair, 0, "which")
                .expect("reading the tag")
                .into_int_value();
            let stopped = self
                .builder
                .build_int_compare(inkwell::IntPredicate::NE, which, i32_type.const_zero(), "canceled")
                .expect("testing the tag");
            let canceled = self.ctx.append_basic_block(main, "canceled");
            let ok = self.ctx.append_basic_block(main, "ok");
            self.builder.build_conditional_branch(stopped, canceled, ok).expect("branching on the tag");
            self.builder.position_at_end(canceled);
            self.close_root_region();
            self.builder
                .build_return(Some(&i32_type.const_int(runtime::CANCELED_EXIT, false)))
                .expect("exiting on a cancellation");
            self.builder.position_at_end(ok);
            Some(self.builder.build_extract_value(pair, 1, "answer").expect("reading the answer"))
        } else {
            call.try_as_basic_value().basic()
        };

        let code = match signature.ret {
            Type::Int => {
                let value = result
                    .expect("an `Int` main returns a value")
                    .into_int_value();
                self.builder
                    .build_int_truncate(value, i32_type, "exit")
                    .expect("truncating the exit code")
            }
            Type::Unit => i32_type.const_zero(),
            other => {
                self.error(
                    format!(
                        "`main` returns `{other}`, but an entry point must return `Int` or `()`"
                    ),
                    TextRange::empty(0.into()),
                );
                i32_type.const_zero()
            }
        };
        // **A canceled root is not a success, even when `main` returned.**
        // A cancel that lands after `main`'s last cancellation point -- while
        // a nursery is collecting children it has already stopped, say --
        // lets `main` return normally, so control arrives here rather than on
        // the canceled path above, and `main`'s own value would become the
        // exit status. A supervisor reading it could not tell a signaled
        // shutdown from a clean finish, and `restart: on-failure` never fired.
        // Asked after the value is computed and before it is returned, so the
        // decision sees the same `Int` the program meant to exit with.
        let absorbed_byte = self
            .builder
            .build_call(self.rt.root_absorbed, &[], "root.absorbed")
            .expect("asking whether the root was canceled")
            .try_as_basic_value()
            .basic()
            .expect("khora_root_absorbed answers a byte")
            .into_int_value();
        let absorbed = self
            .builder
            .build_int_compare(
                inkwell::IntPredicate::NE,
                absorbed_byte,
                absorbed_byte.get_type().const_zero(),
                "root.was.canceled",
            )
            .expect("testing the absorbed flag");
        let code = self
            .builder
            .build_select(
                absorbed,
                i32_type.const_int(runtime::CANCELED_EXIT, false),
                code,
                "exit.status",
            )
            .expect("choosing between a shutdown and the program's own answer")
            .into_int_value();
        self.close_root_region();
        let code = self.output_checked(code);
        self.builder.build_return(Some(&code)).expect("returning from main");
    }

    // -----------------------------------------------------------------------
    // Emission
    // -----------------------------------------------------------------------
}
