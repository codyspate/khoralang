# Production Release Readiness

This document is the release gate for the first public Khora release.

It is intentionally stricter than “the compiler works” or “trusted developers can try it.” A public release means a developer with no prior knowledge of the project can discover Khora, understand why it exists, install a supported build, write and debug a nontrivial program, use the core production facilities, deploy it on a supported target, and report a problem without requiring direct help from the language's author.

The first public release may still be `0.x`. It does not need a mature package ecosystem, 1.0 stability, or proven Fortune 100 adoption. It does need an honest, coherent, supportable product boundary.

A section is complete only when its behavior is implemented, documented, tested, and exercised through the public surface. A roadmap heading that says “done” does not override a known semantic gap listed here.

---

## Current state

Scored against the tree, item by item, against what is in the repository rather
than against the roadmap's account of itself. **218 of 223**, counted from the
checkboxes below rather than from the summary table, whose per-section rows are
maintained by hand and have drifted from them. Four moved with the
release-candidate agent trials — the external-validation items in §19, which
went from nothing to four of five on eleven trials that found five defects
between them. Five moved with `v0.1.0` -- the tag itself, the
scoring pass against it, and the three documentation-versioning items the
release turned from theory into something a reader can open. The sixth and seventh are
resource cleanup under cancellation, now proved for all four kinds rather than
two, and database failure under network loss -- which was scored by writing the
missing tests, and they found erratum 80. The eighth and ninth are the two
fiber-migration items, settled by running the scheduler backend and checking
what survives a fiber changing worker; the tenth and eleventh are the scheduler
ownership invariant and the soundness inventory, and scoring the second found a
cited test that could pass having proved nothing. The twelfth is examples on
the API that needs them most, where the work was deciding which those are.
**One moved back on 2026-10-02:** §21's external validation of *the* release
candidate, which `v0.3.0-rc.1` discharged and no 0.4 candidate did. The trials
of `v0.5.0-rc.2` on 2026-12-21, of `v0.5.0-rc.3` on 2026-12-22, of
`v0.5.0-rc.4` on 2026-12-23, of `v0.5.0-rc.5` on 2026-12-26 and of
`v0.5.0-rc.6` on 2026-12-31 found faults that are not only documentation, so it
waits for the stranger test to be repeated on `v0.5.0-rc.7`; §21 has what they found. Five are open.

**The number is counted, not typed.** `scripts/check-readiness.sh` counts the
boxes and fails the baseline when this line disagrees with them. It said 153
while the boxes said 150, for long enough that the wrong figure was quoted in a
status report before anybody added them up. It understated in the other
direction too: five items sat open whose `**Left:**` described conditions fixed
commits earlier. Arithmetic is now checked; the annotations still need reading.

**Last read, rather than last counted: 2026-12-16**, against `e9747525`
(`v0.4.0` plus the 0.5 series to the testrun landing). This read is the one
below, carried over the four commits after `1d9c6754`: none of them touches
`debug.rs`, `reactor.rs`, the long soak's `#[ignore]` (765fc9c2 changes one
line of `soak.rs`'s Windows pinning) or `examples/ledger_service`, so the six
open items stand. §9's test-runner note is rewritten for `e9747525`, which
makes a trap fail one test; §14's flow is what 497fc2e7 left (`release.yml`
has no `release` trigger).

**The read before that, 2026-12-15**, against `1d9c6754`
(`v0.4.0` plus the 0.5 series to the reach landing). The six open items were
re-checked and none closed: `crates/khora-codegen-llvm/src/debug.rs` has no
commit since `0b1a240`; `reactor.rs` still answers macOS and Windows with
`poll`/`WSAPoll` (its two commits since, `6872f7ad` and `23f1dd0c`, are socket
closing and address binding); `a_long_soak_over_many_seeds` is still
`#[ignore]` and no workflow runs ignored tests; `examples/ledger_service`
still installs `Tracer::none()` and spawns nothing; the front end still has no
`preview`/`unstable` marker; and no stranger test walked a 0.4 candidate --
the only one in `khora-agents/release/` is `rel-stranger`, against
`v0.3.0-rc.1`. 12.2 moved without finishing: Linux on arm64 is a supported
target and both Linux toolchains build static musl executables for either
architecture (`da4bb402`), while a dynamically linked cross build still stops
before the link. Ticked notes that had drifted are rewritten, each with its
evidence: §1's and §16's lint count, §2's "a program cannot observe which
backend it has" and its `unsafe` count, §7's six target notes (written for
0.1.0's three triples), §9's trap containment (`8c478000`), §11's LSP
capability count, §12's artifact count, §14's publication flow and
permissions citation, §17's versioning, search, snippet and benchmark notes,
§16's API page count, §18's example count and §21's CI platforms. The test counts in §1 and §21 were not
re-counted: that needs the whole workspace on three platforms.

**The read before that, 2026-10-02**, against `0b1a240`
(`v0.3.0` plus 109 commits). The five open items were re-checked against the
tree and none closed: no commit in the series touched the reactor's macOS or
Windows path, the reference service's tracing, the debugger's heap layout,
cross-compilation or a `std` stability marker, and the long soak still runs in
no CI job. One ticked item reopened (§21, above). Three notes had
drifted and are rewritten. §2's soak item had no word of the hang a long soak
hit twice on a 16-CPU machine, in the blocking pool's waiter list, which
`e94e2fa` fixed; the item now names it, the dump the soak gained, and this
read's run. §2's safepoints item cited a test that `daad457` renamed because
it reversed the rule: a loop in an infallible function *is* a cancellation
point. §1 and §21's test counts had grown from about 2,640 to about 3,500. Of
the ticked items the series touched -- stack overflow, fiber stacks, signals,
the extension's start check, the Postgres pool and savepoints -- none was made
false; the notes that carry a fact the series changed now say so.

**The read before that, 2026-09-22**, against `a2593dd` (`v0.2.0` plus 53
commits), re-checked seven open items and closed none; two notes had drifted
-- §1's 12.9 remainder and §2's soak item -- and §19's defect table still
called the nursery-cancel hang documented rather than fixed. The summary table
had drifted from the boxes in fifteen of twenty-one rows and was recounted.

**The read before that, 2026-09-03.** Every open item was
checked against the repository, and against the compiler wherever a claim could
be run rather than read. Four notes had drifted since the last pass: two of
Phase 12's named remainders were closed, the unresolved-name rendering was
fixed, and a cookbook page one item said was missing turned out to exist. None
of that changed the count by much and all of it changed what was worth doing
next, which is the whole use of the gate — a score nobody re-reads decays
silently, and the annotations are where the decay lives. Add the date when you
read them.

**A score is only as good as the reading behind it.** Section 3 was scored at
2/6 by somebody who had not opened `crates/khora-codegen-llvm/tests/db.rs`, and
two of its items were already satisfied. Section 15 was scored at 1/8 the day
#149 wrote the seven files it asks for. Section 13 had three items unticked that
an existing end-to-end test already discharged, and section 17 had two that one
`npm run build` would have settled. All four were understatements,
which is the safe direction for the rule below to fail in, and none was a
finding.

An item is ticked only when it was checked. Where something is partly done it
stays unticked and carries a **Left:** note saying what remains, because a
half-done gate item is a gate item. Ticks that read *vacuously* mean the
requirement is satisfied by not making the claim — no wasm target is
advertised, so no wasm deployment has to work.

Counted from the boxes on 2026-12-15, unchanged since 2026-10-02; the rows sum to the line above.

| Section | Done |
| --- | --- |
| 1. Language and compiler correctness | 18 / 19 |
| 2. Runtime soundness and structured concurrency | 14 / 16 |
| 3. Resource, database and cancellation semantics | 6 / 6 |
| 4. HTTP, overload and server behavior | 10 / 10 |
| 5. Observability | 6 / 7 |
| 6. Database ecosystem proof | 7 / 7 |
| 7. Cross-compilation and deployment | 11 / 11 |
| 8. FFI and C interoperability | 8 / 8 |
| 9. Traps, debugging and production diagnosis | 7 / 7 |
| 10. Compiler performance and scale | 6 / 6 |
| 11. Tooling and editor experience | 10 / 10 |
| 12. Installation, toolchains and release artifacts | 9 / 9 |
| 13. Package ecosystem | 7 / 7 |
| 14. Supply chain and security | 7 / 7 |
| 15. Compatibility, governance and contribution policy | 9 / 9 |
| 16. Public documentation | 46 / 46 |
| 17. khoralang.com production documentation site | 12 / 12 |
| 18. Reference applications and end-to-end proof | 6 / 6 |
| 19. External-user validation | 5 / 5 |
| 20. Public positioning and benchmark integrity | 7 / 7 |
| 21. Release automation and final gate | 7 / 8 |

**What the shape of this says.** The two halves of the product are not at the
same stage. Documentation (§16), tooling (§11) and the release machinery
(§12, §21) are largely there — installers with checksums, three tagged
candidates, a docs site built from this tree, a generated standard-library
reference the gate keeps honest. External validation (§19) has happened twice:
agent trials found five real defects, all fixed, and a stranger test against
`v0.3.0-rc.1` walked install to deploy from the public site alone. The public
site's versioning (§17) serves each release's documentation at its own path.
Governance
and compatibility policy (§15) were the same kind of gap until #149, and are the
cheapest section on this page to have left undone for as long as it was.

The runtime and compiler sections in between are the ones to read carefully.
They are not thin — they are *partly* proven, and the unproven parts are
concentrated in the same place: Phase 12's cross-compilation and debugger heap
layout (§1), native I/O backends beyond Linux's `epoll`
(§2), the long soak on macOS (§2), a reference service whose trace has
parent/child spans (§5), and a way for `std` to mark an item unsettled (§15).
The formal `unsafe` inventory, cancellation cleanup for all four resource kinds
(§3) and compiler performance at scale (§10) were on this list and are done. The largest reference application was about 460 lines, which
was the single fact behind three unticked items in §18; `examples/khq` is about
3,600 and closes all three.

---

## 1. Language and compiler correctness

- [ ] Phase 12 is complete, including all implementation work that remains in its entries rather than only the currently landed subset. **Left:** two roadmap entries are partial; the note said three until 2026-09-22. Both of #140's named remainders are closed: `khora run src/a.kh` inside a package refuses and names `src/bin/` rather than silently running the package's program, and an unused *type* import warns like any other. What is open is in the roadmap's own headings. **12.2 cross-compilation is "step one done"** in its roadmap heading and further along in the tree: since `da4bb402` either Linux toolchain builds a static musl executable for either architecture (`khora build --target aarch64-unknown-linux-musl`; `tests/targets.rs`, and CI's `ubuntu-24.04-arm` job). A dynamically linked program for another triple is still not built: re-checked 2026-12-15 against `1d9c6754`, `khora build --target aarch64-unknown-linux-gnu` on x86-64 stops before the link, refusing the host's runtime archive as built for another target. **12.4 debug information has line tables and locals but not heap layout** -- `crates/khora-codegen-llvm/src/debug.rs` still describes a boxed value as a pointer rather than a struct a debugger can walk, and no commit since `v0.3.0` touched it. **12.9 is discharged and its roadmap heading has not caught up:** it says "the SBOM, not the signature", and the signature it was waiting for is the `actions/attest-build-provenance` attestation `release.yml` has carried since `99a5811` (2026-09-02), which §14 already ticks.
- [x] Every known silent-miscompile, silently ignored annotation, unresolved-name hole, and misleading diagnostic discovered during Phase 12 has either been fixed or promoted to a release-blocking issue. **Done:** #143 fixed (errata 62); #142 and #108 are tracked and listed under Known limitations.
- [x] The compiler rejects unresolved type names, unresolved trait bounds, contradictory annotations, and unsupported constructs at the source location that caused the problem. **Done:** the rendering complaint this carried is fixed. An unresolved name no longer collides with the real type -- a mismatch between `a::Widget` and an unimported `Widget` reads ``expected `a::Widget`, found `Widget` ``, qualified exactly where it would otherwise say the same word twice, and `khora-types`' `an_ordinary_mismatch_is_not_qualified` keeps the qualification from spreading to mismatches that do not need it. Checked against the compiler: an unresolved type, an unresolved bound and a return that disagrees with its body each report once, with a sentence naming both sides, and the caret is under the *body* rather than the signature.
- [x] Type inference and lowering have regression coverage for closures, generics, traits, effect rows, handlers, capabilities, higher-kinded types, ADTs, pattern matching and annotations. **Done:** 3,515 tests in the Linux CI run on `0b1a240` (run 37054276847; 3,510 on macOS, 3,483 on Windows), up from 2,646 at the 2026-09-22 read and 2,107 at the 2026-09-03 one; `khora-types/tests` and `khora-codegen-llvm/tests` carry a file per feature.
- [x] Common invalid programs produce diagnostics that describe the programmer's problem rather than an internal compiler phase.
- [x] A deliberate invalid-program corpus tests diagnostic text, ranges and recovery for common mistakes. **Done:** `crates/khora-diagnostics/tests` and `khora-codegen-llvm/tests/errors.rs`.
- [x] The formatter is stable enough that a public project can use `khora fmt` in CI without routine semantic churn. **Done:** `khora fmt --check` runs over `std` and all ten corpus members in `scripts/baseline.sh`.
- [x] The linter's supported checks are documented, deterministic and free of known high-confidence false positives. **Done:** `/docs/reference/lints/` lists all twenty-two checks with a default level each (fifteen at the first scoring, twenty-two since `preview-api` in `b4b4dcdc`, re-read 2026-12-18; `LINTS` in `crates/khora-lint/src/lib.rs` is the list), and documents the `[lints]` table that overrides them. The last known false positive was #164 — a name used only inside a `${}` hole — and it is fixed and tested.
- [x] The language's grammar, precedence and user-visible semantics have one canonical public reference. **Done:** `/docs/reference/grammar`, `/lexical-structure`, `/expressions`.
- [x] A `Char` type and a character-boundary string API exist, or their absence is recorded as a deliberate limitation with the byte-oriented alternative documented. **Done:** `Char` is a builtin scalar written `'a'`; `is_char_boundary`, `next_boundary`, `previous_boundary`, `char_at`, `chars` and `char_length` are the API that makes `String::slice` safe to reach for.
- [x] `attempt` discharges a `raises` row holding more than one error type, or the one-type limit is documented and `catch` is presented as the way to handle a wider row. **Done:** the second half. `attempt` still takes one `E`, and `/docs/reference/failures/#one-error-type` says so, quotes the compiler's own message, explains that `Result<A, E>` needs one `E` and Khora has no anonymous sum type to collapse a two-type row into, and sends the reader to `catch` — which matches per type and never has to name the union.
- [x] A diagnostic never renders two different types with the same text. **Done:** #148. Two modules each declaring an `Entry`, passed one to the other, now reports ``expected `audit::b::Entry`, found `audit::a::Entry``` — checked against the compiler for this re-score, not read off the task.

