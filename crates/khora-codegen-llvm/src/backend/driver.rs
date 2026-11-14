//! The build itself: from a source root to an object file.
//!
//! Whole-program, because a generic function is compiled by substituting into
//! its body and so every module's source has to be present at once. There is no
//! separate compilation to be had until D12 says what a compiled artifact even
//! is, and `docs/design/compatibility.md` decided there is no Khora ABI to
//! link one against.

use super::*;

/// Whether anything in the program can start a thread.
///
/// `Fiber::spawn` and `Fibers::spawn` are the two: both reach
/// `khora_fiber_spawn`, the sole runtime entry point that calls
/// `std::thread::spawn`. So the whole question is whether any reachable body
/// so much as *mentions* either, and a false negative here would turn
/// non-atomic reference counts into races.
///
/// Mentions, not calls, and over the whole expression arena rather than a walk
/// from the root. Both are the conservative direction: a `Fiber::spawn` handed
/// around as a value is still a spawn, and an expression a walk would have
/// skipped costs an optimization rather than correctness. The generated `main`
/// tells the runtime what was decided, which turns a wrong answer into an abort
/// at the first spawn instead of a data race.
fn program_can_spawn<'a>(
    mono: &'a khora_types::mono::Instances,
    body_of: impl Fn(&khora_types::mono::Instance) -> Option<&'a khora_hir::body::Body>,
) -> bool {
    mono.instances.iter().any(|(instance, _)| {
        body_of(instance).is_some_and(|body| {
            body.exprs().any(|(_, expr)| {
                matches!(
                    expr,
                    khora_hir::body::Expr::Path(khora_hir::Resolution::TraitItem { owner, name })
                        if (owner == crate::runtime::FIBER_TYPE
                            || owner == crate::runtime::FIBERS_TYPE) && name == "spawn"
                )
            })
        })
    })
}

/// Whether generated code may count references without atomics.
///
/// **The single most dangerous question this compiler answers**, which is why
/// it is a named function with tests rather than an expression inside `build`.
/// Answering yes wrongly is a data race in every reference count in the
/// program: memory corruption, arbitrarily far from its cause, with nothing
/// left to say what happened.
///
/// Three conditions, and each one is a way a second thread gets in.
pub(super) fn counts_non_atomically(
    db: &dyn Db,
    files: &[SourceFile],
    mono: &khora_types::mono::Instances,
    entry_point: Entry,
) -> bool {
    // Tests and benches each get a fiber of their own, and a library's host
    // chooses which of its threads calls in.
    if entry_point != Entry::Main {
        return false;
    }
    // A `main` build that publishes a symbol is a library too, whatever it was
    // built as.
    if program_publishes_a_symbol(db, files) {
        return false;
    }
    // And the original condition: a program that starts a fiber has workers.
    !program_can_spawn(mono, |instance| {
        let home = mono.home(&instance.symbol())?;
        khora_hir::body::bodies(db, home)
            .iter()
            .find(|(n, _)| n == &instance.function)
            .map(|(_, b)| b)
    })
}

/// Whether this program publishes a C symbol anybody could call.
///
/// An `pub extern fn` is one with `is_extern` *and* a body: without a body
/// it is a declaration of somebody else's symbol, which is an import rather
/// than an export. That is the same pair `build` filters exports by, said
/// earlier — here it has to be answered before any body is emitted, because
/// reference counting is chosen before the first `khora_dup` is written.
///
/// Conservative on purpose. It asks whether a symbol is *published*, not
/// whether anything calls it on another thread, because nothing here can know
/// the second and being wrong about it is memory corruption.
fn program_publishes_a_symbol(db: &dyn Db, files: &[SourceFile]) -> bool {
    files.iter().any(|file| {
        let types = khora_types::type_map(db, *file);
        khora_hir::body::bodies(db, *file).iter().any(|(name, body)| {
            body.root.is_some()
                && types.signatures.get(name.as_str()).is_some_and(|s| s.is_extern)
        })
    })
}