### Decimal

- [x] Exact decimal literal syntax is complete (`0.01d` or the final equivalent), documented and tested alongside ordinary floating-point literals. **Done:** `0.01d`, documented in `/docs/reference/lexical-structure`.
- [x] Decimal arithmetic has adversarial coverage for large magnitudes, large scale differences, negative values, rescaling, equality, ordering, addition, subtraction, multiplication and division.
- [x] Intermediate calculations cannot overflow merely because two representable Decimal values need scale alignment; where a wider intermediate is required, the implementation uses one or rejects the operation deliberately. **Done:** 128-bit significand; roadmap 13.x widened it for exactly this.
- [x] Rounding behavior, overflow behavior, parsing and formatting are specified rather than inferred from tests. **Done:** `/docs/stdlib/api/decimal` — "What it does when it cannot answer".

### Time

- [x] `Date`, `Time`, `DateTime`, `Offset` and instant/clock concepts have public documentation that clearly separates wall time from an instant. **Done:** `/docs/stdlib/api/time`.
- [x] The supported calendar range, overflow behavior and invalid-date behavior are specified.
- [x] Time-zone database support, if provided by a package rather than `std`, has a documented integration path and is not implied to be built into `std`. **Done:** `/docs/stdlib/api/time/` says the database is not in `std` and cannot be — it is a dataset that IANA cuts several times a year, and nothing behind the compatibility promise can move that often. The seam is named and typed: `std` owns `Offset`, and a package or the host owns the rules that produce one.

---

## 2. Runtime soundness and structured concurrency

Khora's runtime is part of the language contract. The release cannot rely on “works in ordinary tests” for ownership, cancellation or fiber migration.

- [x] The M:N scheduler is a supported default runtime path rather than an experimental mode that ordinary users are expected to opt into manually. **Done, by settling the question rather than by switching the default:** threads are 0.1.0's default and the scheduler is a documented, supported opt-in. The argument, the measurements and their limits are in `docs/design/fibers.md`; the user-facing half is in `/docs/reference/concurrency` and `/docs/limitations`. **The note said a program cannot observe which backend it has; that is not so.** The two answer alike under cancellation, and scheduling order differs, so a program depending on an order the language does not promise can tell -- `/docs/limitations/#the-two-fiber-backends-are-distinguishable` says so, and says the default cannot change without a breaking-change note (re-read 2026-12-15).
- [x] The remaining scheduler/I/O work has been measured after Phase 12 and either completed or explicitly shown not to justify further architecture work before release. **Done:** it could not be measured because the generator was reporting one connection's rate times the number of connections -- errata 77 -- and with `bench/loadgen.exe` it measures cleanly. `bench/service` answers 180,715 / 175,908 / 178,510 req/s on threads against 145,095 / 143,916 / 144,135 on the scheduler at 32 connections, three sittings each, spread 1.03x and 1.01x, flat from 32 connections to 128. Threads lead by 23 per cent on the median and on the tail, which settles the default the `fibers.md` decision already chose and settles it on a measurement of throughput rather than of single-connection latency. No further architecture work is justified before release; the epoll/kqueue/IOCP item below is the one that would move it and is separately open.
- [ ] Native scalable I/O backends are present for the platforms claimed as production-supported where the existing portable backend would otherwise impose a known scaling ceiling. **Left:** Windows and macOS, re-checked 2026-10-02 against `0b1a240` and 2026-12-15 against `1d9c6754`, unchanged: `reactor.rs` still answers both with `poll`/`WSAPoll`, and the series' reactor work (`34b508c`'s per-socket index, `af2b925`'s workers polling between fibers) is all on the `epoll` path. Linux is done: `crates/khora-rt/src/epoll.rs` is a backend rather than a rewrite -- the watch list, the deadline riding on a watch, the loopback waker and the one-wake-per-registration contract are all unchanged, and a kernel that will not open an `epoll` falls back to `poll`. Level-triggered and re-described whenever a descriptor's watchers change, because the operations above perform one syscall each and do not drain, which is what edge-triggered requires; four tests cover it under WSL, including that the backend really is `epoll` and not a silent fallback, that two fibers on one socket are both woken, and that a socket left readable is reported once rather than spinning. macOS wants `kqueue`, which is the same shape and is unwritten because nothing here can run it. Windows wants IOCP, which is not a backend swap: it is *completion*-based, and the operations here perform their own syscall and ask the reactor only when it would have blocked, so answering that shape means owning the buffer and the operation -- a different interface, per `docs/design/scheduler.md` §2.
- [ ] The scheduler passes sustained soak and adversarial tests across supported platforms. **Left:** macOS, and only macOS. #108 is resolved -- the flake was `cargo test`, not Linux -- and `khora-rt/src/soak.rs` passes on Windows and, through WSL, on Linux, every baseline. The adversarial half is now genuinely adversarial: `a_hostile_schedule_leaves_nothing_behind` changes the *schedule* rather than the messages -- one CPU, so every interleaving is a preemption at a point the OS chose rather than two threads that never contend; one worker, so every fiber goes through one queue; a saturated blocking pool, so a submitter waits rather than finding a thread free; and cancellation storms, so a fiber is canceled during a transition rather than between two. The affinity is restored when the test ends, since a plain `cargo test` shares one process. **macOS is exercised, and the note said otherwise until 2026-09-22:** `.github/workflows/runtime.yml` runs `cargo test -p khora-rt` on `macos-latest` on every push touching the runtime, and run 37054280507 (on `0b1a240`) passed `adversarial_execution_leaves_nothing_behind` and `a_hostile_schedule_leaves_nothing_behind` there. What is left is the *sustained* half: `a_long_soak_over_many_seeds` is `#[ignore]` and runs in no CI job on any platform -- it was run by hand on Linux for this read, 2,080 passes over two minutes with resident memory 15 MB to 13 MB, against 1,761 at the 2026-09-22 read -- and on macOS the one-CPU pinning cannot apply, because `THREAD_AFFINITY_POLICY` is a hint about cache sharing rather than a binding, so the hostile schedule runs there without its hardest constraint. **Being run by hand is how it earned its keep in this series:** on a 16-CPU machine it hung twice, six fibers parked with nothing queued, and the cause was the blocking pool's waiter list -- a fiber woken by anything but a finished job enrolled a second time, and a later job spent its one wake on the stale entry (`e94e2fa`, 4 of 4 soaks hung before and 0 of 4 after with the pool forced to one thread). The soak's dump now says what each parked fiber waits on, so the next hang names its own cause. Closing this means running the long soak on macOS once, deliberately, and recording it. Re-checked 2026-12-15 against `1d9c6754`: still `#[ignore]`, and no workflow or `scripts/*.sh` passes `--ignored`; not re-run for this read.
- [x] Fiber cancellation always permits required finalizers/resource cleanup to run. **Done:** `tests/fibers.rs`: a canceled fiber runs every finalizer and stops only itself.
- [x] Nursery semantics are complete: a failing child has the documented effect on siblings and the parent, with typed failure behavior tested. **Done:** #139 made the first failure cancel the siblings, every child is waited for, and the nursery raises `ChildFailed` -- **but the canceling half is only as prompt as adoption order allows**, and the note said it unconditionally until 2026-09-22. Re-measured on `a2593dd`: eleven 400 ms siblings and a failing child adopted last, both backends, three runs each -- all eleven ran to completion and the nursery returned at about 400 ms. The tick stands because the item asks for the *documented* effect and `/docs/reference/concurrency/` and `/docs/limitations/` both document exactly this; roadmap 16.7 owns the repair.
- [x] No language-visible behavior depends on a fiber staying on one OS thread unless the program explicitly enters a documented thread-affine FFI boundary. **Done:** `khora-rt/src/migration.rs` runs the scheduler backend and checks the three things `current.rs` holds -- the fiber's identity, its cancellation flag, and the current span -- on every turn of a fiber that changes worker. Those three because each was a thread-local at some point in this runtime's life, and the identity one was a live bug rather than a hypothetical: `Shared::update`'s re-entry check read the wrong fiber's id and killed correct programs.

  **The tests retry, and that is the finding.** Written as one run with an assertion at the end they passed on the first attempt and reported *no fiber ever changed worker* on the second -- migration happens when a worker steals, which is a race rather than a promise, so both outcomes were meaningless. Each test now runs the whole scheduler until it observes a migration and fails only if it never sees one, which removes the flaky *pass* rather than the flaky failure.
- [x] Safepoints and cancellation points remain distinct and are documented as such. **Done:** `/docs/reference/concurrency`. **What separates them changed in this series, and the test this note cited was renamed with it.** Until `daad457` a loop in a function with no `raises` row was a safepoint and *not* a cancellation point, and `a_loop_in_an_infallible_function_is_not_a_cancellation_point` pinned that. Every function can now be canceled, so every back-edge is both; the distinction that remains is what each does, and both halves are pinned. `a_loop_in_an_infallible_function_is_a_cancellation_point` (`tests/fibers.rs`) asserts the canceled loop stops; `a_spinning_fiber_on_the_scheduler_still_gives_its_worker_back` (`tests/polls.rs`) asserts that the same back-edge, with nothing canceled, still yields the worker on one CPU -- a safepoint that is not a cancellation. The reference page says so: "Fairness may move execution between workers without being a cancellation event."
- [x] Every runnable `Task` has exactly one owner at every instant; wake tokens or backend state never create a second owner. **Done:** the invariant is written at `scheduler::wake`, which is the one place it can be broken -- a wake arrives from outside, knows nothing about what the fiber is doing, and any number of them can arrive for one fiber from any number of threads. Two claims stop it and the note says why neither alone is enough: `state.wake()` is a compare-exchange from `WAITING` that exactly one caller wins, and `parked.remove` hands the task to exactly one caller, both under the lock the worker parks with. A `debug_assert` guards the map. `an_avalanche_of_wakes_resumes_a_fiber_once` is the test at the scheduler level: fibers park repeatedly while four threads wake every one of them twice over, and the assertion is that resumptions equal parks -- a task claimed twice would resume twice from one park -- with the audit checked for a task left in transit or counted twice. `concurrent_wakers_produce_exactly_one_owner` in `wait.rs` covers the first claim and is one of the modules `scripts/tsan.sh` runs, which is as far as ThreadSanitizer reaches here: it dies on a fiber's guard page, so the scheduler's own tests are outside it, and the script says so.
- [x] Lost-wakeup regressions cover registration during backend wait, cancellation during I/O wait, injected runnable work while a worker is in the backend, and shutdown. **Done:** `khora-rt/src/scheduler.rs` tests cover all four.

### Formal unsafe/soundness review

- [x] Every `unsafe` block and `unsafe impl` in the runtime/compiler boundary is inventoried. **Done:** 282 blocks, every one carrying an argument, and `scripts/no-bare-unsafe.sh` in the gate so the count cannot drift -- it was 41 short when this was measured, having been 28 short at the audit that wrote `docs/design/soundness.md`. The script counts 788 blocks at `1d9c6754` and 804 at `e9747525`, every one with an argument (run 2026-12-15 and 2026-12-16); `soundness.md`'s table still says 282, the count at its audit.
- [x] Each inventory entry names the invariant that makes it sound and the test or argument that protects the invariant. **Done, and doing it found the failure mode.** The gap was never that entries lacked a test name -- the load-bearing ones had them -- it was that nothing checked the names still meant anything. `soundness.md` cited `a_fiber_keeps_its_identity_across_workers` as the protection for thread-affinity under migration. The test existed, so a check for the name would have passed, and **it never asserted that a fiber changed worker** -- so on a run where nothing migrated it proved nothing while reading like a guarantee. It is rewritten, under the same name so the citation still resolves, and now retries until it observes a migration. `scripts/check-cited-tests.sh` is a gate step covering the next stage of the same decay: every backticked `snake_case` name of three or more words in `soundness.md` and `scheduler.md` must appear in `crates/`. It found one dangling name on its first run -- `build_in_bounds_gep`, which turned out to be inkwell's and is why the check asks for a mention rather than a definition. It deliberately does not claim to check that a test still asserts what the document says; no script can, and pretending otherwise would be worse than the gap.
- [x] `unsafe impl Send for Task` and equivalent cross-thread/coroutine state are reviewed explicitly. **Done:** three impls -- `Task`, `Migrating`, `Handed` -- each reviewed in `docs/design/soundness.md`, with the residual obligation on Rust bodies named.
- [x] TLS/thread-local state is audited under fiber migration. No thread-local address may survive across a suspension unless the design explicitly proves it safe. **Done:** 46 `.with(..)` closures in `khora-rt`, none containing a suspension, so no reference outlives one; `CURRENT` is the one read by address and is held by `#[inline(never)]` plus the switch's memory clobber, with the test that caught its removal named. **The audit's method has a blind spot this series found:** it counted `.with(..)` closures, and a thread-local the *compiler* reaches is not one. In the development-profile runtime rustc hoisted `__errno_location` out of the socket retry loops, so a fiber that resumed on another worker read the errno of the worker it left, and a live read failed mid-stream -- the trigger for the `postgres` crosstalk. The released runtime (LTO) re-read it and did not have it. `7151195` fixed it (`would_block` is `#[inline(never)]` and reads errno itself) and `a_read_that_changes_worker_is_not_failed_by_the_old_workers_errno` in `net.rs` pins it. One dormant case remains: trap containment's `record`/`forget` hold thread-local addresses across a park, read only while containment is on, which a spawn disarms. The structural guard -- a disassembly check for a thread-local address live across a suspension -- exists as a prototype and runs in no gate. The tick stands on the current tree; the method alone would not have earned it.
- [x] FFI pointers, callbacks and thread-affine handles have a documented lifetime/thread rule. **Done:** `/docs/reference/ffi/`. `Ptr` is an opaque foreign address; a buffer is lent for the duration of one call and must not be retained after the body returns; and *Blocking and suspension* names the four things foreign code may not carry across a Khora suspension — a thread-local address, native thread identity, borrowed errno-like state, and a thread-affine handle whose contract requires one OS thread. *Libraries may be called from several host threads* covers the other direction.
- [x] Sanitizer and dynamic-analysis coverage appropriate to the implementation is run before release; unsupported analyses and their blind spots are documented. **Done:** `scripts/tsan.sh` under WSL2; the blind spots are recorded in the script's own header.

---

## 3. Resource, database and cancellation semantics

- [x] `Region`/finalizer behavior is reliable under success, typed failure, cancellation and trap boundaries where cleanup is permitted. **Done:** and `Region::open`'s own documentation now says *which* scope ends it — the enclosing block, established by experiment rather than by reading, because the difference between a lease that ends with the call and one that ends with the caller is what made a pool of `n` behave like a pool of `n` uses.
- [x] `std::db::transaction` rolls back not only when its body returns an error but when its fiber is canceled. **Done:** `a_canceled_fiber_rolls_back_and_does_not_commit`. This was already true when the section was scored and was left unticked because it had not been looked at, which is the scoring rule working rather than a finding. **It was not true for every cancel, and this series found the window:** `transaction` sent `BEGIN` and then passed several cancellation points before its rollback was registered, so a cancel there unwound with nothing to roll back and handed the next borrower a connection inside an open transaction -- against a real server, 100 cancels on a pool of one left it open 43 times and lost 61 of 100 acknowledged writes, in 0.3.0 too. `f33b316` registers the rollback before `BEGIN` goes out: 0 of 100 left open, 100 of 100 writes present, both backends. A `transaction` inside a `transaction` is a savepoint since `0b18661`; before it the inner `COMMIT` ended the outer transaction.
- [x] Transaction tests assert begin/commit/rollback ordering for success, typed failure, cancellation, commit failure and rollback failure policy. **Done:** 28 cases in `crates/khora-codegen-llvm/tests/db.rs`, up from eleven, each asserting an exact transcript rather than a count, so any permutation fails; the series added the cancel-before-`BEGIN` and cancel-during-`COMMIT` windows, a commit lost with its connection, and nesting at every savepoint verb; `abort` during the rollback is in `cancel_everywhere.rs` (`abort_rolls_back_a_transaction`, `abort_in_a_nested_transaction_undoes_inner_then_outer`). The rollback-failure policy — tell the caller the body's reason, because the engine's complaint about a rollback is a worse thing to report than the reason the rollback was needed, and tell the handler `broken` — was a deliberate `let _ =` with no test until the first scoring. All 28 passed on all three CI platforms on `0b1a240`.
- [x] Database cancellation does not leave a pooled connection holding an open transaction or locks. **Done:** two halves. The ordering — `a_canceled_lease_is_returned_only_after_the_rollback` asserts the rollback reaches the engine before the lease is given back, which is the whole of what `packages/postgres` relies on. And the case where the rollback itself fails: `std::db` calls the handler's `broken` from both the error path and the cancellation path. **How the pool honors `broken` changed in this series**, and the note described the old pool until 2026-10-02: the pool no longer keeps each connection on a serving fiber that `broken` stopped (`a250fb0`). It lends the connection itself to the borrower's fiber; `broken` marks it, every later statement in that lease is refused without touching the socket, and when the lease ends its slot closes the connection and reconnects with backoff rather than lending it again (`e3dbaa2`). A borrower stopped anywhere in `with_db` -- by `cancel`, `abort` or `cancel_within` -- gives its connection back (`dd1173a` closed the handover window, which lost a slot per cancel), and one stopped mid-reply leaves the slot to read the rest before the next lease (`b7f0490` fixed a read that failed part-way handing the next caller the old reply). Reviewed with cancel and abort storms of 200 trials at every acquire point, 0 crossed answers in 1,600.
- [x] File, socket, TLS and process resources have cancellation tests that prove cleanup rather than merely absence of a crash. **Done, all four.** Files delete the file a canceled fiber was reading, which Windows refuses while a handle is open. Sockets bind the port again and watch the peer see the connection close. **TLS** is `tls_cancel.rs`: a session held through a region, a fiber canceled while holding it, and a Python client that must see the connection close promptly rather than wait out its own timeout. **Process** is `process_cancel.rs`, and it found that there are two questions rather than one -- a fiber canceled *before* the call never starts the child at all, and a fiber canceled *during* the wait lets it run to completion and reaps it. Both are pinned, and the second needed a cancellation from outside, which a nursery delivers and a `khora_cancel` in the fiber's own body cannot.

  **Every one of these was checked by deleting the release and watching it fail**, which is the check the entry demanded and is not a formality: the TLS test passed with the `acquire` removed on the first attempt, because the server process exited and the operating system closed the socket, so the client saw a close either way. It holds the process open past the client's timeout now, and fails at 8.009s without the release. `net_cancel.rs` had learned the same lesson and the note in it is what prompted re-checking this one.

  Two things found on the way and worth keeping: a `TlsConnection` cannot cross a fiber boundary -- the compiler refuses, because it can be written and two fibers writing one session is a race -- so the handshake has to happen on the fiber that gets canceled rather than being handed to it. And a nursery notices a child's failure in *adoption order*, so a test that adopts the fiber it wants canceled first never cancels anything; both new tests say so where the order is written.
- [x] Bounded concurrency primitives are documented as the default way to protect externally driven resources. **Done:** `/docs/cookbook/bounded-concurrency`, and `bounded_nursery`'s own documentation.

---

## 4. HTTP, overload and server behavior

Peak requests per second alone is not a release gate. A production runtime must remain healthy when offered work exceeds sustainable throughput.

- [x] The HTTP server has a documented distinction between connection capacity and actively executing/request-processing capacity. **Done:** by saying that they are one number and why, rather than by inventing a second. An accepted connection is a fiber and that fiber is inside the handler for as long as the handler runs, so 256 is both the most connections served at once and the most handlers running at once. `http_native.kh` says so where the bound is written and `/docs/cookbook/http-service/` says it where somebody writing a server will meet it, with the measurement that matters: the server saturates by about 16 connections, so past that the bound governs queueing rather than capacity, and a handler waiting on something scarcer wants its own smaller bound rather than a lower connection limit.
- [x] The current connection/nursery limits are intentionally tuned for scheduled fibers rather than inherited from the old OS-thread implementation. **Done:** measurable now, and measured. Throughput is flat from 16 connections to 128 -- 176k, 180k, 177k, 176k -- while median latency rises in proportion to the queue, 70us to 724us, which is a saturated server rather than one that has run out of capacity. The server saturates well below 256 connections, so the bound is not what limits throughput at any concurrency this rig can offer, and raising or lowering it would change queueing rather than capacity. 256 is now a number with a measurement behind it rather than an inherited one.
- [x] Sustained overload tests cover at least 100%, 125% and 200% of sustainable offered load. **Done:** `khora-codegen-llvm/tests/load.rs`: overload, recovery and shutdown.
- [x] Under overload, RSS remains bounded within the configured operating model. **Done:** `loadgen --watch-pid` samples the server's resident set through a run. `bench/service` peaks at **8.4 MB** at 32 connections and does not grow with connections, and the ladder from 16 to 128 is flat throughput with latency proportional to the queue, which is a saturated server rather than one losing ground. For scale: Go's `net/http` holds 21.8 MB doing the same work, Node 86.8 MB, Kestrel 240 MB and the JDK's server 699 MB. The first version of this measurement said 576 KB and was wrong -- `tasklist` prints memory with a thousands separator and the sampler split on the last comma -- which is errata 77's second half.
- [x] Runnable queues and admission queues remain bounded or have explicitly documented limits. **Done:** `bounded_nursery` turns the ceiling into backpressure; the listening backlog absorbs the rest.
- [x] Latency degrades predictably instead of entering overload collapse. **Done:** `overload_becomes_latency_rather_than_loss`.
- [x] Controlled rejection uses appropriate HTTP semantics such as 503 for service saturation and 429 for policy/rate limits where relevant. **Done:** the server answers 503 under backpressure, and the whole of 5xx carries a real reason phrase — a service that answered 503 and put `HTTP/1.1 503 Unknown` on the wire is what put them there. 429 is available for a policy layer; there is no rate limiter in `std`, so the *where relevant* half is not relevant yet.
- [x] The service recovers promptly after offered load falls. **Done:** `a_service_recovers_after_the_burst`.
- [x] Slow, half-open and maliciously quiet connections cannot occupy unbounded server resources. **Done:** true over plain HTTP and now over TLS. `serve_connection` sets a 10-second receive deadline before reading, so a client that goes quiet has its socket closed rather than parking a fiber for the life of the process. The `https` half was missing because `set_receive_timeout` takes a *socket* and a TLS session owns its socket rather than handing it back; `std::net::tls::set_receive_timeout` sets the deadline on the socket underneath, where the reactor's timer lives, and `dial` uses it for `https` exactly as it does for `http`. **That limit is on silence, and a client sending a byte a second renewed it forever** (found by the 0.5.0-rc.2 service trial): `Router::reading_within` bounds the whole head and the whole body, ten and sixty seconds by default, the TLS handshake is held to the first, and a TLS read is held to the silence limit as a whole rather than per packet (`http_refusals.rs`). **Two ways one client could end the whole server were found in this series and fixed**, both in 0.3.0: a client that reset its connection made the next `send` raise `SIGPIPE`, which ended the process (`2c983f5`: `MSG_NOSIGNAL` on Linux, `SO_NOSIGPIPE` on Apple platforms; 44 of 44 runs died before, 44 of 44 served after); and the accept loop recursed once per connection, so any server ran its main stack out after about 130,000 connections (`22937bd`; `http_accept.rs` requires 20,000 under a 256 KB stack). A request body of 15,000 nested `[` also ended it, through `std::json::parse`, until `0b1a240` limited nesting to 512 levels.
- [x] The supported HTTP feature set is documented honestly, including any remaining body-size, transfer-encoding, WebSocket or HTTP/2 limitations. **Done:** `/docs/limitations` names the HTTP surface limits.

---

## 5. Observability

- [x] Trace context is carried automatically across fiber spawn, scheduling, stealing, wake and cancellation according to the documented model. **Done:** `tests/trace.rs`: the sampled flag is carried.
- [x] W3C `traceparent` parsing/formatting is covered by conformance-style tests.
- [x] A no-op tracer remains cheap enough that disabled tracing is a viable production configuration. **Done:** `the_default_tracer_records_nothing_and_stays_out_of_the_way`.
- [x] At least one real exporter/integration exists, preferably OTLP/OpenTelemetry, outside `std`. **Done:** `packages/otlp` is a `Tracer` that batches finished spans and posts them as OTLP/HTTP JSON to a collector, outside `std` for the reason `std::trace` gives -- a wire protocol with its own release cadence does not belong in a library that promises not to break. The queue is `dropping` and a failed POST is swallowed, because a tracer that can stall the service it measures is one that takes production down. Twelve tests assert against the rendered bytes rather than the values going in; one of them found the resource's `service.name` being sent as a bare string where OTLP wants an `AnyValue`, which a collector drops without saying so. Two limits are `std::trace`'s rather than the protocol's and are written in the package's README: spans have no parents, because the effect has no operation that says "inside this one", and attributes given to `start` are dropped.
- [ ] A reference service demonstrates an incoming HTTP trace flowing through application work, spawned fibers and database operations with correct parent/child relationships. **Left:** the third of it that is about parent/child, and it is blocked on `std::trace` rather than on the example. `examples/ledger_service` takes a `Tracer` through its handlers and wraps each database operation in `around_result` -- `entries.create`, `entries.list` -- so a request does flow through application work into the database with a span around it. **The effect can express the relationship now, and the example does not use it yet.** That is the whole of what is left. `std::trace::current` is the span a fiber is inside, kept by the runtime per fiber and inherited by a child at the moment it is spawned; `around` installs and restores it on every path out including a cancellation, and a handler's `start` takes the trace id, the sampling decision and the parent from it. Five tests in `khora-codegen-llvm/tests/tracing.rs` cover nesting, siblings, two roots, a failed span restoring the one around it, and a spawned fiber staying in its spawner's trace. `std::log` correlates by itself as a result -- a line logged inside a span carries `trace_id` and `span_id` with nothing threaded through a signature. What the example still needs is a request-level span per handler and some concurrent work under it: it installs `Tracer::none()` and spawns nothing, so it would demonstrate the plumbing rather than exercise it. That is an example to write against a running Postgres, not a language question any more. Re-checked 2026-10-02 against `0b1a240`: the series touched `examples/ledger_service` only for the spelling, field-privacy and idiomatic rewrites, and it still installs `Tracer::none()` and spawns nothing. Re-checked 2026-12-15 against `1d9c6754`: unchanged (`main.kh:466`); the example's commits since were the listen grant, the capability-making rule and the bind address.
- [x] Logging guidance explains how logs correlate with traces and fiber/request context. **Done:** the blocker was a decision rather than a page -- there was no logging capability for logs to correlate *with*, and no way to write to standard error at all. `std::log` is both: `eprint` as the primitive, and a `Log` effect over it emitting one JSON object per line with `timestamp`, `level` and `message` in a fixed order, attributes as typed fields, and five levels filtered by the handler rather than the caller. It is a capability for the reason everything reaching outside is one, which also makes it testable -- a test installs a logger that collects into a list, with no global to reset. `/docs/cookbook/logging/` covers all of it, including correlation: attributes are `std::trace`'s `Attribute`, so a line carries `trace_id` and `span_id` in the field names OpenTelemetry expects. **And nothing has to be passed in.** The handler asks `std::trace::current` what the fiber is inside and writes `trace_id` and `span_id` itself, or writes neither field when there is no span rather than thirty-two zeros a collector would group every unparented line under. The page said the opposite while it was true, which is the second half of what these entries are for.
- [x] Metrics/exporter responsibilities are clearly separated between `std` vocabulary/runtime context and external packages. **Done:** `/docs/stdlib/api/trace` — "Why this is `std`'s and the exporter is not".