pub(super) fn build(
    db: &dyn Db,
    root: SourceRoot,
    out: &Path,
    entry_point: Entry,
    stop: Stop,
    profile: Profile,
    own: Option<&[SourceFile]>,
) -> Result<(), Vec<HirError>> {
    let _whole = crate::timings::Whole::start();

    let files = root.files(db);
    {
        // Resolution and type checking, which salsa has usually already done
        // for a `khora check` in the same process. On a cold build it has not,
        // and this is where that shows.
        let _phase = crate::timings::Phase::start("check");
        let mut diagnostics: Vec<HirError> = Vec::new();
        for file in files {
            diagnostics.extend(khora_types::diagnostics(db, *file).iter().cloned());
        }
        if !diagnostics.is_empty() {
            return Err(diagnostics);
        }
    }

    let machine = target_machine(profile)?;

    // Whole-program: a generic function is compiled by substituting into its
    // body, so every module's source has to be present at once. There is no
    // separate compilation to be had until D12 says what a compiled artifact
    // even is.
    //
    // **Seeded from what this build enters, not from every function.** A build
    // that stops at verification is checking that `std` generates at all, for
    // a target this host may not be able to link for, so it walks everything,
    // and `link_everything` walks everything to link it; one that produces an
    // ordinary artifact emits only what its entry points reach.
    // `khora_types::mono::Roots` says what is a root and why.
    let roots = match (stop, entry_point) {
        (Stop::AtVerification | Stop::EverythingLinked, _) => khora_types::mono::Roots::Every,
        (Stop::AtExecutable, Entry::Main) => khora_types::mono::Roots::Main,
        (Stop::AtExecutable, Entry::Tests) => khora_types::mono::Roots::Tests,
        (Stop::AtExecutable, Entry::Benches) => khora_types::mono::Roots::Benches,
        (Stop::AtExecutable, Entry::Library) => khora_types::mono::Roots::Library,
    };
    let reached;
    let mono = {
        let _phase = crate::timings::Phase::start("monomorphize");
        match roots {
            khora_types::mono::Roots::Every => khora_types::mono::program_instances(db, root),
            khora_types::mono::Roots::Main
            | khora_types::mono::Roots::Tests
            | khora_types::mono::Roots::Benches
            | khora_types::mono::Roots::Library => {
                reached = khora_types::mono::reached_instances_from(db, root, roots, own);
                &reached
            }
        }
    };
    if !mono.errors.is_empty() {
        return Err(mono.errors.clone());
    }

    let _lowering = crate::timings::Phase::start("lower");
    let types = merged_types(db, files);
    let name = files
        .first()
        .and_then(|f| khora_hir::item_map(db, *f).module.as_ref().map(|m| m.to_string()))
        .unwrap_or_else(|| "khora".into());

    let context = Context::create();
    let mut backend = Backend::new(&context, &name, types.clone(), &machine);
    // **Whole-program, and decided once.** Whether a `Step` is a pointer or
    // three registers has to be the same answer in every module, or one would
    // hand the other a shape it cannot read.
    //
    // **On, and `KHORA_UNBOXED=0` turns it off.** The switch stays until the
    // baseline has run with it on somewhere other than Linux: how a small
    // aggregate is passed and returned is a decision the target makes, and
    // `docs/errata.md` 35 is the day that cost when x86-64 Windows disagreed
    // with LLVM about a sixteen-byte one. The widths here come from LLVM's own
    // data layout, which is the right defense and is untested off one machine.
    //
    // Until then it is also what a bisect needs: a miscompile can be put to
    // the representation or to the change that exposed it in one run.
    backend.unboxed = std::rc::Rc::new(if crate::unboxing_enabled() {
        khora_types::unboxed::decide(&types, khora_types::unboxed::Fields::Any)
    } else {
        khora_types::unboxed::Unboxed::default()
    });

    // **Debug info, before anything is emitted.** A `DISubprogram` has to be
    // attached to a function before that function's instructions are built,
    // and the compile unit has to exist before the first subprogram — so this
    // is as early as it can be and still know the entry file's path.
    if profile.debug_info() {
        let entry_path = files.first().map(|f| f.path(db).clone()).unwrap_or_default();
        let triple = machine.get_triple();
        let is_msvc = triple.as_str().to_string_lossy().contains("msvc");
        backend.debug =
            Some(crate::debug::Debug::new(&backend.module, &context, &entry_path, is_msvc));
    }

    register_signatures(&mut backend, db, files, mono)?;
    // Tests each get a fiber of their own, so only a `main` build can be
    // single-threaded.
    //
    // **A library never is.** The host chooses which of its threads calls an
    // exported function and may choose several, so reference counting has to be
    // atomic whether or not this program contains a `Fiber::spawn`.
    // `Entry::Library` failing the comparison below is what makes that true.
    //
    // **And a `main` build that publishes a symbol is a library too.**
    // `emit_c_exports` runs for every entry point, so a program with a
    // `pub extern fn` hands its address to whatever it is linked against, and a
    // C library taking a callback calls it on whichever thread it likes. The
    // spawn check alone answers "single-threaded" for that program and emits
    // non-atomic counting for a function a foreign thread can enter.
    //
    // Getting either wrong is a data race in a refcount, observable only as
    // corruption long afterwards, which is why both are conditions here rather
    // than notes somewhere.
    backend.single_threaded = counts_non_atomically(db, files, mono, entry_point);
    // A single-threaded program has one fiber, so there is nothing to check.
    backend.check_owners = profile == Profile::Debug && !backend.single_threaded;
    // The local path is for a program with threads: one without has a plain
    // count on every object already.
    backend.local_counts = !backend.single_threaded && crate::local_counts_for_this_build();

    // **Which functions carry a cancellation tag**, decided before anything is
    // declared, because the answer is each function's machine type. A caller
    // and a callee that disagree about it is a miscompile, so this is the one
    // place it is decided. Not part of the build cache's key separately: it is
    // a function of the program, which the key already is.
    let can_stop = super::can_stop::analyze(db, files, mono);
    backend.untagged = can_stop.keeps_a_plain_return();
    backend.lambdas_poll_in = can_stop.calls_through_values();
    backend.poll_at_entry = can_stop.cyclic.union(&backend.lambdas_poll_in).cloned().collect();
    // **`std::core::acquire` is entered without a poll.** It is handed a
    // resource that already exists and registers its release, and a stop at
    // its entry unwound with the release registered nowhere: for a `Ptr` or
    // an `Int` handle there is nothing a frame could release in its place,
    // so the file or socket was lost for good. The poll this removes is the
    // one every function that calls through a function value gets, there to
    // break a cycle the call graph cannot see. `acquire` calls no named
    // function, so it is in no named cycle, and that is checked rather than
    // assumed. A `Scope` handler whose `defer` calls `acquire` again is still
    // stopped: only the outermost `acquire` on a fiber holds the handler's
    // poll, and a force is never held (`khora_acquire_begin`).
    for (instance, _) in &mono.instances {
        let symbol = instance.symbol();
        if is_std_acquire(instance) && !can_stop.cyclic.contains(&symbol) {
            backend.poll_at_entry.remove(&symbol);
            backend.acquire_holds.insert(symbol);
        }
    }

    // Declare every definition before lowering any of them: a call site does
    // not know whether its callee has been emitted yet, and mutual recursion
    // means no ordering exists that would make it know.
    for (instance, _) in &mono.instances {
        backend.declare_definition(&instance.symbol());
    }

    let body_of = |instance: &khora_types::mono::Instance| {
        let home = mono.home(&instance.symbol())?;
        khora_hir::body::bodies(db, home)
            .iter()
            .find(|(n, _)| n == &instance.function)
            .map(|(_, b)| b)
    };

    for (instance, instance_types) in &mono.instances {
        let Some(body) = body_of(instance) else { continue };
        declare_closures(&mut backend, &instance.symbol(), body, instance_types);
    }

    // Which methods the program writes in Khora, so the reference-counting
    // planner does not take the borrow table's word about one of them. A body
    // owns its parameters and releases them, and telling its caller to lend one
    // instead is a use after free — `khora_perceus::Defined`.
    let body_names: Vec<String> = files
        .iter()
        .flat_map(|f| khora_hir::body::bodies(db, *f).iter().map(|(n, _)| n.clone()))
        .collect();
    let defined = khora_perceus::Defined::from_body_names(body_names.iter().map(String::as_str));
    // Before any body is lowered: whether a failure can travel in its
    // `Raised` box decides the code every handler gets.
    let emitted: Vec<&khora_hir::body::Body> =
        mono.instances.iter().filter_map(|(instance, _)| body_of(instance)).collect();
    backend.find_noted(&emitted);
    for (instance, instance_types) in &mono.instances {
        let Some(body) = body_of(instance) else { continue };
        // Planned per *specialization*: `A` is unboxed in the generic body and
        // a counted pointer at `A = List<Int>`, so one plan for both is wrong
        // for whichever it was not made for.
        let symbol = instance.symbol();
        let stops = |site| can_stop_at(&backend, mono, &symbol, body, instance_types, site);
        let plan = khora_perceus::plan(
            body,
            instance_types,
            &defined,
            &backend.unboxed,
            &stops,
            backend.poll_at_entry.contains(&symbol),
        );
        backend.source = source_of(db, mono, &instance.symbol());
        enter_debug_scope(db, &mut backend, mono, instance, body, &instance.symbol(), None);
        crate::lower::emit_function(
            &mut backend,
            &instance.symbol(),
            body,
            Some(&plan),
            instance_types,
            mono,
        );
        backend.end_debug_scope();
    }

    // Lifted lambda bodies come after the functions that build them, because
    // the closure sites are discovered while walking those bodies.
    for site in backend.closure_sites() {
        let Some((owner, owner_types)) =
            mono.instances.iter().find(|(i, _)| i.symbol() == site.owner)
        else {
            continue;
        };
        let Some(body) = body_of(owner) else { continue };
        // A lambda's sites are the enclosing function's: it is lowered with
        // that function's `owner`, so `mono.callee` is asked the same way.
        let owner_symbol = owner.symbol();
        let stops = |at| can_stop_at(&backend, mono, &owner_symbol, body, owner_types, at);
        // The owner's entry poll is not the lambda's, and a lambda's own
        // parameters are released by `emit_closure`, not by this plan.
        let plan = khora_perceus::plan(
            body,
            owner_types,
            &defined,
            &backend.unboxed,
            &stops,
            backend.poll_at_entry.contains(&owner_symbol),
        );
        // A lifted lambda belongs to the file its enclosing function came
        // from, and reads in a backtrace under the name of that function —
        // there is nothing else to call it, and a bare symbol would be worse.
        // Its *own* symbol and its own position, though: the lambda is a
        // separate function and gets a separate subprogram.
        enter_debug_scope(
            db,
            &mut backend,
            mono,
            owner,
            body,
            &site.symbol,
            Some(body.range(site.expr)),
        );
        backend.source = source_of(db, mono, &owner.symbol());
        crate::lower::emit_closure(&mut backend, &site, body, Some(&plan), owner_types, mono);
        backend.end_debug_scope();
    }

    // **The published C symbols, after every body exists.** A wrapper calls a
    // definition, so nothing may be emitted before the thing it forwards to.
    //
    // **On the plugin target, only the package being built publishes.** A
    // plugin's exports are the entry points its host calls and the forging
    // rule exempts; a dependency's `pub extern fn` is code the plugin calls,
    // and published it would be a host entry point the plugin's author never
    // wrote, which a dependency update could add in silence. It still links
    // and runs: only the C symbol is withheld.
    let plugin = khora_db::is_plugin_target();
    let exports: Vec<(String, String)> = mono
        .instances
        .iter()
        .filter(|(instance, _)| {
            backend.signature_of(&instance.symbol()).is_some_and(|s| s.is_extern)
                && body_of(instance).is_some_and(|b| b.root.is_some())
                && (!plugin
                    || mono
                        .home(&instance.symbol())
                        .is_some_and(|home| khora_types::may_construct_capabilities(db, home)))
        })
        .map(|(instance, _)| (instance.function.clone(), instance.symbol()))
        .collect();
    if entry_point == Entry::Library && exports.is_empty() {
        backend.error(
            "a library has no `pub extern fn`, so nothing could call it. Mark \
             the functions that are its C interface `pub extern fn`, with a body",
            text_size::TextRange::empty(0.into()),
        );
    }
    backend.emit_c_exports(&exports);
    if entry_point == Entry::Library && stop == Stop::AtExecutable {
        write_the_header(&backend, out, &exports);
    }

    // A function with no Khora body taken as a value gets a forwarder, found
    // while lowering the bodies and closures above, and lowered here as one
    // more body -- before the error routines, which have to know every error
    // id a body can raise, and a forwarder's call can raise.
    backend.emit_pending_forwarders(&defined);

    // After every body and every lifted closure, because lowering is what
    // assigns error ids and the last one compiled may add another.
    backend.emit_error_releaser();
    backend.emit_error_taker();

    match entry_point {
        Entry::Main => {
            // **Every one of them, not the first.** `find` picked whichever
            // module happened to come first and said nothing about the others,
            // so a package with a `main` in two modules compiled clean, ran one
            // of them, and gave no hint the other existed. `khora run
            // some/file.kh` inside such a package is where it bites: the file
            // is built, the package's `main` runs, and the two are not the
            // same program.
            let mains: Vec<&khora_types::mono::Instance> =
                mono.instances.iter().map(|(i, _)| i).filter(|i| i.function == "main").collect();
            if mains.len() > 1 {
                let named: Vec<String> = mains.iter().map(|i| i.module.to_string()).collect();
                backend.error(
                    format!(
                        "`main` is declared in more than one module here ({}), so which of \
                         them runs would be an accident. A package's program is \
                         `src/main.kh`, and each of its others is one file in `src/bin/`",
                        named.join(", ")
                    ),
                    TextRange::empty(0.into()),
                );
            }
            backend.emit_c_main(mains.first().map(|i| i.symbol()).as_deref());
        }
        // Nothing to emit. The exported symbols *are* the entry points, and
        // `emit_c_exports` has already written them.
        Entry::Library => {}
        Entry::Tests | Entry::Benches => {
            // In written order, per file, which is the order a reader expects
            // a report in even though the test runs themselves overlap.
            let wanted = match entry_point {
                Entry::Benches => khora_hir::TestKind::Bench,
                _ => khora_hir::TestKind::Test,
            };
            let mut blocks: Vec<(String, String)> = Vec::new();
            // Only the blocks `own` was written in, when there is an `own`:
            // see `compile_tests_of`. The walk above was seeded from the
            // same files, so a block outside them has no instance anyway;
            // skipping it here says so rather than relying on the lookup.
            for file in files.iter().filter(|f| own.is_none_or(|own| own.contains(f))) {
                let items = khora_hir::item_map(db, *file);
                for test in &items.tests {
                    if test.kind != wanted {
                        continue;
                    }
                    // **Matched on the module as well as the key.** Keys are
                    // numbered per file (`#test$0`, `#test$1`), so the nth
                    // block of one file and the nth of another share one, and
                    // a search by key alone returned whichever was
                    // monomorphized first. Two files of `bench` blocks then
                    // reported real measurements under the wrong names --
                    // a `Dict` ladder that appeared to get *faster* as it grew,
                    // with nothing in the output to suggest a mix-up.
                    // `Instance::module` is documented as part of a function's
                    // identity; this is what it is for.
                    let Some((instance, _)) = mono.instances.iter().find(|(i, _)| {
                        i.function == test.key && Some(&i.module) == items.module.as_ref()
                    }) else {
                        continue;
                    };
                    blocks.push((instance.symbol(), test.name.clone()));
                }
            }
            match entry_point {
                Entry::Benches => backend.emit_bench_main(&blocks),
                _ => backend.emit_test_main(&blocks),
            }
        }
    }
    backend.emit_pending_thunks();
    backend.emit_pending_drop_glue();
    // **The failure routines last, and to a fixed point.** A `Raised`'s glue
    // calls the releaser, and its first use may be glue emitted just above,
    // after the releaser's first chance; `describe` asks for the copier,
    // which asks for the taker. Each of these is emitted once, when first
    // found empty, so going round until nothing new is asked for leaves no
    // declaration without a body -- which the linker reported as an
    // undefined `khora.release_error`.
    loop {
        let before = backend.failure_routines_asked();
        backend.emit_raised_fns();
        backend.emit_error_releaser();
        backend.emit_error_taker();
        backend.emit_pending_drop_glue();
        if backend.failure_routines_asked() == before {
            break;
        }
    }
    drop(_lowering);

    // `khora-rt`'s output goes through this on wasm; see `backend::plugin`.
    if khora_db::code_triple().is_some_and(|t| t.contains("wasm")) {
        backend.emit_wasm_out(khora_db::is_plugin_target());
    }

    if !backend.errors.is_empty() {
        return Err(backend.errors);
    }
    // **Before `finish`**, which verifies. The verifier reads debug metadata,
    // and unresolved temporaries are exactly what it objects to.
    if let Some(debug) = backend.debug.as_ref() {
        debug.finalize();
    }
    backend.finish(&machine, out, stop, entry_point == Entry::Library, profile)
}

/// Whether a cancellation can leave the frame of `owner` at `site`: the
/// question [`khora_perceus::plan`] asks of every call, operator and `${..}`.
///
/// **What this prevents: a leak on every cancel, from a plan and a lowering
/// that disagree about where the frame can leave.** So it asks what
/// `lower/calls.rs`, `lower/operators.rs` and `Expr::Shown`'s lowering will
/// do with the same site. A call to a Khora body leaves only if that body is
/// tagged or can raise, which is where Stage C's saving comes from: a callee
/// [`super::can_stop`] pruned does not make its caller's bindings pay.
/// Everything else -- an intrinsic, a foreign call, a call through a function
/// value, a shape not recognized here -- is answered yes. That over-reports
/// (`print` cannot stop), and over-reporting costs one release of a null slot.
fn can_stop_at(
    backend: &Backend<'_>,
    mono: &khora_types::mono::Instances,
    owner: &str,
    body: &khora_hir::body::Body,
    types: &khora_types::BodyTypes,
    site: khora_hir::body::ExprId,
) -> bool {
    use khora_hir::body::Expr;
    use khora_hir::Resolution;
    let leaves_from = |symbol: &str| {
        !backend.is_defined(symbol)
            || backend.is_tagged(symbol)
            || backend.signature_of(symbol).is_some_and(|s| khora_types::foreign::can_raise(&s))
    };
    match body.expr(site) {
        Expr::Call { callee, .. } => match body.expr(*callee) {
            Expr::Path(Resolution::Variant { .. }) => false,
            // `call`'s own resolution: the specialization, or the name.
            Expr::Path(Resolution::Item { name, .. }) => {
                leaves_from(&mono.callee(owner, *callee).unwrap_or_else(|| name.clone()))
            }
            Expr::Path(Resolution::TraitItem { .. }) | Expr::Field { .. } => {
                mono.callee(owner, *callee).is_none_or(|symbol| leaves_from(&symbol))
            }
            _ => true,
        },
        // An operator that dispatches is a call. One that does not is an
        // instruction, which leaves only if it traps: checked integer
        // arithmetic, whose trap a `contain` takes out of the frame.
        Expr::Binary { op, lhs, .. } => match mono.callee(owner, site) {
            Some(symbol) => leaves_from(&symbol),
            None => {
                use khora_hir::body::BinOp;
                matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem)
                    && matches!(types.of(*lhs), khora_types::Type::Int | khora_types::Type::Fixed(_))
            }
        },
        // Lowered as the value alone when nothing was resolved.
        Expr::Shown(_) | Expr::Walked(_) => {
            mono.callee(owner, site).is_some_and(|symbol| leaves_from(&symbol))
        }
        _ => true,
    }
}