---

## 6. Database ecosystem proof

The neutral `Db` capability is not enough by itself to prove the production database story.

- [x] At least one production-grade database package exists; PostgreSQL is the preferred first proof. **Done:** `packages/postgres`, tested in the gate.
- [x] The package exercises network I/O, pooling, query execution, result decoding, cancellation and transactions through public Khora APIs.
- [x] Pool saturation is bounded and documented. **Done**, and re-read against the lending pool this series built (`a250fb0`, `e3dbaa2`): a pool of `n` slots lends at most `n` connections; a caller beyond that waits for one to be given back, and a caller waiting while a slot reconnects waits for it rather than being lent a dead one. A pool with nothing live or reconnecting answers `with_db` at once with `Disconnected` and the last reason. `/docs/packages/postgres/` and the package's README say both.
- [x] Database numeric types preserve exact values; `NUMERIC`/money-like values do not silently pass through `Float`. **Done:** `numeric` decodes to `Cell::Money(Decimal)` and `packages/postgres/src/conn_test.kh` holds the scale against a trailing zero, keeps a value too wide for the significand as the server's own digits rather than a truncation, and pins `float4`/`float8` as `Text` — `Cell` has no float variant and this is where that is enforced.
- [x] Schema/type mismatches are visible rather than silently coerced. **Done:** `Cell::text`/`number`/`money`/`flag` answer `None` for the wrong variant rather than rendering it, tested by `cells_do_not_coerce`; and a column whose text does not match its OID stays `Text` instead of being guessed at, tested in `conn_test.kh`.
- [x] Connection and transaction failure behavior is tested under cancellation and network loss. **Done, and writing the missing half found a bug.** Cancellation was already covered thoroughly. Network loss now is: a connection lost during the body, during the `COMMIT`, and before `BEGIN`, each asserting that the handler is told `broken` so the connection is not handed to the next borrower. **The commit case was wrong** -- a commit that failed because the socket had died was treated exactly like one the engine refused, so a connection whose `COMMIT` may or may not have arrived went back to the pool as healthy. Erratum 80. `a_refused_commit_leaves_the_connection_alone` is the companion that stops the fix becoming "always call `broken`", which would empty a pool on every constraint violation. The commit fix was checked by reverting it and watching the test fail. **This series added the half a recording handler cannot reach** -- a read cut off mid-reply, a server that resets, stalls or spoils a connection after admitting it -- as fake-server tests in `tests/postgres.rs` that run everywhere, plus storms and a cut matrix run by the reviewers. **The real-server half runs in no CI job:** about a dozen tests in that file need `KHORA_POSTGRES` and a server, return at once without one, and are counted as passes -- all 45 of the file's tests "passed" on Linux and macOS CI on `0b1a240` -- and nothing in `ci.yml` or `baseline.sh` provides a server. So they run when somebody runs them; two of them stopped compiling unnoticed during the series and were repaired in `e3dbaa2`. Running them against a real server before each release is a release step, not a gate.
- [x] A reference application uses the package rather than a test-only handler. **Done:** `examples/ledger_service` depends on `packages/postgres` and the gate builds it.

SQLite or additional engines are useful but not required for the first public release if the package story and `Db` abstraction have already been validated by a serious driver.

---

## 7. Cross-compilation and deployment

A target is “supported” only when the toolchain produces something users can actually run or deploy. Object emission alone is not target support.

- [x] The public supported-target matrix distinguishes code-generation support, build/link support and production-supported deployment targets. **Done:** `/docs/deployment/supported-targets` defines supported / experimental / emission-only. It listed no triples when this was ticked; it now lists six toolchains and two static targets, each with what was done to earn the word (re-read 2026-12-15).
- [x] Cross-built `khora-rt` artifacts exist for every target advertised as buildable. **Done:** Vacuously when ticked: no target was advertised as buildable. Since `da4bb402` the two static musl targets are, and every Linux toolchain archive carries the runtime and musl C library for both in `targets/`, which `release.yml` builds and smoke-runs before attaching (re-read 2026-12-15).
- [x] Required linker/sysroot assets are obtained automatically or through a documented, repeatable installation path. **Done:** for the triples the release supports, which is the only claim being made -- three at 0.1.0, six since the arm64 and Alpine toolchains. `/docs/getting-started/installation/` names the toolchain per platform in a table -- `xcode-select --install`, `apt install clang`, `dnf install clang`, `apk add clang lld`, Visual Studio Build Tools or LLVM -- and the installer checks for a usable linker and says so when there is not one. LLVM itself needs nothing: it is linked into the compiler rather than invoked. A static musl build brings its own C library from the toolchain archive, and needs `ld.lld` only for the other architecture. A dynamically linked cross build would need a sysroot story and is explicitly out of scope, which is the item below.
- [x] At least Linux x86-64 and Linux arm64 have end-to-end build-and-run validation if they are listed as supported. **Done, for both, since `da4bb402`** (it was vacuous for arm64 until then). `/docs/deployment/supported-targets/` lists `aarch64-unknown-linux-gnu` and `aarch64-unknown-linux-musl`; CI runs the whole backend job on `ubuntu-24.04-arm`, and `release.yml` packages an arm64 toolchain and compiles and runs a program with it before anything is published, as it does for every listed triple. x86-64 Linux is additionally exercised through WSL2 in the gate (re-read 2026-12-15).
- [x] Static/musl/container deployment is either supported and tested or explicitly excluded from the first release. **Done, now by supporting it** (it was ticked for 0.1.0 by excluding it). Since `da4bb402` `khora build --target <arch>-unknown-linux-musl` produces a static executable for either architecture, and the release workflow builds and runs one with each packaged Linux toolchain; since `e4309909` the toolchain runs on Alpine, where that is the default build. `/docs/deployment/containers/` has a `scratch` Dockerfile and lists what an empty image cannot do (re-read 2026-12-15).
- [x] Cross-platform CI builds the same release-facing examples used in documentation. **Done:** `.github/workflows/ci.yml` runs the backend job on ubuntu (x86-64 and arm64), macos and windows.

### WebAssembly / Cloudflare

- [x] `wasm32-unknown-unknown` has its own correct platform/std surface and does not inherit Linux sockets or filesystem bindings. **Vacuously: no wasm target is advertised in 0.1.0.** `/docs/deployment/supported-targets/` says so and says what has not been built -- there is no Worker-shaped platform surface in `std`. LLVM emits wasm and `tests/targets.rs` checks that the runtime's symbols resolve for it, which is emission and is documented as emission rather than as a deployment path.
- [x] The no-fibers wasm execution model is explicit, tested and documented until native wasm stack switching becomes a supported runtime basis. **Vacuously: no wasm target is advertised in 0.1.0**, so there is no execution model to be explicit about. `/docs/deployment/supported-targets/` states that plainly rather than leaving it to be inferred.
- [x] Host-provided networking/filesystem/database capabilities are modeled intentionally rather than emulated through nonexistent Unix APIs. **Vacuously: no wasm target is advertised in 0.1.0.** Nothing emulates a Unix API on a host that lacks one because nothing targets such a host. `/docs/deployment/cloudflare/` lists what would have to be modeled and tells a reader not to choose Workers in the meantime.
- [x] A real Cloudflare deployment example builds and runs from the public toolchain. **Vacuously: Cloudflare Workers is not a target of this release.** `/docs/deployment/cloudflare/` says Khora does not advertise it, says what would have to exist before that page becomes a deployment guide, and tells a reader to use a supported target instead.
- [x] “Cloudflare Workers support” is not claimed until the deployment example works end to end. **Done:** `/docs/deployment/supported-targets` and `/cloudflare` describe it as the motivating target, not as shipped.

---

## 8. FFI and C interoperability

- [x] Phase 12's C export/import surface is complete enough for a small Khora library to be called from an ordinary C-compatible consumer. **Done:** `tests/exporting.rs` builds a C host with clang and runs it.
- [x] The supported C ABI types and ownership rules are documented precisely. **Done:** `/docs/reference/ffi`; the "only scalars and pointers cross" rule is enforced in the backend.
- [x] Strings, buffers, records/structs and error results have an explicit allocation/freeing contract. **Done:** mostly by exclusion, which is a contract. `/docs/reference/ffi/` says the boundary carries C-compatible scalars and `Ptr` and nothing else — no Khora `String`, no algebraic data type, no record, no closure, no typed-failure return — so an exported function reports failure as a scalar status. Buffers are the one aggregate that crosses, caller-owned: C allocates and passes `(Ptr, capacity)`, Khora fills and returns a length. Neither side ever frees the other's memory.
- [x] Thread-affine foreign libraries are tested against fiber migration rules. **Done:** the second half of `migration.rs` stands up a pretend thread-affine library -- one that records the thread it was initialized on, the way an OpenGL context, a COM apartment or a single-threaded SQLite does -- and demonstrates the rule `/docs/reference/ffi/` states rather than restating it. Three claims: a run of foreign calls with no suspension between them stays on one thread, which is what makes such a library usable at all and is the observable form of *an ordinary foreign call cannot secretly suspend Khora*; a handle held across a suspension **is** used from the wrong thread, asserted to happen because the point is to demonstrate the hazard rather than hope it is absent; and one `blocking` call runs on a single pool thread start to finish, which is what makes the documented boundary worth having.
- [x] Blocking FFI calls have a documented interaction with the scheduler/blocking pool. **Done:** the rule said to use "an API/runtime boundary intended for blocking work" and named one that did not exist -- `khora-rt`'s pool is used by `std`'s own file, process and socket operations and exposes only counters. `/docs/reference/ffi/` now gives the boundary that does exist, with the code: `Fiber::join(Fiber::spawn(fn () => native_thing(handle)))!`. A fiber is an OS thread, so the blocking call holds a thread running nothing else and the caller suspends as it would for a socket. It also records *why* there is no `blocking(body)` helper in `std` to reach for instead, which is a property of the language rather than an omission: a closure's captures are not in its type, so nothing at a spawn can tell whether what it captured may cross to another fiber -- which is why `Fiber::spawn` requires the closure to be written where it is spawned and why the wrapper is refused. A helper would have to be a compiler intrinsic, as `Fiber::spawn` is. The two costs a caller has to plan for are stated: a thread and a round trip, and no cancellation on the far side.
- [x] Foreign callbacks into Khora either have a supported contract or are explicitly unsupported. **Done:** `/docs/reference/ffi/` has a `Callbacks C keeps and calls later` section answering the three questions that were open. The pointer lasts as long as the process, because a `pub extern fn` is an exported symbol rather than an allocated value. A Khora *closure* cannot be exported at all -- it is a code pointer and its captures, and there is no C type for the pair -- so a foreign API wanting user data takes a `Ptr` the caller passes back. The runtime must already be loaded, which is the library's own initialization. Re-entrancy is an ordinary nested call on the same thread: a separate exported boundary with its own error handling, since a `raises` row cannot travel out through the foreign frames in between, and process-fatal on a trap by default exactly as anywhere else. The two rules a retained callback is most likely to break -- any host thread may enter it, and a borrowed pointer is valid for one call -- are named where they apply.
- [x] FFI failures cannot silently cross a boundary in an ABI-undefined representation. **Done:** `foreign_signature_obstacle` refuses at the call site with the rule quoted.
- [x] At least one external-language integration test (for example Python, Node or a small C host) validates the public C surface. **Done:** `tests/exporting.rs` compiles and runs a C host against the exported surface. **The other direction exists too, since `b1deb3c`:** `[build] link` and `link-search` in the root manifest put a native archive on the link line, so an `extern fn` can be satisfied by a C library rather than only declared. `khora-cli/tests/check.rs`'s `only_the_root_package_may_link_a_native_library` builds a C archive, shows the link failing without the key and a program calling into it with the key, and passed locally and on `windows-latest` on 2026-09-22.

---

## 9. Traps, debugging and production diagnosis