/// Whether `instance` is a specialization of `std::core::acquire`, the one
/// function entered without a poll whatever it calls (see where the entry
/// polls are decided).
///
/// **By home, never by name alone**: a program's own `acquire` is an
/// ordinary function and polls like one.
fn is_std_acquire(instance: &khora_types::mono::Instance) -> bool {
    let home = instance.module.segments();
    instance.function == "acquire" && home.len() == 2 && home[0] == "std" && home[1] == "core"
}

/// The text of the file a symbol's body came from.
///
/// Empty when it cannot be found, which every reader of it treats as "no
/// position" rather than as an error: a missing line is a less useful message,
/// and a failed build over one would be a worse trade.
fn source_of(db: &dyn Db, mono: &khora_types::mono::Instances, symbol: &str) -> String {
    mono.home(symbol).map(|home| home.text(db).to_string()).unwrap_or_default()
}

/// Opens the debug scope for one emitted function.
///
/// The file is the *home* of the instance rather than the file being compiled:
/// a build is whole-program, so a specialization of `List::map` belongs to
/// `std/list.kh` however deep in an application it was reached from, and a
/// backtrace that walks out of user code into `std` should say so.
fn enter_debug_scope(
    db: &dyn Db,
    backend: &mut Backend<'_>,
    mono: &khora_types::mono::Instances,
    instance: &khora_types::mono::Instance,
    body: &khora_hir::body::Body,
    // **The symbol being emitted, which is not always the instance's.** A
    // lifted lambda takes its file and its display name from the function it
    // was written inside, and everything else from itself. Passing the owner's
    // symbol here attached a *second* `DISubprogram` to the owner's function,
    // silently replacing the one it already had, and every instruction in the
    // lambda then pointed at a scope belonging to a function it was not in.
    symbol: &str,
    at: Option<TextRange>,
) {
    if backend.debug.is_none() {
        return;
    }
    // Cleared on the way *in* as well as on the way out. Entering is the
    // reliable half — a `continue` in either emit loop skips the exit, and a
    // stale location surviving that is a failed build.
    backend.end_debug_scope();
    let Some(home) = mono.home(&instance.symbol()) else { return };
    // The body's first expression, which is inside the function and is the
    // best position available: a `Body` records where its expressions are and
    // not where its `fn` keyword was.
    let at = match at.or_else(|| body.root.map(|root| body.range(root))) {
        Some(at) => at,
        None => return,
    };
    let path = home.path(db).to_string_lossy().into_owned();
    let text = home.text(db).to_string();
    let Some(function) = backend.definition(symbol) else { return };
    if let Some(debug) = backend.debug.as_mut() {
        debug.enter(function, &instance.function, symbol, &path, &text, at);
    }
}

/// Writes the C header beside the library.
///
/// A failure here is reported and does not stop the build: the library itself
/// is the artifact, and a caller who cannot write a header next to it has a
/// directory problem rather than a compilation one — but saying nothing would
/// leave them with a library and no prototypes and no reason why.
fn write_the_header(backend: &Backend<'_>, out: &Path, exports: &[(String, String)]) {
    let named: Vec<(String, khora_types::Signature)> = exports
        .iter()
        .filter_map(|(name, symbol)| Some((name.clone(), backend.signature_of(symbol)?)))
        .collect();
    let stem = out.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let path = out.with_extension("h");
    if let Err(e) = std::fs::write(&path, crate::backend::header::render(&stem, &named)) {
        eprintln!("khora: the library was built but its header was not: {}: {e}", path.display());
    }
}

/// Gives the backend every signature it compiles a call against: each
/// specialization's under its mangled symbol, and each `extern fn`'s under the
/// C symbol it names.
///
/// **What this prevents: a call compiled against a namesake's signature.**
/// Both maps are keyed by something that names one declaration. The
/// alternative, a merged map keyed by bare name across the program, let the
/// first file in path order win, so a program's own `bind` or `close` was
/// read for std's call to C's (see [`Backend::call_signature`]). No
/// bare-name map is built at all; a name in neither map has no signature.
///
/// A specialization's signature comes from its home file's own type map,
/// because that file is the one whose scope its names were resolved in.
///
/// The `extern fn`s are kept apart from the instances because they never
/// shared a namespace: a Khora `close` is emitted `kh$std$fs$close`, and
/// POSIX's `close` is looked up by the linker.
fn register_signatures(
    backend: &mut Backend<'_>,
    db: &dyn Db,
    files: &[SourceFile],
    mono: &khora_types::mono::Instances,
) -> Result<(), Vec<HirError>> {
    for file in files {
        for (symbol, signature) in &khora_types::type_map(db, *file).signatures {
            if signature.is_extern {
                backend.register_foreign(symbol, signature.clone());
            }
        }
    }

    // **Whole-program, because a generic body is specialized at types its own
    // module never saw.** `Mapped<I, B>`'s `next` lives in `std::core` and is
    // compiled at an iterator the application declared; resolving `I::Item` and
    // `I::Effects` needs that application's impl, which `std::core`'s own map
    // does not contain. Same argument as `mono`'s merged `Traits`.
    let assoc: Vec<khora_types::unify::AssocBinding> = files
        .iter()
        .flat_map(|f| khora_types::type_map(db, *f).traits.assoc_bindings())
        .collect();

    for (instance, _) in &mono.instances {
        let symbol = instance.symbol();
        // The walk records a home for every instance before it records the
        // instance, so a missing one is a broken invariant, not a program
        // to compile against some other file's signature of the same name.
        let Some(home) = mono.home(&symbol) else {
            return Err(vec![backend_error(format!(
                "`{symbol}` was specialized with no file recorded as its home, \
                 which is a compiler bug"
            ))]);
        };
        if let Some(signature) =
            specialized_signature(khora_types::type_map(db, home), instance, &assoc)
        {
            backend.register_instance(&symbol, signature);
        }
    }
    Ok(())
}