- [x] Debug information is emitted for supported native targets with source file and line mappings. **Done:** DWARF line tables; `tests/debugging.rs`.
- [x] A documented LLDB/GDB workflow can set breakpoints and inspect ordinary Khora stack frames where supported. **Done:** #151. `/docs/reference/debugging/` has six sections — backtraces, debug information, LLDB and GDB, printing, what changes when a fiber is involved, and how to report what you find — and the debugger section is a worked session rather than a description: `lldb ./build/myapp`, `breakpoint set --file main.kh --line 12`, `run`.
- [x] Runtime traps identify the Khora source location that triggered them. **Done:** `a_bounds_failure_says_which_line_indexed`.
- [x] Stack traces are meaningful enough to diagnose a production failure rather than exposing only runtime/compiler internals. **Done:** the runtime's own frames are trimmed from the top, so the first frame is the line in the program that trapped, and `the_runtimes_frames_are_not_at_the_top` in `tests/debugging.rs` holds it there. A trap with no backtrace prints the note that says how to get one, tested by `a_trap_without_the_switch_says_how_to_get_more`. What is exposed below `main` is the C runtime that started the process, and `/docs/reference/debugging/` says so rather than trimming what it cannot name.
- [x] The policy for overflow, bounds failure and other unrecoverable bugs is explicitly documented. **Done:** `/docs/reference/traps`. **Running out of stack is the case this series reworked**, and `/docs/reference/traps/#running-out-of-stack` carries the current rule. Every thread that runs Khora code installs the alternate signal stack that prints `khora: the stack ran out`, where only `main`'s had one (`d4d7588`); macOS delivers a thread's overflow as `SIGBUS`, and the handler covers it (`b00f413`); a Windows executable's main thread is linked with the fiber's 8 MB rather than the linker's 1 MB (`b00f413`); and an overflow inside a thread or process start, where glibc blocks signals and Linux kills the process silently, is reported because the runtime touches 16 KB of stack first (`2d8edae`). A fiber's stack is 8 MB on both backends, where it was 1 MB on the scheduler and 2 MB on threads. **What is verified where:** checked by hand on Linux for this read, on both backends -- a 50,000-deep recursion completes in `main` and on a fiber, and an unbounded one prints the message and exits 139. On macOS and Windows the evidence is CI: `running_out_of_stack_says_so`, `unbounded_recursion_on_a_fiber_says_the_stack_ran_out_on_either_backend` and `a_fiber_walks_twenty_thousand_cells_recursively_on_either_backend` passed on all three platforms in run 37054276847; `main_overflow`, `long_inputs` and `http_accept` are Unix-only and passed on Linux and macOS. **Not covered, by design:** a thread a linked C library starts from deep in a Khora stack does not get the 16 KB check, and `/docs/limitations/` says so.
- [x] The Phase 12 trap-containment decision is complete: it is clear whether a trap terminates a fiber, a request boundary or the whole process, and why. **Done, and the answer changed with `8c478000`** (re-read 2026-12-15). Until then it was the whole process with one opt-in exception, the export boundary. Now a trap ends the process with status 134 unless a `std::core::contain` on the same fiber takes it; `contain` unwinds the way a cancellation does, running finalizers, and answers `Result<A, Trapped>`. `Router` contains each request, so a trap in a handler is that request's 500 and the server goes on; `Router::uncontained` restores the old behavior, and past the trap budget (1,000 in 60 s, `KHORA_TRAP_BUDGET`) the next trap still ends the process. Still fatal: a trap on a fiber with no `contain` of its own, a trap in a finalizer, running out of stack. The export boundary's `khora_set_trap_policy` is unchanged. `/docs/reference/traps/#containing-a-trap-with-contain` states it; `docs/design/traps.md` argues it. **The test runner too, since `e9747525`** (re-read 2026-12-16): `khora test` runs each test body under a `contain` of its own, so a trap fails that test, its finalizers run, and the run goes on; the trap budget does not count those traps. What still ends the run is listed in `/docs/reference/testing/#what-still-ends-the-run`, and `/docs/reference/testing/#a-trap-fails-its-test` states the rest.
- [x] If some traps deliberately terminate the process, server guidance explains the operational consequence rather than pretending request isolation exists. **Done:** request isolation for traps exists now, so the guidance is the other way round. `/docs/cookbook/http-service/#a-trap-in-a-handler-is-that-requests-500` says a trap in a handler answers 500 and the server goes on, what still ends the process (the budget, stack exhaustion, a finalizer trap) and why to run more than one process anyway; `/docs/reference/traps/#what-this-means-for-a-server` carries the long form. `tests/traps_in_a_server.rs` holds the claim (`8c478000`; re-read 2026-12-15).

---

## 10. Compiler performance and scale

- [x] Build-time measurements use a release-built Khora compiler before public performance claims are made. **Done, and enforced rather than remembered:** `scripts/compiler-perf.py` builds `khora` with `--release` on every run instead of using one it finds. The first version did use one it found, and the binary on the machine it was written on was four days old -- it failed to parse a character escape the current lexer accepts, and would otherwise have quietly produced build times for a compiler nobody has. It builds the release runtime archive too, because a release compiler with a debug runtime fails in the linker in a way that looks nothing like a missing build step.
- [x] The corpus includes at least one substantially larger application than the current small reference programs. **Done:** #152. `examples/khq` is 3,643 lines across ten modules with 34 tests — a query language with a lexer, a parser, an evaluator, builtins and a renderer. It builds in the baseline and its tests run there.
- [x] Cold build time, warm/repeated developer workflow, peak compiler memory, monomorphization cost and link time are measured separately enough to identify regressions. **Done:** `KHORA_TIMINGS=1` splits a build into check, monomorphize, lower, optimize, object and link, and `scripts/compiler-perf.py` reads them. For `examples/khq`, the largest program in the corpus: cold build 12.12s, warm 0.33s, check-only 0.60s, peak compiler memory 187 MB. The split is the finding -- **monomorphization is 8.0 of the 11.5 seconds**, with the object file 2.5 and the linker 0.5. A regression now points at a phase instead of at a total. **Re-read 2026-12-18:** those were the numbers before the 0.5 series compiled only what a build reaches. `docs/compiler-perf-baseline.json`, taken on the 10-core Linux reference machine with `2834890f`, has `khq` at cold build 7.16 s, warm 0.43 s, check-only 0.55 s, peak compiler memory 194 MB, and a one-line edit 6.00 s (median of five); the cold build's phases are check 0.45 s, monomorphize 0.02 s, lower 0.35 s, object 4.23 s and link 0.78 s, so the object file is the phase to watch now.
- [x] Whole-program monomorphization is tested at a size capable of exposing superlinear behavior. **Done, and it is linear:** a generated package instantiating one generic at 10, 50, 200 and 400 distinct types -- a 40x range -- moves the monomorphize phase from 3,004 ms to 3,930 ms, which is 1.31x. The marginal cost is about 2.4 ms per instantiation on a fixed cost of about 3.0 seconds, and **the fixed cost was `std`**: every build monomorphized the whole standard library whole-program before it reached the program. That is why the totals looked flat until the phase was isolated, and it is the same finding as roadmap 14.35 from the other side. **Both halves moved in the 0.5 series** (re-read 2026-12-18): since `59ed46c4` a build monomorphizes only what its entry points reach, so the fixed cost is the program's rather than `std`'s, and since `2834890f` a trait call is resolved without copying the program's impls, so a generated program with 400 instantiations of one generic function monomorphizes in 12 ms, against 756 ms the commit before it (measured by `2834890f`, not re-run for this read); the baseline's own scaling rows put the monomorphize phase at 2.6 ms for 10 instantiations and 8.5 ms for 400.
- [x] A documented budget/regression baseline exists for future compiler changes. **Done:** `docs/compiler-perf-baseline.json`, written by `compiler-perf.py --write-baseline` and compared by `--check`, which exits non-zero when cold, warm, check-only or one-line-edit build time has moved by more than 1.5x and by more than a floor (three seconds for a cold build, four for the one-line edit, one second for a warm rebuild and check-only), or when the monomorphize phase of the cold build or the one-line edit has moved by more than 1.5x and by more than one second. The tolerance is wide on purpose: this runs on whatever machine somebody has, and a gate that cries wolf is a gate that gets skipped, so it catches a doubling rather than a drift. The phase gate is the one that does not depend on load: monomorphization's regression on `khq` was 20 ms against 4-6 s, while the wall clock moved 1.4-2.4x depending on how busy the machine was; the floors keep a sub-second row from failing on a third of a second of load. It says so when the baseline was taken on a different platform rather than comparing wall-clock numbers across machines silently.
- [x] Any public comparison to Rust/Go/another compiler uses equivalent workloads and records tool versions/hardware. **Done:** `bench/README.md` records hardware, versions and method, and says a number only travels within one sitting.

---

## 11. Tooling and editor experience

- [x] `khora build`, `khora check`, `khora test`, `khora fmt` and package/toolchain commands work through one documented CLI without repository-internal invocation knowledge. **Done:** One CLI; `khora --help` covers it and the getting-started path uses nothing else.
- [x] The LSP provides reliable diagnostics, hover and go-to-definition at minimum. **Done:** Measured over the protocol: 15 capabilities when ticked, 20 in the `initialize` answer of `1d9c6754`'s `khora lsp` (re-read 2026-12-15), diagnostics including missing-import, hover and definition.
- [x] Completion is good enough for ordinary standard-library and project symbols. **Done:** 34 items for `List::` over the wire.
- [x] Formatting integrates with the editor and CI.
- [x] A maintained VS Code extension or an equivalently accessible editor integration exists for the first public audience. **Done:** `editors/vscode`, built by `.github/workflows/extension.yml`; the current release is `vscode-v0.3.3`. **It was not true of two releases, and nothing noticed:** `vscode-v0.3.0` and `vscode-v0.3.1` named the stdio transport, so the language client appended `--stdio`, `khora lsp` refused the argument and exited before answering `initialize`, and both showed syntax coloring and nothing else; a user reported it from Windows. `0.3.2` (`9d66320`) leaves the transport unset, and `khora lsp` accepts and ignores `--stdio` since `8a10138`, so either side alone fixes it. `aef7655` makes the workflow spawn the packaged extension's server the way VS Code does and require an `initialize` answer before publishing anything. That check has not yet run on a release: the last tag, `vscode-v0.3.3`, predates it. Run by hand for this read against the published `0.3.3` package and a compiler built from `0b1a240`: the server it spawned was `khora lsp`, with no extra argument, and it answered `initialize`. The extension changes since that tag -- the bundled package with a LICENSE, and hover showing a binding's own type rather than its enclosing function's -- reach users with the next extension release.
- [x] Syntax highlighting covers the complete current grammar. **Done, and the audit found six gaps.** The keyword axis was already airtight -- both lists are checked against the lexer by `editor_grammar.rs` on every run -- and nothing checked the literals or the operators, which is where the grammar had fallen behind. Fixed: backtick strings had **no rule at all**, so their contents were scanned as code and an embedded `"` mis-colored the rest of the file (`std/core.kh`, `std/json.kh` and `std/schema.kh` each contain one); decimal literals `1d` and `0.01d` went uncolored because both numeric rules end in `\b`; bare `<` and `>` had no rule, so every type bracket and every `a < b` was uncolored while `a <= b` was not; `${}` holes read as string rather than as the code they are; `..` fell into the separator class; and `///` had no scope of its own. Postfix `!` no longer reads as logical negation. Six new tests assert each, including one that fails if any literal the lexer makes has no rule -- which is the test whose absence let three of these through.
- [x] The editor extension and compiler report their versions in bug reports/repro instructions. **Done:** The status bar runs `khora toolchain which` and shows the answering toolchain and its reason.
- [x] The language's MCP support is documented as optional tooling rather than required to write correct Khora. **Done:** `/docs/getting-started/editor/` puts it under *AI coding tools*, after the paragraph that says what an editor actually needs, and states outright that it is optional — the compiler and the language server behave identically whether or not an agent is connected.
- [x] `khora doc` works in an ordinary user package rather than only over `std`. **Done:** #174 fixed both halves. The defaults are package-relative -- the nearest `khora.toml` decides, sources come from its `src` and pages go to its `docs/api` -- so the command means the same thing in every package, and outside a package it refuses and says what to type. The stale sweep no longer claims the output directory: a `.khora-doc` record beside the pages lists what the generator owns, so a page whose module was deleted still goes and a file the command did not write is left alone and reported. Five tests in `khora-cli/tests/doc.rs`, including a hand-written page surviving a run and a rerun.
- [x] A package may declare more than one executable, or the `src/bin` convention the linter enforces is documented as the only supported shape. **Done:** #162 implemented both halves. `khora build .` builds `src/main.kh` and every file under `src/bin/`, each as its own compilation so two `main`s never meet, and each named after its file. `khora run .` runs the package's own program and names the others when there is none. `misplaced-main` now allows `src/bin/*.kh`, and `/docs/reference/modules-and-packages/` documents the layout.

---

## 12. Installation, toolchains and release artifacts

“Clone the compiler repository and run Cargo” is not the public installation story.

- [x] A tagged public release exists with an explicit semantic version such as `0.1.0`. **Done:** `v0.1.0`, published 2026-09-03 from `a2f03d1`, with toolchains for all three supported triples, their checksums and a CycloneDX bill of materials. Each artifact was unpacked on a clean runner and used to compile and run a program with no `KHORA_STD` or `KHORA_RT_LIB` set before the release left draft — which is the check that caught the packaging step still looking for a binary at `src/main`, three platforms red on a toolchain that was fine.
- [x] Supported platforms have downloadable compiler/toolchain artifacts or a single documented automated installer. **Done:** `install.sh` / `install.ps1`; `.github/workflows/release.yml` packages a toolchain for each of the six supported triples -- Linux glibc and musl on x86-64 and arm64, Windows, macOS on arm64 -- the musl two built inside Alpine (re-read 2026-12-15; three OSes when ticked).
- [x] Artifacts include checksums. **Done:** The installer verifies against the published checksum.
- [x] `khora --version` identifies the exact compiler release and enough build metadata for bug reports. **Done:** #150. It prints `khora 0.1.0 (6baa7df-dirty) x86_64-pc-windows-msvc` — version, the commit it was built from with a dirty marker when the tree was not clean, and the target triple.
- [x] Projects can pin a compiler version and obtain it without manually linking a locally compiled checkout. **Done:** `[toolchain]` in `khora.toml`; `khora` hands the command to the version that the project it names pins, and a line it cannot parse to the version the working directory pins.
- [x] A missing pinned compiler fails loudly rather than silently substituting another version. **Done:** `khora toolchain which` reports it and the editor status bar shows it as a warning.
- [x] Release notes and a changelog describe breaking language/std/tooling changes. **Done:** #149. `CHANGELOG.md` groups by what a reader needs first — **Breaking**, then **Fixed**, then the rest — and says so at the top. A bug that produced a silently wrong answer is listed under Breaking as well as Fixed, because code written around it behaves differently now.
- [x] The fresh-machine installation path is tested in CI or release validation. **Done:** `release.yml` compiles a program with the packaged artifact before attaching it.
- [x] Installation instructions never require knowledge of the Rust implementation unless building Khora itself. **Done:** `/docs/getting-started/installation` mentions a linker and never Cargo.

---

## 13. Package ecosystem

A large registry is not required, but dependency use must be coherent and reproducible.