/// One view of every type in the program.
///
/// **Not its signatures.** Keyed by bare name, two modules' functions of one
/// name collapse to whichever file comes first, and every reader of such a
/// map has been a namesake bug waiting for a program to name a function
/// `bind`. [`register_signatures`] keys them by what they name instead, so
/// `signatures` here is empty, and stays that way for nobody to read.
///
/// Each file's own map already carries what it imported, so the union repeats
/// itself. Variants are deduplicated by type and case because a *tag is an
/// index into its type's variant list* — counting `Option::Some` twice would
/// renumber `None`.
fn merged_types(db: &dyn Db, files: &[SourceFile]) -> TypeMap {
    let mut out = TypeMap::default();
    for file in files {
        let map = khora_types::type_map(db, *file);
        for variant in &map.variants {
            // Keyed by the *declaration*, not by the spelling. Deduplicating on
            // `(type_name, name)` alone kept whichever module was merged first
            // and silently dropped the other, so a program with two `Point`s
            // compiled one of them twice. Errata 46.
            if !out.variants.iter().any(|v| {
                v.type_name == variant.type_name
                    && v.name == variant.name
                    && v.home == variant.home
            }) {
                out.variants.push(variant.clone());
            }
        }
        for (name, generics) in &map.adts {
            out.adts.entry(name.clone()).or_insert_with(|| generics.clone());
        }
        // **First file wins in `adts`, which is why `adts_in` exists.** Two
        // modules declaring the same type name have one entry between them
        // there; keyed by module as well, they each keep their own.
        for (key, generics) in &map.adts_in {
            out.adts_in.entry(key.clone()).or_insert_with(|| generics.clone());
        }
        for (name, kind) in &map.kinds {
            out.kinds.entry(name.clone()).or_insert_with(|| kind.clone());
        }
        for (name, def) in &map.traits.traits {
            out.traits.traits.entry(name.clone()).or_insert_with(|| def.clone());
        }
        for imp in &map.traits.impls {
            // By the *type*, not by its name. Two modules may each declare an
            // `Entry`, and deduplicating on the name kept one impl and dropped
            // the other -- so the call that needed the dropped one resolved to
            // the trait's bodyless method. Errata 62, and the same shape as
            // the variant rule above it.
            //
            // And by the trait's arguments, for the same reason on the other
            // side: `Convert<String>` and `Convert<Bool>` for one type are two
            // impls, and merging them by the trait's name kept one.
            if !out
                .traits
                .impls
                .iter()
                .any(|o| o.trait_key == imp.trait_key && o.target() == imp.target())
            {
                out.traits.impls.push(imp.clone());
            }
        }
        for own in &map.traits.inherent {
            if !out.traits.inherent.iter().any(|o| o.head == own.head && o.methods == own.methods) {
                out.traits.inherent.push(own.clone());
            }
        }
    }
    out
}

/// Declares the lifted function for every lambda in one emitted body.
///
/// One pass per *specialization*, not per source function: a lambda inside a
/// generic function captures different types in each instantiation, so each
/// needs a function of its own.
fn declare_closures(
    backend: &mut Backend<'_>,
    symbol: &str,
    body: &khora_hir::body::Body,
    types: &khora_types::BodyTypes,
) {
    for (id, expr) in body.exprs() {
        let khora_hir::body::Expr::Lambda { captures, .. } = expr else { continue };
        let shape = types.of(id).clone();
        let Type::Fn { params, ret, .. } = &shape else { continue };

        // The names the body mentions, and then the capabilities it uses
        // without mentioning. A `with` block lowers to a block of `let`s, so a
        // capability is an ordinary binding — but `report(n)` needs `ledger`
        // without writing it down, and the capture scan in lowering watches
        // names. Reading the checker's answer rather than re-deriving it here
        // is what keeps the two from disagreeing.
        let implicit = types.implicit_captures(id);
        let captured: Vec<(khora_hir::body::LocalId, Type)> = captures
            .iter()
            .chain(implicit.iter().filter(|l| !captures.contains(l)))
            .map(|l| (*l, types.local(*l).clone()))
            .collect();
        // An unsolved variable here means nothing ever pinned the type down —
        // `let f = fn x => x;` with `f` unused. That is an ambiguity in the
        // program, not a limit of the backend, and saying which it is decides
        // whether the reader looks for a missing annotation or a missing
        // feature.
        let unsolved = params
            .iter()
            .chain(std::iter::once(&**ret))
            .any(|t| matches!(t, Type::Var(_)));
        if backend.declare_closure(symbol, id, shape.clone(), captured).is_none() {
            backend.error(
                if unsolved {
                    "the type of this closure was never pinned down; use it somewhere that \
                     decides its argument and result types"
                        .to_string()
                } else {
                    "this closure has a parameter or result the backend cannot represent yet"
                        .to_string()
                },
                body.range(id),
            );
        }
    }
}

/// A signature with the instance's type arguments substituted in.
///
/// This is what makes a specialization compilable: the declared signature still
/// mentions rigid parameters, which have no machine representation.
fn specialized_signature(
    types: &TypeMap,
    instance: &khora_types::mono::Instance,
    assoc: &[khora_types::unify::AssocBinding],
) -> Option<Signature> {
    let signature = types.signatures.get(&instance.function)?;
    if instance.args.is_empty() {
        return Some(signature.clone());
    }
    let mapping: HashMap<&str, Type> = signature
        .generics
        .iter()
        .zip(&instance.args)
        .map(|(g, a)| (g.as_str(), a.clone()))
        .collect();
    // **And projections resolved.** Substituting `Self := Two` turns
    // `Self::Item` into `Two::Item` and stops; the impl is what says it is
    // `Int`. A default method that mentions an associated type in its
    // signature -- which every `Iterator` combinator does -- otherwise reaches
    // here as a type the backend cannot lay out.
    let settle = |t: &Type| {
        khora_types::unify::normalize_projections(
            &khora_types::unify::substitute(t, &mapping),
            assoc,
        )
    };
    Some(Signature {
        // A specialization of a Khora body, so never foreign: a generic
        // `extern` has no single machine signature and is refused before this.
        is_extern: false,
        // Both rows survive to here, and both are substituted: the capability
        // row says how many extra parameters the function takes and the error
        // row whether it returns a tagged value, and a `with 'r` clause knows
        // neither until `'r` does. Copying them unsubstituted made a
        // row-polymorphic function look like it needed nothing.
        requires: settle(&signature.requires),
        raises: settle(&signature.raises),
        generics: Vec::new(),
        // A specialized signature has no parameters left, so it can carry no
        // bounds either: whatever they required was settled before this ran.
        bounds: Vec::new(),
        params: signature.params.iter().map(&settle).collect(),
        ret: settle(&signature.ret),
        names: signature.names.clone(),
    })
}

/// The machine every module is generated for.
///
/// Built before the module rather than after it, because the module's data
/// layout comes from here and **the layout has to be in place before a single
/// instruction is built**. inkwell records each load's and store's alignment at
/// the moment it is created, from whatever layout the module has then; a module
/// with no layout yet reports `i64` as 4-byte aligned, and setting the real one
/// afterwards does not go back and fix the instructions. The result still runs
/// on x86, which is exactly what makes it easy to ship.
fn target_machine(profile: Profile) -> Result<TargetMachine, Vec<HirError>> {
    // **Every target inkwell was built with, not just this machine's.**
    // `initialize_native` is enough to compile for the host and nothing else,
    // which is what `docs/design/targets.md` recorded as the reason there was
    // no `--target` at all: there was nowhere for it to point. Initializing
    // the set costs a handful of registrations and is what makes a triple mean
    // something.
    Target::initialize_all(&InitializationConfig::default());

    // The host's triple unless `KHORA_TARGET` names another. Both halves of a
    // cross build move together — `khora_db::host_target` reads the same
    // variable to pick which `std` files are compiled — so a build cannot
    // generate for one platform while reading another's bindings.
    // The plugin target's code is `wasm32-unknown-unknown`'s; only its `std`
    // files and its link differ, so LLVM is given the triple it knows.
    let triple = match khora_db::code_triple() {
        Some(named) => TargetTriple::create(&named),
        None => TargetMachine::get_default_triple(),
    };
    let target = Target::from_triple(&triple).map_err(|e| {
        vec![backend_error(format!(
            "resolving target {}: {e}. This build can emit for the targets \
             `crates/khora-codegen-llvm/Cargo.toml` enables on inkwell",
            triple.as_str().to_string_lossy()
        ))]
    })?;
    target
        .create_target_machine(
            &triple,
            CPU,
            FEATURES,
            // Instruction selection, which is a different dial from the IR
            // pipeline above it. `Default` is `-O2`'s, and it is what every
            // build has always used — a debug build that dropped to `None`
            // would be slower than the one everything here is calibrated
            // against, for a readability the IR already provides by not having
            // been optimized.
            match profile {
                Profile::Debug => OptimizationLevel::Default,
                Profile::Release => OptimizationLevel::Aggressive,
            },
            // **`PIC`, not `Default`.** `Default` means the target's
            // traditional model, which on x86-64 Linux is absolute addressing
            // -- and every mainstream distribution now builds executables as
            // position-independent, so the link fails with
            //
            //     relocation R_X86_64_32 against `.rodata.str1.1` can not be
            //     used when making a PIE object; recompile with -fPIE
            //
            // naming a flag that means nothing here, because nothing was
            // compiled with a C compiler. Windows and macOS already produce
            // position-independent code whatever this says, so asking for it
            // everywhere costs nothing and removes a per-platform branch.
            RelocMode::PIC,
            CodeModel::Default,
        )
        .ok_or_else(|| vec![backend_error("creating the target machine")])
}

/// The key the shared closure `drop_fields` is cached under. Not a legal Khora
/// type name, so it can never collide with an ADT's.
pub(super) const CLOSURE_GLUE: &str = "$closure";

#[cfg(test)]
mod tests {
    use super::*;
    use khora_db::KhoraDatabase;

    /// The decision, for one program.
    fn non_atomic(entry_point: Entry, sources: &[&str]) -> bool {
        let db = KhoraDatabase::new();
        let files: Vec<SourceFile> = sources
            .iter()
            .enumerate()
            .map(|(i, text)| SourceFile::new(&db, format!("m{i}.kh").into(), (*text).to_string()))
            .collect();
        let root = SourceRoot::new(&db, files.clone());
        let mono = khora_types::mono::program_instances(&db, root);
        assert!(mono.errors.is_empty(), "the fixture should compile: {:?}", mono.errors);
        counts_non_atomically(&db, &files, mono, entry_point)
    }