- [x] Public documentation explains dependency declarations, exact resolution behavior, lockfiles and the content-addressed store. **Done:** `/docs/reference/modules-and-packages`.
- [x] A developer can consume a third-party package without repository-specific manual setup. **Done:** `a_package_from_a_git_repository_is_resolved_compiled_and_run` fetches a package from a repository outside the build, compiles the application against it and runs it — a generic, a method and an impl of a `std` trait all crossing the boundary. `khora build` resolves what it needs, so there is no fetch step to remember, and `khora install <url>` writes the manifest entry after checking the package's real name and whether it offers itself at all.
- [x] The policy for source packages versus binary artifacts is explicit. **Done:** `/docs/reference/modules-and-packages` — dependencies are source, fetched and compiled, and there are no binary artifacts to publish or to trust.
- [x] Version/compatibility expectations for packages are documented even if full version solving is deferred. **Done:** modules-and-packages documents `version` requirements resolved against a repository's tags by minimal version selection, one version per package per program, `git` for what you did not write and `path` for what you did; the publishing page documents the API check `khora publish` makes against the previous release, and the compatibility page says what a package's version promises.
- [x] The first-party packages used by reference applications are published/consumable through the same mechanism available to users. **Done:** `packages/postgres` was consumed from a project outside this repository by `git` + `subdir`, compiled and run. `a_package_in_a_subdirectory_of_a_larger_repository_compiles_and_runs` keeps that shape honest — a package three directories inside a checkout whose root is a different, unpublished package, which is this repository's layout and most repositories that hold a library. The earlier note read the reference application's path dependency as evidence about the mechanism; inside one repository a path dependency is the correct choice, and it says nothing about whether a user can fetch the package.
- [x] Package integrity is verified from the lockfile/store as documented. **Done:** every resolution hashes what arrived and refuses the build if it disagrees with the lockfile — `resolve.rs`, tested by the tampering case in `khora-pkg`'s own tests, and now said on `/docs/reference/modules-and-packages` so that "as documented" is true as well.
- [x] If no public registry exists at first release, that limitation and the supported git/package workflow are prominent rather than hidden. **Done:** `/docs/limitations` — "Package ecosystem".

---

## 14. Supply chain and security

- [x] `SECURITY.md` defines how vulnerabilities should be reported privately.
- [x] Release artifacts have provenance/signing or the chosen equivalent appropriate to the release infrastructure. **Done:** `release.yml` attests every archive with `actions/attest-build-provenance`, signed by GitHub's OIDC identity for that workflow in this repository, so a downloader runs `gh attestation verify <file> --repo <repo>` and learns which workflow at which commit produced those exact bytes. There is no maintainer key to trust or to leak, which is the same reasoning that already keeps publication off a workstation. `/docs/getting-started/installation/` documents the check beside the checksum, and says what a checksum does not tell you.
- [x] An SBOM can be produced for the compiler/toolchain and, where practical, Khora application dependencies. **Done:** both halves, in one format. `khora sbom` already rendered a package's resolution as CycloneDX 1.5; `scripts/toolchain-sbom.py` does the same for the compiler from `cargo metadata --locked` -- 192 components with versions and licenses, plus the pinned LLVM and the Rust toolchain that built it, neither of which is a Cargo dependency and both of which are in the artifact. No timestamp and everything sorted, so two runs over an unchanged tree produce identical bytes, which is checked. `release.yml` attaches it as `khora-<version>.cdx.json` with a checksum, and attests it.
- [x] Package hashes and lockfile guarantees are documented in security terms rather than only implementation terms. **Done:** `/docs/reference/modules-and-packages/` states the guarantee as a guarantee — *the checksum is verified, not merely recorded*. Every resolution hashes what arrived and compares it against the lockfile, and if the same commit id ever produces different bytes the build stops rather than compiling what turned up. It also says a branch name resolves to a commit and the commit is what is recorded, so `rev = "main"` does not move under a build; only `khora update` moves it, to the branch's head (re-read 2026-12-18 against `835a19dd`).
- [x] CI/release credentials and publication flow do not require a developer's local workstation to be the root of trust. **Done:** `release.yml` runs against the tag, started by hand with it (`workflow_dispatch`; re-read 2026-12-15), and uploads with `gh`; nothing is published from a workstation.
- [x] Dependencies used to build release artifacts are pinned/reproducible to the extent claimed. **Done:** Actions are pinned by commit SHA; LLVM is pinned to 22.1.8.
- [x] The `[permissions]` model is described accurately: compile-time authority control is not presented as a runtime sandbox unless a real sandbox is implemented. **Done:** the model is described where a reader meets it: `/docs/reference/capabilities/#what-the-permission-table-is-and-what-it-is-not` opens "It is not a sandbox for untrusted code" and lists what it does not stop, and `/docs/limitations/#the-permission-table-is-not-a-sandbox` repeats the list. The note cited `/docs/stdlib/api/permissions`, which describes how the grants are compiled in and does not discuss sandboxing (re-read 2026-12-15). `docs/design/permissions.md` says the compile-time half of D4 is built narrowly -- a real capability whose kind the manifest grants nothing (`fs` read or write, `network`, `process`) is refused at check, `env` is not gated by decision, and the wider rule over every requirement row is not built -- and `/docs/reference/capabilities/#manifest-permissions` states the same to a reader.

---

## 15. Compatibility, governance and contribution policy

A `0.x` release may break. It may not be ambiguous about when and how it breaks.

- [x] A public compatibility policy defines guarantees for compiler releases, source syntax, `std`, lockfiles and packages before 1.0. **Done:** `/docs/reference/compatibility`, with a table of what counts as breaking and what does not.
- [x] The policy states what 1.0 is waiting for. **Done:** four things, none of them a feature — a bug-discovery rate that has flattened, the soundness review finished, the scheduler measured on Linux, and use by people who did not write it.
- [x] Breaking releases provide migration notes. **Done:** `CHANGELOG.md` puts every breaking change under a **Breaking** heading before anything else and names the mechanical fix where one exists, and a change that made a program *silently wrong* is listed as breaking as well as fixed. Written down and applied to the entries that exist; no breaking release has yet exercised it.
- [x] The project defines how language changes are proposed and accepted. **Done:** `CONTRIBUTING.md` § Before a change and § Governance — in the issue thread, before the code, recorded in `docs/roadmap.md` or a design document.
- [x] The boundary between `std`, first-party packages and third-party ecosystem packages is documented. **Done:** `/docs/stdlib/index` and `std::trace`'s own argument; `docs/design/effect-survey.md` §3.2 is the rule.
- [x] `std` can say "not settled yet", so that tagging does not freeze the whole library at once. **Done:** an item-level marker, `pub unstable fn ..`, a contextual keyword in the modifier slot `extern` uses (spending the word `9382576` reserved for it). Graduating an item deletes the word and keeps its path, so it breaks nobody; a `std::preview::*` namespace would have made every graduation a rename. Using a preview item is allowed and reported by the `preview-api` lint (default `warn`, `allow` in `[lints]` like any lint, no opt-in gate). Only `std` may mark, and only an exported item, checked by where the file is on disk; the marker anywhere else is refused (`khora-types/tests/unstable.rs`). `khora doc` puts a **Preview** badge and a sentence on every marked entry, the editor's hover says the same, and `/docs/reference/compatibility` § Preview items states that previews are outside the promise and how one graduates (a changelog line under **Changed**, no change for users). Marked for 0.5, one line each of why in the CHANGELOG: `Router`; the retry drivers `retry`, `retry_while`, `retry_counting`, `repeat` and `Tried`; the `schema` wire-key combinators `via`, `key` and `renamed`; `timeout`, `race`, `Select`/`Selected`, `contain`/`Trapped`, `Channel::claim`/`Claim`, `Raised`; `std::crypto`'s `Hex` and `Base64`. The list is a review item, not part of the mechanism: each entry is one word to delete.
- [x] `CONTRIBUTING.md` explains build/test expectations and the review path for compiler, runtime, stdlib and documentation changes. **Done:** § Building it, § The gate — the whole 25-minute `scripts/baseline.sh` and what each step is for — and § Review, which names the four questions in the order they get asked.
- [x] Maintainer/governance responsibility is explicit even if one person remains final decision-maker. **Done:** "One maintainer, final say, no committee", in `CONTRIBUTING.md` and on the compatibility page, with the undertaking that a change to that arrangement is written down before it is true elsewhere.
- [x] The public project communicates a credible maintenance plan and does not imply organizational backing that does not exist. **Done:** the compatibility page states the bus factor plainly rather than dressing one person as a committee.

---

## 16. Public documentation

All public documentation lives under `website/content/docs/`; repository-internal design documentation remains under `docs/`.

### Getting Started

- [x] Install Khora on a clean supported machine.
- [x] Create a project.
- [x] Build and run it.
- [x] Run tests.
- [x] Add a dependency.
- [x] Use editor integration.
- [x] The complete path can be followed in roughly one sitting without private project knowledge.

### Language Guide

**The Guide was dissolved into the Language Reference.** Fourteen of its
fifteen pages were a second telling of a Reference page, so each subject below
is now scored against the Reference page that absorbed it — the material is
where a reader looks it up, rather than in two places that have to be kept in
step. `/docs/guide/*` redirects.

- [x] Values, bindings and functions.
- [x] Modules/imports and packages.
- [x] Records, tuples and algebraic data types.
- [x] Pattern matching and destructuring.
- [x] Collections and strings.
- [x] Pipelines and call syntax.
- [x] Generics, traits/typeclasses and higher-kinded abstractions at the level ordinary users need.
- [x] Typed failure and `raises`.
- [x] Effects, handlers and `with` capabilities.
- [x] Resource scopes/regions and finalization.
- [x] Fibers, nurseries, cancellation and bounded concurrency.
- [x] Shared state and the rules for crossing fiber boundaries.
- [x] Testing and common project structure.

### Language Reference

- [x] Grammar and lexical rules.
- [x] Precedence and associativity.
- [x] Type system and inference rules at a precise user-facing level.
- [x] Effect/failure/capability row semantics.
- [x] Trait/typeclass lookup/import rules.
- [x] Pattern/exhaustiveness behavior.
- [x] Memory/resource semantics users can observe.
- [x] Concurrency and cancellation semantics.
- [x] FFI and trap behavior.

### Standard library

- [x] Searchable API documentation exists for public `std` modules and exported symbols. **Done:** 21 generated pages under `/docs/stdlib/api/` when ticked; 24 at `1d9c6754` (re-read 2026-12-15).
- [x] API docs are generated or validated from the source of the corresponding compiler release so they cannot drift silently. **Done:** `khora doc std --check` fails the gate when a page is stale.
- [x] Important APIs include examples, not only signatures. **Done, with the rule written down because the rule is the whole question.** `std` documents around 1,100 items and demanding an example on each would mean writing one for `unix_millis: () -> Int`, whose two sentences already say everything; a rule that produces a thousand pieces of ceremony is one people route around. So the line is **an item that requires a capability**: a signature saying `with { db: Db }` tells a reader that something must be installed and nothing about which handler, where, or what the block around the call looks like, and that is the question a reader has before any other. Thirty items matched and had no example; all thirty have one now, and `scripts/check-api-examples.sh` is a gate step.

  **Higher-order functions are deliberately outside the rule, and the first draft had them in.** `(A) -> B` in a parameter position also needs something written before the call, and `List::map` deserves an example as much as anything here -- but that rule flagged 1,057 items, which is most of the library. A gate nobody can finish is a gate somebody turns off. Those examples are worth writing and are not this item.

  Two things the checker had to learn. An item's *first* ```khora fence is the signature the generator emits, so an example is a **second** one -- counting fences alone reported 99% coverage when the real figure was 1%. And a `///` block may contain its own `# Sections`, which the generator renders at an item's heading level: treating every heading as an item both invented items and split real ones, hiding an example written below the first prose heading. A heading is an item only when its signature follows it.
- [x] The linter's checks have a public reference page listing each check, its default level and how to configure it in `khora.toml`. **Done:** #151. `/docs/reference/lints/` — twenty-two checks (fifteen when this was ticked), a default level each, and the `[lints]` table that overrides them.

### Cookbook

- [x] HTTP service.
- [x] JSON API.
- [x] Database transaction.
- [x] Bounded concurrency/backpressure.
- [x] Cancellation-safe resource use.
- [x] Tracing/observability.
- [x] Configuration/environment access.
- [x] Testing an effect/capability with a handler/test double.
- [x] Deployment to at least one native target. **Done:** `/docs/deployment/linux`.
- [x] Deployment to Cloudflare if wasm support is part of the release claim. **Done:** Vacuously: wasm is not part of the release claim.

### Migration/on-ramp guides

- [x] Khora for TypeScript/Effect developers.
- [x] Khora for Go developers.
- [x] Khora for Rust developers.

These guides should translate mental models, not market against other languages.

---

## 17. khoralang.com production documentation site

`khoralang.com` is the canonical public home for the language.

- [x] The site is built from the repository's `website/` tree.
- [x] Deployment through Cloudflare is reproducible from CI rather than dependent on an author's workstation. **Done:** `.github/workflows/docs.yml` runs `npm run deploy`.
- [x] The deployed site records the Git revision/release it was built from. **Done:** every page's footer carries the release and the commit, linked to that commit on GitHub. `scripts/sync-docs.mjs` writes it from `GITHUB_SHA` where CI supplies one and from `git rev-parse` otherwise, and leaves it out entirely when neither can answer — a footer saying it was built from `unknown` has spent a line saying nothing.
- [x] Release documentation is versioned and remains addressable after newer releases ship. **Done:** the machinery is built and serving two trees — `website/versions.mjs` is the one list both `sync-docs.mjs` and `astro.config.mjs` read, every page lives under `/docs/next/` rather than at the site root, and `/docs/` follows the newest stable entry by computation rather than by somebody remembering to edit it. `/docs/v0.1/` is the tree `v0.1.0` shipped and stays addressable when v0.2 ships beside it. Two decisions recorded here were reversed on the way: that versioned paths should wait until two versions existed, and then that no stable tree should exist before v1. The second was right only while `next` was the only compiler anybody could install, and stopped being right within the hour `v0.1.0` published — a front door redirecting every reader to a tree banner-marked *this describes the unreleased compiler* is a front door with nothing behind it. `docs/design/docs-urls.md` carries the contract and both reversals.
- [x] `/docs/` points at the current stable release. **Done:** it redirects to the newest entry in `website/versions.mjs` marked stable, computed rather than written, so it follows the list without anybody editing a second place. That is `v0.4` at `1d9c6754`; stable entries exist from `v0.1` to `v0.4` (re-read 2026-12-15).
- [x] `/docs/<version>/` resolves pinned documentation for supported historical releases. **Done:** `/docs/v0.1/` to `/docs/v0.4/` serve the trees each tag shipped, and `/docs/next/` the ones being written; `/docs/` follows the newest stable entry. `v0.1` to `v0.3` are historical now, and adding `v0.4` was a directory and a line (`scripts/cut-docs.sh`), as this note predicted (re-read 2026-12-15). Sections are per release allowed to break: the major from 1.0, the minor before it, because that is where semver puts the breaking change. Building the second tree is also what found the bug: Astro slugifies a path segment and a slugifier eats dots, so `v0.1` was being served at `/docs/v01/` while every link and redirect pointed at `/docs/v0.1/`. One entry in the list had never exercised the disagreement it was written to prevent.
- [x] `/docs/next/` may expose development documentation but must be visibly marked unstable. **Done:** every page under it carries a banner saying it describes the unreleased compiler and that the language is unstable before v1. A stable tree that is no longer current gets its own banner pointing at the one that is; the current stable tree gets none, because a banner on the page everybody is meant to read is one everybody learns to ignore.
- [x] Site search covers the language reference, standard library and cookbook. **Done:** Starlight's Pagefind index, over every page including the generated `stdlib/api` tree. This was already true when the section was scored — a build printed `Found 100 HTML files` — and was unticked because nobody had run one. A build of `e9747525` prints `Found 543 HTML files`, five documentation trees (`next` alone is 94 pages) plus the redirects (re-read 2026-12-16; 542 at `1d9c6754`).
- [x] Code snippets are syntax highlighted and, where feasible, checked against the matching Khora compiler during the docs build. **Done:** all 580 hand-written examples are compiled by `scripts/check-docs.sh`, which is a step of the gate — so an example and the compiler cannot disagree without the build saying so. A fragment is *parsed*, which is what catches syntax that no longer exists; the 17 that declare their own `module` are fully checked, and those are the ones that caught a `handler for Db` gone stale two commits earlier. `khora doc --check` owns the 993 generated ones. Re-run 2026-12-15 against `1d9c6754`: 612 examples, 32 checked as whole programs, 493 type-checked as fragments (a fragment is no longer only parsed), 83 a type, pattern or row that only parses, and 4 that say why they are not checked. Re-run 2026-12-16 against `e9747525`: 615 examples, 33 whole programs, 494 fragments, 83 that only parse, 5 that say why, and 4 of the checked ones checked against a package (`<!-- package: .. -->`, 497fc2e7).
- [x] Broken internal links and stale symbol references fail CI. **Done, and it had a bug.** `sync-docs.mjs` has always refused a link that resolves to no route, and refused a link written to a `.md` source file rather than the route it renders as — but it applied the second test before asking whether the link was *external*, so three links to `CONTRIBUTING.md` and friends on GitHub broke the build and the site did not build for a week. Nothing caught it, because CI only runs on a push and this gate did not build the site at all. It does now, as a step of `scripts/baseline.sh`. Stale *symbol* references are the other half and are `khora doc --check`, which is a separate step here.
- [x] The site contains direct paths to installation, releases, documentation, GitHub/source, security reporting and contribution information. **Done:** `/install`, `/guide`, `/reference`, `/stdlib`, `/versioning`, `/limitations`, `/releases`, `/source`, `/security`, `/contributing` and `/changelog`, as redirects in `astro.config.mjs`, and in the footer of every page. They are the ones that get pasted into a chat window, and they survive the pages behind them moving.
- [x] Benchmarks shown publicly link to reproducible methodology rather than presenting context-free numbers. **Done:** `/docs/performance/`, which publishes the methodology, the four conditions a figure has to satisfy, and since errata 77's re-measurement the figures that satisfy them -- with the machine, the date and the run shape in the sentence above the table. When this was ticked it published no numbers at all, because the generator was the limit (re-read 2026-12-15). It says which comparisons mean something and how to run them.

The frontend framework is not part of the language contract. URL structure, content ownership and versioning are.

---

## 18. Reference applications and end-to-end proof

Before release, Khora must have applications that use the public product rather than compiler-internal shortcuts.

- [x] A polished CLI/data application demonstrates ordinary native use outside HTTP servers. **Done:** `examples/khq`, a query language over JSON — a lexer, a parser, an evaluator over streams and forty builtins, with thirty-four tests of which half are refusals. It reads a file and writes to a terminal and touches no network.
- [x] A production-style HTTP service uses JSON, configuration, typed failures, capabilities, structured concurrency, database access and tracing. **Done:** `examples/ledger_service`: JSON, config, typed failure, capabilities, a nursery, Postgres and tracing.
- [x] If Cloudflare is advertised, an edge/wasm application deploys through the documented public path. **Done:** Vacuously: it is not advertised.
- [x] At least one application is large enough to expose compiler/tooling friction beyond toy examples—preferably several thousand lines. **Done:** `examples/khq` is about 3,600 lines across ten modules, against a previous largest of 460. It earned the item on the way in: a compiler panic on a non-ASCII character beside a `${..}` hole (errata 67), two `std` functions that did not exist (`Float::of_string`, `String::chars_between`), a boundary function whose name invites an infinite loop, a `sort_by` that cannot take a comparator which runs anything, and an `unused-import` lint that is wrong about three separate correct imports (#164).
- [x] Reference applications build using released package/toolchain commands, not repository-only harnesses. **Done:** `khora build` and `khora test`, and #158 proved the package mechanism end to end from outside this repository. A path dependency between two members of one workspace is the right choice inside it and says nothing about what a stranger can fetch.
- [x] CI continuously builds/tests the reference applications against the release candidate. **Done:** `scripts/baseline.sh` builds all five (`core_demo`, `risk_analyzer`, `link_shortener`, `ledger_service`, `khq`) with `--no-cache`, and CI runs it (re-read 2026-12-15; the note said four).

---

## 19. External-user validation

Private testing is not a separate product milestone, but public release requires evidence from developers who did not design Khora.

- [x] Multiple external developers install Khora from the release-candidate instructions without direct coaching. **Done:** eleven agent trials across two rounds, each given a task brief and the published documentation and nothing else -- no repository access, no author contact, no hints when stuck. Reports are in `khora-agents/runs/`. Each was handed a pinned toolchain rather than installing from scratch, which is the one part of this item the exercise does not cover: it tests the documentation and the language, not the installer.
- [x] They build a nontrivial program using only public docs/tooling. **Done:** all of them finished a working program -- a money/ledger tool, a CLI log filter, an HTTP service, a library, and a concurrent pipeline. The pipeline agent's ran 300 items through a two-stage fan-out and reconciled its own accounting on 12 of 12 runs.
- [x] Installation failures, confusing diagnostics, undiscoverable APIs and documentation gaps found in that exercise are addressed or explicitly documented before release. **Done, and this is where the exercise earned its place.** Five defects found, all five fixed -- four before `v0.2.0` and the fifth after it:

  | found | what it was | outcome |
  | --- | --- | --- |
  | `fold_lines` on a non-UTF-8 file | trapped, exit 134, uncatchable, where `read_text` on the same input raises | fixed; a later trial confirmed the new behavior without knowing it had changed |
  | a listener that cannot bind | said nothing at all, and the process neither served nor exited | fixed in two parts: the runtime now reports an unwaited failure when it happens rather than when a handle is released, and `Fiber::finished` lets a supervisor loop see it |
  | restarting a service on the same port | failed for about a minute -- no `SO_REUSEADDR`, so `TIME_WAIT` refused the rebind | fixed on Linux and macOS; deliberately not on Windows, where the option means something unsafe |
  | `khora check` and `khora test` passing where `khora build` failed | a `src/bin` program compiled the package's test modules after dropping the `src/main.kh` they import | fixed |
  | `Fiber::cancel` on a fiber whose body is a nursery | never returned | fixed in `08e941b` -- a cancellation reaches the nursery's children as it is delivered. `canceling_a_fiber_inside_a_nursery_returns` in `khora-codegen-llvm/tests/fibers.rs` passes (re-run 2026-09-22), and `/docs/cookbook/timeouts-and-cancellation/`'s deadline program, run as written, prints what the page says |

- [x] At least one fresh-machine "stranger test" completes:

  `discover -> install -> new project -> editor -> test -> dependency -> HTTP or CLI app -> debug -> deploy`

  **Done, against `v0.3.0-rc.1`.** An agent with an empty home directory, no Khora on its path and nothing but khoralang.com walked all nine steps and finished every one: it installed the candidate with the documented script and checked the archive's checksum by hand, scaffolded with `khora new`, drove `khora lsp` through `initialize`, diagnostics and hover over stdio, wrote a failing test and fixed it, added `packages/postgres` as a git dependency, wrote a 130-line exact-decimal CLI with its own tests, read a trap's backtrace down to its own line, and did a release build plus a systemd unit and timer that `systemd-analyze verify` accepts. Two caveats, both stated rather than hidden: the machine had no GUI, so "editor" is the language server over its protocol rather than VS Code, and it had no root, so the unit files were verified and not started. Nothing it hit needed source code or the author. What it did have to guess -- which docs describe a candidate, `--version`, `KHORA_HOME`, `rev = "main"` drifting, a postgres README arm that printed the wrong case, an unstripped 10 MB binary -- was fixed before the release; the report is `khora-agents/release/rel-stranger/REPORT.md`.

- [x] No step requires unpublished repository knowledge or intervention from the language author. **Done:** no trial was answered, unblocked or corrected while it ran. Two spent real time on things the documentation does not say -- there is no stdin story in `std`, and no page on multi-binary packages -- and both worked around it and said so rather than asking.

**Five of five.** The last one was the installer and the deployment, measured on a machine that had never seen Khora; what remains unmeasured is a human, rather than an agent, doing the same.

---

## 20. Public positioning and benchmark integrity

- [x] The homepage explains in the first screen what Khora is, who it is for and why it exists. **Done:** what it is and why it exists were already in the hero -- a statically typed native-compiled language that makes failures, capabilities, resource lifetimes and concurrency visible, because the important parts of a program belong in its model. Who it is for was the missing third and is now stated in the same screen: people writing services and tools that have to keep running, where a dropped error or a leaked handle is found in production rather than in review.
- [x] The language is presented as general-purpose; finance remains a proving ground rather than the language's identity. **Done:** checked rather than assumed. Neither the homepage nor `README.md` mentions finance, trading, ledgers or payments at all; the framing in both is reliable systems and services. Finance appears only where it is a worked example -- `examples/ledger_service`, `examples/risk_analyzer` and the `Decimal` documentation -- which is the proving-ground role this item asks for.
- [x] Claims distinguish shipped functionality from planned functionality. **Done:** `/docs/limitations` and `/docs/deployment/supported-targets` both do this deliberately.
- [x] Benchmark pages state hardware, operating system, compiler mode/version, workload, connection count, duration, number of runs and control methodology. **Done:** `/docs/performance/` states all of them in the sentence above the table -- 16-core Windows desktop, release builds, 32 connections, generator on the same machine, six-second runs, mean of five, dated -- and `loadgen` prints the machine and the date itself so a figure cannot be separated from its circumstances by being copied. The control methodology is the four conditions, checked by the script on every run, with a failing server reported as what failed instead of as a number.
- [x] Cross-sitting absolute numbers are not presented as controlled comparisons. **Done:** and it was not, when this was first ticked. `README.md` published **538,000 requests a second** for `std::net::http` under a heading that called it "one measurement, so it can be argued with", while `bench/README.md` marked every figure in that table as a measurement of the harness rather than of the servers, and the site said no requests-per-second figure is published. The README now says what the site says, keeps only the within-sitting ratios, and states the four conditions a published number would have to meet.
- [x] Scheduler performance is described together with latency, memory and overload behavior, not only peak request rate. **Done:** every row of the table on `/docs/performance/` carries p50, p99 and peak resident memory beside the rate, because `loadgen` measures all four in the same run through a probe connection competing with the load. The page says plainly that Go answers the median request faster than Khora and the slowest one nearly three times more slowly, which is the sort of thing a peak-rate table hides. Overload behavior is the ladder: flat throughput with latency proportional to concurrency, printed under every figure.
- [x] Khora does not market a benchmark as “beats Rust/Go/etc.” when the measurement is load-generator- or machine-limited. **Done:** Nothing public makes the claim.

---

## 21. Release automation and final gate

- [x] CI is green on every production-supported platform. **Done:** ubuntu (x86-64 and `ubuntu-24.04-arm`), macos and windows in `ci.yml`; the Alpine toolchains are built and smoke-tested in Alpine by `release.yml`, not by `ci.yml` (re-read 2026-12-15 from the workflow files, not from a run).
- [x] Baseline/compiler tests, runtime stress, HTTP conformance, examples, docs links/snippets and package-resolution tests pass for the exact release candidate. **Done:** `scripts/baseline.sh`: 3,483–3,515 tests depending on platform on `0b1a240` (CI run 37054276847, all six jobs green), up from 2,639–2,646 at `v0.3.0`; conformance, corpus, packages, cache and the Linux runtime through WSL2. Two halves of "runtime stress" run outside it and are release steps rather than gate steps: the long soak (§2) and the real-server `postgres` tests (§6).
- [x] Release artifacts are produced by automation from the release tag.
- [x] Documentation deployed to `khoralang.com` is generated from that same release/tag. **Done, by where the tree came from rather than by what the workflow checks out.** `/docs/v0.1/` is `git archive v0.1.0 website/content/docs`, and `versions.mjs` records the tag in `cutFrom`. The deploy still runs from `main`, because `main` is where both trees live and `next` has to track it — retargeting the workflow at the tag would have frozen `next`, which is the one tree that must not be frozen. `scripts/check-released-docs.sh` is a gate step: it fails when a `cutFrom` names a tag that does not exist, and *lists* pages that differ from it rather than failing, because correcting a page after a release is legitimate and only invisibility is not.
- [x] Checksums/provenance/release notes are published together. **Done:** all three in the job that uploads. Checksums were already there; provenance is the attestation above; the notes are cut from `CHANGELOG.md` by `scripts/release-notes.sh` rather than written a second time, and a version with no entry stops the release rather than shipping a blank body. Notes are applied only when nobody has written one, so an edited draft is a decision rather than something to overwrite.
- [x] Known limitations are current and prominent. **Done:** `/docs/limitations`, linked from the docs index.
- [ ] The release candidate has completed the external-user validation above. **Left:** all of it, for 0.5.0's first candidate (the 2026-12-15 note at the end says why not 0.4.0's). `v0.3.0-rc.1` completed it by the stranger test in §19, and between that candidate and `v0.3.0` only documentation changed, every change a finding of that run. 109 commits have landed since, including a reworked cancellation model, a lending `postgres` pool, eight-megabyte fiber stacks and several breaking changes a newcomer would meet in the first hour (field privacy, glob imports removed, US spellings). Reopened on 2026-10-02 rather than carried, because the item names *the* candidate; it closes when the stranger test has walked `v0.4.0-rc.1`, which is step 9 of the release plan. **Re-checked 2026-12-15:** `v0.4.0-rc.1`, `-rc.2` and `v0.4.0` were tagged (the release was 2026-10-09), and no stranger test against a 0.4 candidate is in `khora-agents/release/` -- `rel-stranger` is the `v0.3.0-rc.1` run -- so 0.4.0 shipped without this item. It belongs to 0.5.0's first published candidate, `v0.5.0-rc.2` (`v0.5.0-rc.1` was tagged and never released; the 2026-12-18 read is in its preparation commit); the stranger test walks it once it is published. **Run on 2026-12-21, against `v0.5.0-rc.2`, and to be repeated on `v0.5.0-rc.3`.** Four agent trials worked from the public site and the published release; the reports are `REPORT.md` in `khora-agents/release/rc2-stranger`, `rc2-upgrade`, `rc2-service` and `rc2-packages2`.

  | Trial | How far it got | What it found |
  | --- | --- | --- |
  | A stranger, homepage to uninstall | every step, a CLI with tests and a service run as the deployment page says, without systemd; the CLI's totals over 100,000 lines matched a Python script's | no blocker, 8 bugs, 13 points of friction. `khora check` passed a program `khora build` refused, pointing into a `std` file it does not use; `khora install postgres` took a version the candidate cannot compile; a missing `;` was reported as an unclosed brace. Its verdict: usable for an internal tool today, not yet for a service somebody is paged for |
  | Three programs from 0.4.0 to the candidate and back | all three, with 9 changed source lines | all 27 errors were in the release notes, and so was every change in behavior it found. The toolchain half was not ready: `khora update` in a project pinned to the candidate moved the machine back to 0.4.0, the installer the pages said to run again deletes `~/.khora` (read in the script, not run), and `--locked` existed on `khora sbom` alone |
  | An HTTP service on PostgreSQL under load and faults | about 502,000 transfers, no answer that disagreed with the database, no growth in memory or descriptors | **do not ship**: a chunked request body was read as empty and run as the next request, and so were bodies behind a negative or a second `Content-Length`. Slow clients could hold every connection, and a database frozen for 19 seconds outlasted `timeout` and SIGTERM. One slow drain, seen once, is unexplained |
  | Packages, workspaces and the other commands | every step; an earlier run of this trial stopped partway, and its notes are in `rc2-packages` | **do not ship as is**: 6 blockers and 19 bugs. `khora publish` released packages no dependent could compile, `khora install --version <older>` reported a version it did not build, and `khora graph` and `khora doc` left things out without saying so |

  Not covered by them: a GUI editor, a container, a real reverse proxy, TLS to the database, Windows and macOS. The upgrade and service trials could not run the installer script and unpacked the archive by hand. What rc.3 changes in answer is its CHANGELOG section. It leaves the frozen database as it was. The repeat is needed because those changes are to what the test walks: the installer, `khora check`, installing a package and the HTTP server.

  **Run again on 2026-12-22, against `v0.5.0-rc.3`.** Three agent trials; the reports are `REPORT.md` in `khora-agents/release/rc3-stranger`, `rc3-upgrade` and `rc3-service`. The packages trial was not repeated.

  | Trial | How far it got | What it found |
  | --- | --- | --- |
  | A stranger, homepage to uninstall | all 12 steps, without systemd or a live PostgreSQL; a CLI's 10 totals and 564 rejected lines out of 100,000 matched a Python script's | no blocker, 3 bugs, 11 points of friction. The Linux page said that a relative file grant follows the manifest, and it follows the working directory; a snippet on the HTTP page did not compile; a missing import did not name the module. Its verdict: an internal command-line tool today, a trial for a small service |
  | The same three programs from 0.4.0 to the candidate and back | all three, with 13 changed or added source lines and `ledger_service` without a database; all 8 errors in their own code were predicted from the release notes | 2 blockers. `khora build <path>` ignored the pin of the project it names, in 0.4.0 too; and `[permissions] network` holds a raw connect where the notes' summary said it does not, so `ledger_service` answered only 503. A line break in a response header added headers, on both versions. Its verdict: move two of the three |
  | An HTTP service on PostgreSQL under load and faults | 2,875 requests a second at 100 clients; the money was exact in every run, no answer contradicted the database, and nothing leaked over 315 s | 1 blocker, 3 bugs. `SIGTERM` dropped every request in flight, some of them applied; `timeout` around a `transaction` waited for the lock and not the deadline; a complete `match` three constructors deep was refused; `std::db` was wrong about `numeric`. Its verdict: not with the documented recipe |

  Not covered by them: a GUI editor, a container, systemd, a real reverse proxy, TLS to the database, Windows and macOS. No trial ran the installer through a pipe as the page shows it: the stranger downloaded the script and ran it, and the other two unpacked the archive by hand. What rc.4 changes in answer is its CHANGELOG section, and the repeat is needed because it changes how a server stops, which programs compile and which toolchain runs a command.

  **Run again on 2026-12-23, against `v0.5.0-rc.4`.** Three agent trials; the reports are `REPORT.md` in `khora-agents/release/rc4-stranger`, `rc4-upgrade` and `rc4-service`.

  | Trial | How far it got | What it found |
  | --- | --- | --- |
  | A stranger, homepage to uninstall | all 12 steps, but for running the installer and the uninstall command; a log tool matched a Python script byte for byte on 100,000 lines | 2 blockers. `read_text` and `fold_lines` answered that a file under `/proc` was empty, and `fold_lines` refused valid UTF-8 where a character lay across 64 KiB. A trap in a request handler did not say where it happened, and there was no way to read standard input. Its verdict: real, but not for a log tool yet |
  | Three programs from 0.4.0 to the candidate | all three, with seven small edits, each predicted from the release notes; `ledger_service` without a database | no blocker. Two notes made faults of 0.4.0 look smaller than they are, and `khora --version` in a task contradicted the pin. Its verdict: move all three |
  | An HTTP service on PostgreSQL under load and faults | 283,328 answers with none that disagreed with the database, and no seat sold twice | no blocker, 1 bug: clients that never read their answer held every connection. `DbError` did not tell "nothing happened" from "unknown". One run recovered 25 s late after a database crash, 0 of 7 repeats did, and the cause is not known. Its verdict: ship, behind a proxy that buffers responses |

  Not covered by them: the installer through a pipe, Windows, macOS, Alpine, and TLS to the database. What rc.5 changes in answer is its CHANGELOG section. The repeat is needed because it changes what a signature has to say, how files are read, and what a new project is.

  **Run again on 2026-12-26, against `v0.5.0-rc.5`.** Three agent trials; the reports are `REPORT.md` in `khora-agents/release/rc5-stranger`, `rc5-upgrade` and `rc5-service`.

  | Trial | How far it got | What it found |
  | --- | --- | --- |
  | A stranger, homepage to uninstall | all 12 steps, but for the installer through a pipe, the provenance check and the uninstall command; an issue tracker agreed with a Python model on 6,900 random requests | 1 blocker, in every published version: `write_text` and `append_text` reported success on a full disk and lost the data. Rename in the editor left a `const`'s declaration behind and missed names inside `"${..}"`. Its verdict: real, but not for a service that owns data until the first is fixed |
  | Three programs from 0.4.0 to the candidate and back | all three; all 10 errors in their own code were predicted from the release notes, and nothing behaved differently that the notes leave out | no blocker, 2 bugs. A Ctrl-C during `khora build` could leave half a program that every later build refused to replace, new in rc.5; and a file in no package was compiled into the package one stood in, in 0.4.0 too. Its verdict: move all three |
  | A webhook service on PostgreSQL under faults | 34,063 events in the largest run; none that was accepted was lost through a database crash, a frozen server, `SIGTERM` and `SIGKILL` | no blocker, 2 bugs: the pool gave no reason and no log line while PostgreSQL was frozen, and the postgres page miscounted its C functions. A full pool could not be seen, and the client lost the status of an answer with its body. Its verdict: run it, on the thread backend |

  Not covered by them: the installer through a pipe, Windows, macOS, Alpine, and TLS to the database. What rc.6 changes in answer is its CHANGELOG section. The repeat is needed because it changes how files are written, where a build puts its output, and which package a file is in.

  **Run again on 2026-12-31, against `v0.5.0-rc.6`, and to be repeated on `v0.5.0-rc.7`.** Three agent trials; the reports are `REPORT.md` in `khora-agents/release/rc6-stranger`, `rc6-upgrade` and `rc6-service`.

  | Trial | How far it got | What it found |
  | --- | --- | --- |
  | A stranger, homepage to uninstall | all 12 steps; a warehouse service killed 100 times during writes lost none of 14,526 acknowledged changes, and agreed with a Python model on 13,823 requests | 1 blocker, in rc.5 too: `khora build`, `run` and `test` passed what `[lints]` denies, where the Lints page said that `build` fails. A file-size limit killed the program where the rc.6 notes said it raises, and three pages taught that `!` carries a `Result` out. Its verdict: real, for an internal service or a command-line tool today |
  | Three programs from 0.4.0 and five from rc.5 to the candidate | all 11 steps, but for the installer; all 10 errors in their own code were predicted from the release notes | no blocker, 4 bugs, among them an interrupted `khora new` that blocked the next one, and an interrupted `fmt` or `install` that left files for good. Its verdict: move all three |
  | An account ledger on PostgreSQL under faults | 40 database crashes and 40 freezes over both fiber backends; no transfer lost or made twice, and the whole pool back within 2.99 s | 1 blocker, in rc.5 too: `HttpClient` returned answers that break HTTP as `Ok`, one with its body cut short. The postgres pool logged the password when `database` held a URL. Its verdict: run it, once both are fixed |

  Not covered by them: the installer, Windows, macOS, Alpine, and a full disk under the service. What rc.7 changes in answer is its CHANGELOG section. The repeat is needed because it changes which answers a client accepts, and which programs `khora build` refuses.