    const PLAIN: &str = "module main;\nfn main() -> Int { 0 }\n";

    /// The case the optimization exists for.
    #[test]
    fn a_main_that_neither_spawns_nor_publishes_may_count_without_atomics() {
        assert!(non_atomic(Entry::Main, &[PLAIN]));
    }

    #[test]
    fn a_main_that_spawns_may_not() {
        let source = "module main;
pub type Fiber<A, 'r>;
impl<A, 'r> Fiber<A, 'r> { fn spawn(body: () -> A raises 'r) -> Fiber<A, 'r>; fn join(self) -> A raises 'r; }
fn work() -> () { }
fn main() -> Int { Fiber::join(Fiber::spawn(fn () => work())); 0 }
";
        assert!(!non_atomic(Entry::Main, &[source]));
    }

    /// **The audit finding.** `emit_c_exports` runs for every entry point, so a
    /// `main` build with an `pub extern fn` hands its address to whatever it
    /// is linked against — and a C library that takes a callback calls it on
    /// whichever thread it likes. Such a program never writes `Fiber::spawn`,
    /// so the spawn check alone called it single-threaded and emitted
    /// non-atomic counting for a function a foreign thread can enter.
    #[test]
    fn a_main_that_publishes_a_symbol_may_not() {
        let source = "module main;
pub extern fn price(n: Int) -> Int { n * 2 }
fn main() -> Int { 0 }
";
        assert!(
            !non_atomic(Entry::Main, &[source]),
            "an exported symbol can be called from a thread this program never made"
        );
    }

    /// An `extern fn` *without* a body is an import — somebody else's symbol,
    /// which nothing can call back into. Distinguishing the two is the whole of
    /// what `pub extern fn` means, and treating every `extern` as published
    /// would give up the optimization for every program that reads a file.
    #[test]
    fn declaring_a_foreign_symbol_is_not_publishing_one() {
        let source = "module main;
extern fn getpid() -> Int;
fn main() -> Int { getpid(); 0 }
";
        assert!(non_atomic(Entry::Main, &[source]));
    }

    /// A published symbol anywhere in the program counts, not only in the file
    /// that happens to hold `main`.
    #[test]
    fn a_symbol_published_by_another_module_counts() {
        let library = "module lib;\npub extern fn price(n: Int) -> Int { n * 2 }\n";
        let main = "module main;\nfn main() -> Int { 0 }\n";
        assert!(!non_atomic(Entry::Main, &[library, main]));
    }

    #[test]
    fn a_library_never_counts_without_atomics() {
        let source = "module main;
pub extern fn price(n: Int) -> Int { n * 2 }
";
        assert!(!non_atomic(Entry::Library, &[source]));
    }

    #[test]
    fn tests_and_benches_never_do_either() {
        assert!(!non_atomic(Entry::Tests, &[PLAIN]));
        assert!(!non_atomic(Entry::Benches, &[PLAIN]));
    }

    /// **A bare name has no signature.** A program's own `bind` and libc's
    /// `bind`, in two modules: the backend is given signatures the way
    /// `build` gives them, and asked by the name both share. A map keyed by
    /// bare name across the program answered with whichever file came first
    /// -- here the Khora one, for a call std means to send to C.
    #[test]
    fn a_bare_name_two_modules_share_has_no_signature() {
        let db = KhoraDatabase::new();
        let sources = [
            "module main;\nimport net::{listen};\nfn bind() -> Int { 7 }\nfn main() -> Int { bind() + listen() }\n",
            "module net;\nextern fn bind(handle: Int) -> Int;\npub fn listen() -> Int { bind(3) }\n",
        ];
        let files: Vec<SourceFile> = sources
            .iter()
            .enumerate()
            .map(|(i, text)| SourceFile::new(&db, format!("m{i}.kh").into(), (*text).to_string()))
            .collect();
        let root = SourceRoot::new(&db, files.clone());
        let mono = khora_types::mono::program_instances(&db, root);
        assert!(mono.errors.is_empty(), "the fixture should compile: {:?}", mono.errors);

        let machine = target_machine(Profile::Debug).expect("a host target");
        let context = Context::create();
        let mut backend = Backend::new(&context, "t", merged_types(&db, &files), &machine);
        register_signatures(&mut backend, &db, &files, mono).expect("every instance has a home");

        assert_eq!(backend.signature_of("bind"), None, "a bare name must not find a namesake");
        let khora = backend.signature_of("main$bind").expect("the Khora `bind`, by its symbol");
        assert!(!khora.is_extern);
        let c = backend.foreign_signature_of("bind").expect("C's `bind`, by the symbol it names");
        assert!(c.is_extern);
        assert_eq!(c.params, vec![khora_types::Type::Int]);
    }

    /// An instance with no recorded home is a broken invariant of the
    /// specialization walk, refused by name rather than compiled against
    /// whatever another file declares under the same name.
    #[test]
    fn an_instance_with_no_home_is_a_compiler_bug() {
        let db = KhoraDatabase::new();
        let file = SourceFile::new(&db, "m0.kh".into(), PLAIN.to_string());
        let files = vec![file];
        let mut mono = khora_types::mono::program_instances(&db, SourceRoot::new(&db, files.clone())).clone();
        assert!(!mono.instances.is_empty(), "`main` is an instance");
        mono.home.clear();

        let machine = target_machine(Profile::Debug).expect("a host target");
        let context = Context::create();
        let mut backend = Backend::new(&context, "t", merged_types(&db, &files), &machine);
        let errors = register_signatures(&mut backend, &db, &files, &mono).expect_err("no home");
        assert!(
            errors.iter().any(|e| e.message.contains("no file recorded as its home, which is a compiler bug")),
            "{errors:?}"
        );
    }
}