- [x] This document has been scored against the release candidate itself, item by item, and re-scored at every subsequent candidate. **Done:** Scored against the tree twice now -- #173, and again on 2026-09-03 with every open item checked against what is in the repository and the compiler run wherever a claim could be run. The second pass found four notes that had drifted from the tree: two of Phase 12's named remainders were fixed, the unresolved-name rendering was fixed, and the tracing cookbook it said was missing exists. That is the argument for the item rather than against it -- a gate scored once decays, and the decay is invisible until somebody re-reads it. The tag exists now: `v0.1.0` is `a2f03d1`, and that scoring pass is the one this release was cut from. Three commits landed between the pass and the tag -- `std::log`, this section's own stale note, and the packaging path -- and each updated the entries it touched, which is the discipline the item is asking for rather than an exception to it. A fourth drifted note was found the same way and is fixed above: §17 was still arguing for deferring documentation versioning one commit after it was built. A third read, on 2026-09-22 against `a2593dd`, re-checked the seven open items and the ticked ones the 53 commits since `v0.2.0` touched: two open notes had drifted (§1's 12.9, §2's macOS soak), one ticked note was false (§19's nursery-cancel row), one was overstated (§2's nursery sibling cancellation), and the summary table disagreed with the boxes in fifteen rows. A fourth, on 2026-10-02 against `0b1a240` (`v0.3.0` plus 109 commits), re-checked the five open items and the ticked ones the series touched: none closed, three notes had drifted (§2's soak, §2's safepoints test name, the test counts), and several ticked notes described a `postgres` pool, a stack-overflow handler and an extension that the series replaced. It reopened the item above, which belongs to each release's candidate in turn. This item stays ticked for the pass itself; the re-score at `v0.4.0-rc.1` is still owed. A fifth, on 2026-12-15 against `1d9c6754`, re-checked the six open items (none closed) and found twenty-five ticked notes describing a tree that had moved -- 0.1.0's three targets, the pre-`contain` trap policy, a `/docs/` with no stable entry, a performance page with no numbers -- each rewritten with its evidence; the count did not move. The `v0.4.0-rc.1` re-score was never recorded here. A sixth, on 2026-12-18 against `835a19dd` with the `v0.5.0-rc.1` preparation on top, re-checked the five open items (none closed) and the ticked ones the nine commits since `e9747525` touched: the version-solving note in §13 and the lockfile note in §14 described a `version` key with nothing to resolve against and a branch `rev` nothing moved, the lint count in §1 and §16 was one short after `preview-api`, and §10's monomorphization notes described a build that monomorphized the whole of `std`; each is rewritten with its evidence. That is the read for 0.5.0's first candidate; the next owed is the candidate after it, or 0.5.0. The preparations of `v0.5.0-rc.3` and `v0.5.0-rc.4` did not include one, so it is still owed.

### Definition of public-release ready

Khora is ready for its first public release when a stranger can:

1. understand the language's purpose without reading compiler design records;
2. install a versioned compiler on a supported platform;
3. create, build, test and debug a nontrivial program;
4. use the language's core failure, capability, resource and concurrency model safely;
5. use production-facing facilities such as HTTP, a real database package and tracing;
6. deploy to at least one advertised target through the documented path;
7. obtain version-matched documentation at `khoralang.com`;
8. report a reproducible bug with enough version information for maintainers to investigate it.

If one of those requires direct assistance from somebody who already knows the repository, the public product boundary is not complete yet.

---

## Not required for the first public release

The first public release does **not** require:

- 1.0 source or standard-library stability;
- a large package registry;
- hundreds of third-party packages;
- large-company production adoption;
- perfect feature parity across Windows, Linux, macOS and every wasm/WASI environment;
- every editor to have first-party integration;
- peak HTTP throughput equal to the legacy OS-thread implementation;
- every database engine or observability vendor;
- an editions mechanism before there is evidence that one is needed.

Those are maturity/ecosystem goals. The first release gate is that the language and the boundaries it *does* advertise are real, reliable, documented and independently usable.
