# Roadmap

Working plan for building the Khora compiler. Iterate on this file directly —
it is the source of truth for sequencing, and each phase states the test that
proves it is done.

Scope comes from `docs/project.md`. Where that document is wrong or silent,
`docs/errata.md` records it and this file schedules the fix.

## Decisions taken

`docs/vision.md` states the goal these serve. When a call is ambiguous, that
document breaks the tie — and where two options are otherwise even, its
familiarity rule picks the one a Go, Rust or TypeScript developer already knows.

| # | Decision | Rationale |
| --- | --- | --- |
| A1 | **Thin vertical slice first.** A deliberately small subset of Khora goes all the way to a running native binary before any stage is widened. | De-risks the backend early. A type system with nothing to run behind it hides integration problems until they are expensive. |
| A2 | **LLVM via `inkwell`, no Cranelift.** | Matches the spec, and gets `-O3`/LTO plus mature static-musl and aarch64-darwin linking without building a second backend. Toolchain cost paid in Phase 0.1. |
| A3 | **Salsa from the start.** `khora-hir` and `khora-types` are salsa queries. | Retrofitting incrementality means rewriting every pass. §6.5 wants sub-15 ms LSP responses; that is not a bolt-on. |
| A4 | **Full HKT and typeclasses.** Native `* -> *`, kind inference, instances. | What Rust structurally cannot express. Carries `Traversable`, `Stream` and user abstractions. Note it is justified by *containers*, not by the effect system — see A8. |
| A5 | **Structured concurrency with interruption in v1.** Fibers, cancellation that runs finalizers, `Scope`-bound lifetimes, `Schedule`. | Effect's headline safety property, and §6.4 already assumes it. Retrofitting interruption into a runtime that never had it is close to a rewrite. |
| A6 | **A C ABI foreign boundary**, and libraries written in Khora. | Non-negotiable 6 stands — a language with no libraries loses — but crates.io is the wrong way to meet it. It does not skip the work it looks like it skips: Khora has no byte buffers, so no crate can hand it one, and every primitive a binding needs is needed anyway. The mapping has no bottom either (lifetimes, traits, a second async runtime, a version treadmill), and pointing at Rust's ecosystem sharpens "why not just use Rust". The boundary is the C ABI, which generated code already crosses on every runtime call. `docs/design/ecosystem.md`. |
| A7 | **Developer experience is a product requirement.** Diagnostic quality, compile speed and LSP latency are tested from Phase 2, not polished in Phase 6. | The thesis is "beats Rust's DX". Rust's advantage is mostly cargo, rustc diagnostics, rust-analyzer and clippy. Deferring all of it means we cannot evaluate our main claim until the end. |
| A8 | **Direct-style algebraic effects, not a monadic `Effect<A, R, E>`.** Effects are rows on the signature (`with` / `raises`), discharged by handlers, with fallible calls marked `!` at the call site. Settled in `docs/design/effects.md`. | The spec already specifies Perceus and Leijen/Rémy scoped rows — both Koka, which pairs them with exactly this model. A monadic API fights that substrate. Effect-TS's `Effect.gen`/`yield*` is itself a simulation of direct style, just as `TypeLambda` simulates HKT. Decisively, only direct style lets a non-functional programmer write an effectful `for` loop at all — under a monad it must become a fold. |

### What A8 preserves, and what it costs

The dependency-injection model is unchanged. A capability `{ ledger: Ledger }`
is an effect whose operations are `Ledger`'s fields, so `ledger.get_history(x)`
performs operation `get_history` of effect `ledger`. `Layer` becomes a handler,
`Effect.provide` stays row subtraction, `run_native` still requires an empty
row. Only sequencing changes.

Costs, recorded honestly:

- `std/` and `examples/risk_analyzer` are written in the discarded monadic
  style. They remain valid *syntax* fixtures for the current grammar, but the
  API they show is superseded; they are rewritten once D7 settles the syntax.
- The runtime needs one-shot continuations for handlers — more than a monadic
  interpreter, but substantially the same machinery A5 already requires.
- HKT is less load-bearing than it would be under a monadic model, since there
  is no monadic plumbing to abstract over. A4 stands on containers and
  typeclasses instead.
- Familiarity for Effect developers weakens: the concepts map one to one, the
  syntax does not.

Versions in use: `salsa` 0.28, `inkwell` 0.10 (feature `llvm22-1`), `llvm-sys`
221.0.1, LLVM 22.1.8 from the official `clang+llvm-*.tar.xz` distribution — *not*
the winget package, which lacks the development libraries. See
`docs/llvm-setup.md`.

## Open design questions

These block specific phases. Each needs a short decision doc in `docs/design/`
before the phase that depends on it starts.

| # | Question | Blocks |
| --- | --- | --- |
| D15 | **When Khora needs a core IR.** Today there is one semantic representation — HIR — and everything else is a side table keyed back to it: inferred types, resolutions, effect evidence, the reference-counting plan, borrows, reuse sites, closure layouts, monomorphization substitutions. That is deliberate and it is why the language could move this fast: no second representation drifts. But the tables accumulate, and at some point "HIR plus nine maps" *is* an IR, assembled implicitly and worse than one designed on purpose. The trigger, from an outside review and worth adopting because it is measurable: **introduce a post-typecheck core IR when code generation must reconstruct semantics from three or more independently-computed side tables to lower one ordinary expression.** Not before — a second IR now would be premature — and not by feel, because inertia argues for "not yet" forever. | phase 12 or later; watch it during 10 and 11 |

| ~~D16~~ | **The flow operator, `||>`. Built.** `||> a |> b |> c` is sugar for `fn x => x |> a |> b |> c`, desugared during HIR lowering so nothing past that point knows a flow was written. Spelling settled as `||>` over `fn |> a |> b` despite the visual collision with logical-or; greedy over the pipes that follow it, so `(||> a) |> b` needs its parentheses; the one-stage lint is left to 13.17. `docs/design/flow-operator.md`. | closed |

| ~~D17~~ | **Multiline string literals, spelled with backticks. Built.** The same `STRING_LIT` token as a quoted literal, so nothing past the lexer learned a second spelling; `${...}` interpolates and the source's indentation is stripped, both as recommended. The formatter needed no change — a string is one token — and a test says so, because a formatter that re-indented the inside of one would change what a program means. `docs/design/multiline-strings.md`. | closed |

D13 and D14, the two before it, were both language-surface holes that parsed
and type-checked and then failed somewhere further down. Both are closed
below.

**Closed:**

- **D13** (what `[a, b, c]` denotes) is a **`List`** — `std::core`'s cons list,
  and the literal is desugared into a `List::Cons` chain during HIR lowering.

  `List` is the one of the three sequence types that behaves like a value: it
  is immutable, a `match` can take it apart, and it may cross into a fiber.
  `Array` and `Vector` are buffers a program writes into and neither is
  `Share`, so a literal quietly producing one would be three surprises from one
  pair of brackets. Phase 9.2 also removed the allocation cost of the case a
  cons list is usually criticized for: walking one and rebuilding it allocates
  nothing when it is uniquely held.

  **Desugared rather than typed as itself**, which is why nothing downstream
  needed a case for it: by the time the checker sees one it is constructor
  calls, so inference, monomorphization, reference counting and reuse all work
  on it without being told. `Expr::List` is gone from the HIR. It is also
  exactly what `derive(ToJson)` was already emitting by hand — that expansion
  tried to be the literal's first user, which is how the question was found.

  **`List` must be in scope**, as `Step` must be for a `for` loop, and for the
  same reason: a name the compiler knows and the program cannot see is what
  errata 46 was about. The diagnostic is reported at the brackets and names the
  import, rather than being carried onward as an unsupported resolution and
  arriving as "the type of this expression was never worked out" — the message
  D13 existed to be rid of.

- **D14** (whether `match` tests by equality) is **yes**: a `String` or float
  literal in a pattern compiles to an equality test. It had parsed and
  type-checked for some time and then failed in the backend — accepted through
  two phases and refused in the third, which was the one available answer that
  was clearly wrong. `khora_str_eq` already existed and `==` already compiled.

  Two details are decided with it. A string test **borrows** both sides: the
  scrutinee belongs to the `match` and the literal is a static, so releasing
  either would be wrong in one direction and pointless in the other. And a
  float test is *ordered* equality, so a `NaN` scrutinee matches no literal
  including a `NaN` one — the same answer `==` gives, because a pattern
  disagreeing with the operator would be worse than either answer alone.

  Literal patterns still do not make a `match` exhaustive, which the checker
  already knew before the backend could compile one.

- **D12** (what Khora promises not to break) is decided in
  `docs/design/compatibility.md`: **before 1.0, change carefully and say so;
  after 1.0, a program that compiles keeps compiling and keeps meaning the same
  thing, within an edition, for the life of a major version.**

  The consequential half is what is *not* observable, and it is why this came
  before Phase 9 rather than before publication: when memory is allocated and
  freed, and how much, is not something a program may depend on. Reuse analysis
  exists to change exactly that, and optimizing first would have made an
  accident into a promise. Also unobservable: timing, `Map` iteration order,
  hash values across runs, and the text of any diagnostic.

  **Khora has no stable binary interface and will not have one.** Whole-program
  monomorphization with no dictionary passing means a generic function does not
  exist as code until something calls it at a type, so there is nothing to link
  against. A package ships source; the only stable ABI is C's, at `extern`.

  1.0 is blocked on package identity (10.2) and an audit of everything `std`
  exports — each of which the document names rather than assumes. Declaration
  identity was the third and landed in 8.5.2.

- **D4** (what `[permissions]` enforces) is decided in
  `docs/design/permissions.md`: **the manifest decides what capabilities a
  program may hold, and the capability decides what may be done with it.** The
  first is compile-time and total — a scan of the requirement rows
  monomorphization already computes, which holds transitively through
  dependencies. The second is run-time, because `connect(config.host)` is not
  checkable any earlier and claiming otherwise is claiming to solve halting.

  A missing `[permissions]` table grants everything, categories are
  independent, and `default = "deny"` is the one line that flips it — the
  barrier to entry is nothing until somebody chooses otherwise. Wildcards are
  per-shape: `*` crosses dots in a host and stops at a separator in a path,
  because `*.internal` and `./data/*.json` both have to mean what they look
  like. Parsed and tested in `khora-manifest`; enforcement arrives with the
  capabilities in phase 8.

  The hole it names and does not close: an `extern fn` with no capability row
  reaches the OS with nothing in anybody's signature. The answer is an
  allow-list on `extern` itself, which needs package identity and so belongs
  to 10.2. The row came later: a bodiless `extern fn` needs
  `foreign: Foreign` (`crates/khora-types/src/foreign_calls.rs`).

- **D8** (the FFI contract) is decided in `docs/design/ffi.md`: **a foreign
  function takes and returns scalars and pointers, requires capabilities
  without receiving them, and cannot raise.** Everything else is a Khora
  wrapper's job — which is not a limitation so much as errata 35's rule
  applied to a boundary the user writes rather than one the compiler
  generates, and the compiler now checks it. What remains under 7.3 is `Ptr`
  and how a buffer is lent across, and under 7.2 whether `extern` should be a
  keyword; neither changes the contract.

- **D10** (atomic reference counts) is decided in
  `docs/design/effect-runtime.md` §9: **atomic, with no way to opt out.** The
  forcing argument is not performance but correctness — a spawned fiber shares
  at least the closure it was handed, so a non-atomic count is a data race in
  the first concurrent program anyone writes. And a split is coloring: `Rc`
  versus `Arc` propagates into every signature that touches one, which is the
  one thing Khora's rows exist to avoid, and it would be there to save an
  increment. The cost comes back in phase 9, where an object that provably does
  not escape its fiber uses the cheap operations, chosen by the compiler and
  invisible in every type.
- **D11** (reference cycles) is decided in `docs/design/memory.md` §2, by
  phase 6 making one constructible. A `mut` field is shared by reference, so
  `a.next = b; b.next = a` is a cycle and Perceus stops being complete. A
  tracing collector was ruled out by non-negotiable 5 before this was a live
  question, so what remains is what was predicted: **a cycle leaks, and a weak
  reference breaks one.** The leak is bounded and quiet rather than unsound,
  which is the right failure to have — `khora_live_count` sees it, and every
  leak test in the repository is already watching. Weak references wait for the
  first parent pointer, when the shape of the problem is in front of us.
- **D3** (`Schema::Spec`) is decided in `docs/design/associated-items.md`. Two
  rules. A projection's owner must be *bounded* by a trait declaring the
  associated type — without a bound there is no impl to look it up in, and
  `forall <Schema> . .. Schema::Spec ..` as originally written names nothing.
  And a projection whose owner is still a variable *defers*, retried once the
  body is inferred, because the call's own return type is usually what settles
  it. Not the hardest case in the language after all: the coherence question
  was already answered by one impl per (trait, head), and what was left was an
  ordering problem with the same shape as the effect-row obligations.
- **D1** (handler execution) is decided in `docs/design/effect-runtime.md`. The
  deciding argument is reference counting: multi-shot capture must *copy*
  frames, so every reference in them needs a `dup`, so the runtime needs to
  know which stack slots hold counted pointers — a stack map, which is
  precise-GC machinery arriving through the back door of a language whose fifth
  non-negotiable is that it has no garbage collector. One-shot *moves* frames
  and needs none of it. Khora needs neither yet, because no syntax names a
  continuation.

- **D6** (typeclasses) is decided and implemented: Rust's `trait`/`impl`
  spelling, Rust's coherence rules, static dispatch through monomorphization,
  and higher kinds inferred from how a trait applies `Self`. See
  `docs/design/typeclasses.md`. The `std` trait list is decided there; the
  orphan rule is decided but waits on cross-package resolution to enforce.
- **D9** (imperative constructs) is implemented: `if`/`else`, assignment,
  `while`, `loop`/`break`/`continue` and early `return` all landed in phase 1.6.
  Generic `for` waits on the `Iterator` typeclass in phase 3. See
  `docs/design/imperative.md`.

- **D2** (what `Type.member` means) is decided in
  `docs/design/associated-items.md`. The premise is gone: "universal dot" is
  replaced by `::` for compile-time paths (modules, types, associated items,
  enum constructors) and `.` for runtime projection (fields, method calls), so
  `Effect::map`, `report.risk` and `RiskLevel::Low` are no longer spelled
  alike — errata #13. `::` resolves as module-or-type and never sees a local;
  `.` resolves as field, then item declared against the type. There is no UFCS
  fallback, and a field colliding with an associated item is an error at the
  declaration.
- **D5** (`ask` arity, errata #3) is dissolved by A8 — `ask(:label.op)` does not
  exist in direct style; you call `ledger.get_history(x)`.
- **D7** (effect and handler syntax) is decided in `docs/design/effects.md`:
  `effect` declarations, `with`/`raises` signature clauses, `raise`, `!` on
  fallible calls, `handler for` (whose value has the effect's own type),
  both installation forms,
  `catch`, and effect-row variables in generic signatures. Contexts are rows, so
  composing and overriding services is row update — and there is no layer
  memoization to reason about, because sharing is by name.

---

## Phase 0 — De-risk the environment — **complete**

Two bounded spikes, both landed. Each changed the shape of every crate
downstream, which is why nothing else started until they did.

### 0.1 LLVM toolchain spike — **done**

LLVM 22.1.8 is installed at `~/.llvm/llvm-22.1.8` and
`cargo test -p khora-codegen-llvm --features llvm` emits an object, links it
with `clang` and runs a binary that exits 42. Decision A2 stands: no fallback
needed, and Cranelift is not required.

Four Windows-specific obstacles had to be cleared; all are documented in
`docs/llvm-setup.md`, and the third is the expensive one to rediscover:

1. The `winget`/installer build omits `llvm-config`, the headers and the static
   libs. The full `clang+llvm-*.tar.xz` distribution has them, and needs no
   admin rights.
2. `llvm-config --system-libs` advertises `xml2s.lib`, which the distribution
   does not ship. An inert stub in the prefix satisfies it.
3. **LLVM's Windows libraries are `/MT`; rustc's msvc target is `/MD`.** The
   mismatched CRT heaps make unrelated LLVM calls fault with
   `STATUS_ACCESS_VIOLATION` — it surfaced in three different functions before
   the cause was found. Fixed with `+crt-static` plus a Windows SDK search path,
   which `llvm-sys` then requires.
4. `inkwell`'s default `target-all` references 17 architectures; this build has
   7. Restricted to `target-x86` and `target-aarch64`.

Host target `x86_64-pc-windows-msvc` only. The musl and darwin cross-targets in
§5.1 remain Phase 10.

### 0.2 Salsa spine — **done**

`khora-db` holds the database, the `SourceFile` and `SourceRoot` inputs, and the
first query, `parse(SourceFile) -> Parse`. `khora-syntax` stays salsa-free: it
remains a pure function from text to tree, which keeps it testable and fuzzable
without a database attached.

Salsa inputs are `Copy` handles, so `SourceFile` doubles as the `FileId` the
rest of the compiler will pass around; no separate id type is needed.

`khora check` was rewired to go through the database rather than parsing files
directly. One code path, not two — a separate CLI path would have drifted from
the one the language server uses, invisibly.

Two things fell out worth recording:

- `Parse` now derives `PartialEq`, which lets salsa *backdate* a reparse: an
  edit that produces an identical tree invalidates nothing downstream. Green
  nodes are hash-consed, so the comparison is cheap.
- `salsa::SalsaValue` accepts any `'static` value through a fallback, so rowan's
  `GreenNode` needed no manual implementation.

**Exit criterion met**, and asserted by `crates/khora-db/tests/incremental.rs`:
editing file B does not reparse file A. Four further tests cover caching,
backdating, and independence from `SourceRoot` changes.

---

## Phase 1 — Front-end completeness and effect design

Independent of Phase 0; can proceed in parallel.

- **1.1 `test` and `bench` declarations — done.** `test "name" { .. }` and
  `bench "name" { .. }` per §6.4.
- **1.2 Manifest parser — done.** `khora-manifest` covers §4.1 in full. Unknown
  keys warn rather than abort, each with a line and column, so an older
  toolchain degrades instead of refusing a newer manifest.
- **1.3 `khora fmt` — done.** `khora-fmt` normalizes indentation, spacing,
  blank-line runs and import lists, and **preserves the author's line breaks**
  rather than reflowing. That is what makes it idempotent and token-preserving,
  both asserted by property tests. It refuses to touch a file that does not
  parse.
- **1.4 Decide D2 — done.** `docs/design/associated-items.md` is decided: `::`
  for compile-time paths, `.` for runtime projection, no UFCS, and a field
  colliding with an associated item is an error at the declaration. Phase 2
  needs only the two `::` cases (module paths and variant constructors), so 2.1
  is unblocked without settling how associated items are *declared* — companion
  namespace or `impl` block — which is better decided alongside typeclasses in
  Phase 3.
- **1.5 Implement D7.** `docs/design/effects.md` is written and decided. Extend
  the grammar with `effect`, `with`, `raises`, `raise`, `!`, `handler for`,
  `catch` and `context`, then rewrite `std/` and `examples/risk_analyzer` in
  direct style. This supersedes the monadic API those files currently show.
- **1.6 Imperative constructs (D9).** `if`/`else`, assignment to `let mut`,
  `while`, `loop`/`break`/`continue`, early `return`. All self-contained grammar
  and lowering work. `if` should go first — it is a one-evening change and its
  absence is a daily papercut. Generic `for` waits for Phase 3; see
  `docs/design/imperative.md`.

**Exit:** corpus and manifests parse; `khora fmt --check` clean on the corpus;
property tests show `fmt(fmt(x)) == fmt(x)` and that formatting preserves the
non-trivia token stream; `std/` reads in direct style.

---

## Phase 2 — Vertical slice: Khora Core to a native binary — **complete**

`khora build examples/core_demo` produces an executable that prints 48, 55 and
25 and exits 0. Every allocation is freed, asserted by a test reading the
runtime's live counter, with a positive control so the check cannot pass
vacuously.

The milestone. A subset chosen to exercise every stage while excluding
everything hard.

**In:** modules; top-level monomorphic `fn`; `Int`, `Bool`, `String`; `let`;
arithmetic and comparison; user ADTs; `match` with constructor, literal and
wildcard patterns plus guards; calls; `|>` and `_`.

**Out:** effects, rows, generics, typeclasses, closures, records, cross-package
imports.

- **2.1 `khora-hir` — done.** Module graph, item collection, name resolution
  (per D2), body lowering with arena-allocated expressions and patterns, pipe
  and placeholder desugaring, lexical scopes. All salsa queries, each reading
  one file.

  `match` is *not* compiled to a decision tree here, contrary to what this item
  originally said. Exhaustiveness and reachability (2.2) are computed by
  Maranget's usefulness algorithm over a pattern matrix, and the decision tree
  is compiled from that same matrix — building the tree first would mean
  reconstructing the matrix in order to check it. HIR keeps the arms as
  written and the tree is compiled nearer codegen, which is what rustc does.
- **2.2 `khora-types`.** Monomorphic checking plus exhaustiveness and
  reachability over the decision tree.
- **2.3 `khora-perceus`.** Uniform boxed representation, `dup`/`drop` at scope
  boundaries. Reuse analysis deferred to Phase 9.
- **2.4 `khora-rt`.** New crate: allocator shim, RC header, `khora_alloc`,
  `khora_dup`, `khora_drop`, `print`. Static library.
- **2.5 `khora-codegen-llvm`.** HIR plus RC ops to LLVM IR to an object, linked
  against `khora-rt`.
- **2.6 Diagnostic harness (A7).** Snapshot tests over rendered diagnostics, so
  message quality is a tracked regression surface from the first error the
  compiler can emit — not a Phase 10 cleanup.

**Exit:** `khora build examples/core_demo` produces an executable that runs,
prints the expected output and exits 0; a counting-allocator test asserts every
allocation is freed; diagnostic snapshots are committed and reviewed.

---

## Phase 3 — Generics, HKT and typeclasses

Algorithm W with occurs check and let-generalization, extended with a kind
system. Const generics as `Type::Const`. Typeclasses with instance resolution
per D6. Monomorphize in HIR before codegen so abstraction costs nothing at
runtime.

Also lands the `Iterator` typeclass and generic `for x in xs`, which was held
back from Phase 1 so the loop form is designed against the real protocol rather
than a `List` special case.

Done so far: inference and unification (`khora-types::unify`), monomorphization
by reachability (`khora-types::mono`), const generics as `Type::Const`, tuple
types, and traits with kinds, coherence and static dispatch
(`khora-types::traits`). Tuples arrived alongside const generics rather than on
their own schedule because a tensor shape is written `(M, K)`: without them the
shape argument typed as `Unknown`, which accepts anything, so the exit criterion
could not have been met honestly.

`for x in xs { .. }` is desugared in the front end to `loop`, `match` and
assignment over `Iterator::next`, so the checker, the reference-counting plan
and the backend need no notion of it. The protocol is
`fn next(self) -> Step<Self, Self::Item>` rather than Rust's
`fn next(&mut self) -> Option<Item>`: Khora has no mutable references and no
mutable fields, so the mutating shape is not available to express. What a
developer writes is the familiar loop; the protocol underneath is Khora's own.

`std::core` is written and type checks: `Ordering`, `Eq`/`Ord`/`Show`,
`Option`, `Result`, `List`, `Step`/`Iterator`/`Range`, and
`Functor`/`Applicative`/`Traversable` with `traverse` for both `Option` and
`List`. `the_standard_library_type_checks` runs it as one compilation so
cross-module imports resolve.

`std` is usable: `khora build <dir>` compiles every module in a directory into
one binary, and `a_program_runs_against_the_real_standard_library` builds a
program against `std/core.kh` itself — `for` over std's `Range`, std's generic
methods instantiated at the use site, a closure handed to std's `fold`, and
trait dispatch on a std impl.

Compilation is **whole-program**, not separate. A generic function is compiled
by substituting its type arguments into its body, so every module's source has
to be present at once — the constraint C++ templates and Rust generics have
too. A symbol therefore carries the module that *defines* it, so two importers
of one instantiation agree on a name and it is emitted once. Whether a compiled
artifact could ever stand alone is D12, and the answer is no:
`docs/design/compatibility.md` decides that Khora has no stable binary
interface and will not have one, because a generic function does not exist as
code until something calls it at a type. A package ships source.

`traverse` needed three things beyond ordinary generics, all of which landed
together: higher-kinded unification (solving `Self<A>` against `Option<Int>` as
`Self := Option` and `A := Int`), trait functions with no receiver so `F::pure`
can produce a container out of nothing, and method dispatch on a value of type
`F<B>` where `F` is a bounded parameter. The result is the single best
regression test in the repository — it exercises higher kinds, bounded
parameters, receiverless trait functions, closures through a recursive generic
call, and per-instantiation static dispatch, all at once.

Closures landed here rather than in a phase of their own: they were listed
under phase 2's **Out** and no later phase picked them up, yet `traverse` takes
a function argument and cannot be written without them. A closure is a heap
object holding its code pointer and its captures, under the same header as
every other value, so reference counting covers it with no new machinery. A
named function used as a value becomes a closure that captures nothing and
forwards.

`Iterator` and `for` need only what is already here: `for x in xs { .. }`
desugars to `loop` over `next()`, and `loop`, `match` and `break` all landed in
phase 1.6. `for` becomes a hard keyword at that point, as noted where it is
declared contextual in `crates/khora-syntax/src/kind.rs`.

**`traverse` is still blocked, on higher-kinded unification.** Its signature
reads `(self: Self<A>, f: (A) -> F<B>) -> F<Self<B>>`, where `F` is a type
*variable* applied to an argument. Declaring that already works — the trait
above type checks — but calling it does not: solving `F<B>` against `Option<Int>`
means deciding `F := Option` and `B := Int`, and `Type::Applied` currently holds
its head as a fixed name rather than something the unifier can solve. This is
the restricted higher-order unification every language with higher kinds
implements, and it is the last piece phase 3 needs. See `docs/errata.md`.

**Exit:** `matmul` with a mismatched shared dimension is a compile error naming
both dimensions **— met**; instance resolution errors name the missing instance
**— met**; a `traverse` written once works over `Option`, `List` and a user
type **— met**, see `traverse_works_over_three_containers` in
`crates/khora-codegen-llvm/tests/compile.rs`; `for` iterates a user-defined
type **— met**, see `a_for_loop_iterates_a_user_defined_type`.

---

## Phase 4 — Effect rows and handlers

- **4.1 Decide D1 — done**, in `docs/design/effect-runtime.md`. The framing
  turned out not to fit: the decided syntax has no `resume`, so every handler
  is tail-resumptive by construction and nothing can name a continuation.
  Effects therefore split into three mechanisms rather than one runtime —
  capabilities are evidence passed as parameters, failures are tagged returns
  checked at `!`, and suspension belongs to fibers in phase 5. None of it needs
  a stack segment, an unwinder, or a stack map.
- **4.2 Scoped row polymorphism — done** for signatures. `Type::Row` with
  Remy-style unification: shared labels agree, and whatever one side lacks has
  to fit through its tail. A call's row must be *subsumed* by the enclosing
  function's rather than equal to it, which is what lets a caller providing
  `{ ledger, ai }` call something needing only `{ ledger }`. No clause means
  the closed empty row, so an entry point is checked without annotating it.
  Row subtraction for handler installation lands with 4.3a. D3 still open.
- **4.3a Capabilities as evidence — done.** An `effect` is a record of
  closures, a `with` clause is extra parameters appended in label order, and
  installing a handler is a block of `let`s. No handler stack, no dynamic
  lookup, no stack map. Row subtraction falls out: a requirement raised inside
  a `with` block is discharged by it rather than reaching the signature.
- **4.3b Tagged returns — done.** A function whose `raises` row is non-empty
  returns `{ i1, i64 }`: the tag, and the payload as a word — one word is
  enough because every Khora value is word-sized. `raise e` releases what the
  frame owns and returns with the tag set; `f()!` reads the tag and branches,
  and the error path releases and re-returns. An uncaught raise reaching the
  entry point is a failing exit. A fallible call *must* be marked, so the
  branch is always where the source says it is. No tables, no personality
  routine, no unwinder — a raise is a return with a tag.
- **4.3c `catch` — done.** `f()! catch { .. }` handles part of the error row
  and subtracts exactly the error *types* its arms name. It is not a `match` on
  a result: it compiles to the branch `!` already emits, with the named types
  diverted to the arms and the rest returned onward. Naming a type commits to
  all of its variants, since a half-handled type would have to be both
  subtracted and left in. Discriminating them at runtime is what widened the
  tagged return to `{ i32 which, i64 payload }` — see
  `docs/design/effect-runtime.md` §2.
- **4.5 Effect rows on function types — done** in the type system. A function
  value's type is `(A) -> B with 'r raises 'e`, so naming an effectful function
  no longer charges its requirements to whoever wrote the name: they travel
  with the value and are charged where it is called. `List::map(analyze)`
  working is what `docs/design/effects.md` calls the single largest ergonomic
  difference from a monadic design. Calling *through a value* checks the same
  as calling by name, since the rows come from the callee's type rather than
  from a signature looked up by name.

  The backend follows the same rule. A closure's calling convention is read
  off its *type* the way a named function's is read off its signature:
  evidence appended in label order, a tagged return when the error row is not
  empty, and an adapter that forwards both. So one function value can be
  mounted once and served by two different handlers, which is what putting the
  requirement in the type buys over capturing it where the name is written.
- **4.4 Handler composition — done.** A service built on other services is a
  function returning a handler with a `with` clause of its own, which needed
  nothing new: a handler is a record, so building one is calling a function.
  Merge is a row with two labels — one `with` block installing both. Building a
  handler can raise, which is the region's failure rather than the served
  computation's. `Handler<E>` is gone: an effect's name is the type of its
  handlers, so `with { db: Db }` and `fn postgres_db() -> Db` agree without a
  wrapper to unwrap.

**Exit: the reference application typechecks — met *except for one thing*, and
the exception was found late.** Pinned by
`the_reference_application_type_checks_but_for_one_thing`. An unhandled
capability is rejected with a diagnostic naming the absent label and the
function that required it — **met**.

The correction is worth making plainly. This read as met for a long time
because `ai.extract` is declared `forall <A: Extract> . (Prompt, A::Spec) -> A`,
the checker had nowhere to put the `A`, and the `Unknown` it produced agreed
with everything downstream. The `Unknown` audit in 8.3a is what turned that
silence into a sentence — the same way entry 24's test was green for the wrong
reason. Everything else in the program fits; that one construct has no decided
meaning.

Serving a request needs real I/O and a backend that can build a value out of an
effectful function; both belong to phase 5 and after.

Three holes turned up only once a whole program was checked at once, each of
them a place where something arrived as `Unknown` and was therefore accepted:
an imported `effect` brought neither its type nor its operations, `with Mock`
installed nothing at all because a named context is not a record literal, and a
bare `'r` in type position parsed as no name.

---

## Phase 5 — Structured concurrency

Fibers, cancellation that runs finalizers, `Scope`-bound resource lifetimes,
`Schedule` policies.

- **5.1 Regions and finalizers — done.** A region is a reference-counted object
  whose release runs its finalizers, in reverse. That makes every path that
  ends a region a path that releases a binding, and code generation already
  emits all of them — the end of a block, an early `return`, a raise passing
  through. No new rule about unwinding, and no second notion of a scope beside
  the one Perceus has. The root region ends after `main` returns, on the
  failing path too. `docs/design/effect-runtime.md` §10.

  `Scope`'s operation became `defer: (() -> ()) -> ()`, with `acquire` an
  ordinary generic function on top. A handler's fields are closures and a
  closure is monomorphic, so an operation cannot quantify over a type — and it
  should not: the effect decides where finalizers go, and the rest is a library
  function anyone could have written.
- **5.2 Cancellation as an injected raise — done.** A cancellation travels on
  the same tagged return an error does, under a `which` no error type can be
  assigned, so `catch` cannot swallow it, no row grows because of it, and the
  unwinding is the unwinding that already existed. The promise holds: **a
  computation can only be interrupted at a point the source marks with `!`**,
  and every region between the mark and the root runs its finalizers on the way
  out. A cancellation reaching the entry point exits 130, which is what a shell
  already means by interrupted. `docs/design/effect-runtime.md` §6.

  The flag is process-wide until fibers make it per-fiber; nothing in generated
  code reads it directly, so that is a change inside the runtime.
- **5.3 Fibers — done.** `docs/design/fibers.md`: a fiber is
  a stackful coroutine multiplexed onto worker threads, and the first
  implementation makes each one an operating-system thread. Not a hedge — the
  same argument as D10. A program sees `spawn`, `join`, `cancel` and a nursery,
  is correct under either implementation, and cannot tell which is running
  except in how many fibers it can afford.

  A state-machine transform is rejected outright rather than deferred: it is
  the one option that would have to be designed into the compiler now, and it
  buys speed at the cost of the property the language is for.

  **Built:** `spawn`, `join`, `cancel`, and a cancellation flag that is now one
  per fiber rather than one per process. The structured half came free —
  releasing a fiber handle *joins* it, so a fiber cannot outlive the binding
  that holds it, on every path out including a raise. Nobody writes `join` and
  nothing can escape. That is 5.1 paying for itself a second time, with no part
  of it designed for this.

  **A fiber root absorbs a cancellation.** The spawned thunk is
  `() -> () raises 'e`, so the runtime reads how the fiber ended and a
  cancellation stops *that fiber* rather than the program. The rule reads the
  same from a fiber's side as anywhere else: a fiber with no error row has no
  channel to be interrupted on, and runs to its end.

  **A nursery is a value whose release stops what is still running.** So a
  fiber cannot outlive the block that spawned it on any path out, and nobody
  writes the cancel. The two endings — wait for the children, or cancel them
  and then wait — needed no way to ask which happened: the normal path waits
  *before* the release, so the release only ever runs on the other one.

  **Left for later, on purpose.** The coroutine itself: fibers are threads
  until there is a scheduler, and that is a change inside `khora-rt` that no
  program can see. And failure *propagation* — a child's error goes to stderr
  because the parent has nowhere to put it, which is a mutable cell and
  therefore D11.
- **5.4 `khora test` — done.** A `test` block lowers to an ordinary function
  body, which means it is *checked* — it was not before, and the reference
  application's tests had been quietly wrong for some time as a result — and
  everything the language can do works inside one with no special cases. Its
  error row is open, because an error escaping a test is a failing test rather
  than a program that does not compile.

  `khora test` compiles the program with a different entry point and gives each
  test a fiber of its own. Tests are the first thing anyone writes that is
  embarrassingly parallel, and a test that only passes when it runs alone is a
  test that is lying. `docs/design/testing.md`.

  `assert` needs no `!`, and only inside a `test` block: every test framework
  the audience knows ends the test on a failed assertion without annotating it,
  an assertion is the one place a reader of a test already looks for control
  leaving, and the bend is bounded by refusing `assert` anywhere else.
- **5.5 `Schedule` policies — done**, and in Khora rather than in the
  compiler, which was the claim worth checking. `retry` and `repeat` are
  ordinary functions over `attempt`, and a schedule is a record.

  `attempt` is the one new primitive: it turns the error channel into a
  `Result`, which `catch` cannot do because `catch` names constructors and this
  names none. It is also what makes retrying possible at all — a policy that
  runs a computation again cannot know what the computation was doing.

  Getting there needed `raises E` with `E` a type parameter to work, which it
  did not: an error row's label *is* its type's name, so an entry whose type is
  a fresh variable has no label to be matched by. Such an entry now matches by
  position among the leftovers, and substituting or solving it relabels.
  `docs/design/effects.md`.

  A schedule carries no clock. One that does needs I/O, and a policy that can
  be read, compared and tested without one is worth having first.

**Exit — met.** A canceled fiber runs every finalizer in scope, verified by
`a_canceled_fiber_runs_every_finalizer_and_stops_only_itself` in
`crates/khora-codegen-llvm/tests/fibers.rs`, which pins the other half of what
"stops" has to mean as well: the program carries on. And `khora test` runs
isolated fibers across cores, pinned by
`crates/khora-codegen-llvm/tests/testing.rs`.

---

## Phase 6 — The values a library needs

Nothing above this can be judged until it exists. The whole type universe today
is `Int`, `Bool`, `String`, `()`, ADTs and tuples, which is enough to write a
compiler test and not enough to write a hash map. Every item here was on the
critical path whatever the ecosystem strategy turned out to be — which is the
argument that settled A6.

- **6.1 D11, mutable fields, and what may cross a fiber — done.** The widest blocker in
  the language: no hash map, no buffer, nothing that accumulates. It has already
  cost real work — a nursery cannot hold a child's error, and `retry` needed a
  runtime counter to be testable.

  **Decided.** A mutable field is *shared by reference*: two bindings to one
  record see each other's writes, which is what a hash map needs and what a Go,
  Rust or TypeScript reader expects a struct field to mean. Requiring an
  explicit cell instead would be importing `RefCell`, which exists in Rust to
  work around a borrow checker Khora does not have.

  That makes cycles constructible, so **D11 resolves as it was predicted to**: a
  cycle leaks, and a weak reference is what breaks one. The DAG invariant that
  made Perceus provably complete ends here, deliberately, and
  `docs/design/memory.md` §2 says so while it is still true.

  **And a mutable value cannot be captured by a spawned fiber.** Refcounts are
  atomic (D10) so *sharing an immutable value* across fibers is already safe,
  but nothing is mutable yet, so a data race is currently not expressible —
  shipping mutation without this rule would ship Go's problem into a language
  that does not have it. Khora can afford the rule cheaply because there is
  exactly one place a value crosses a fiber boundary: the captures of a spawned
  closure. One structural, transitive property, checked in one place, over a
  list the checker already publishes. No lifetimes and no borrow checker,
  because there are no borrows.

  `Shared<A>` — the synchronized thing that *can* cross — waits for phase 7 or
  8, where there is I/O worth parallelizing and a channel may turn out to be the
  better primitive. Until then a nursery whose children all write into one
  collection is rejected. That is real friction and it is the honest cost of
  the rule.
- **6.2 Fixed-width integers, and bytes — done, except for strings.** `U8`,
  `U16`, `U32`, `U64`, `I8`, `I16` and `I32`. `I64` is not among them: it is a
  second spelling of `Int`, because two 64-bit signed integers would mean a
  conversion between them that can never fail and never does anything.

  Everything is at the type's own width, which is the only thing that makes any
  of it worth having: a `U8` addition traps at 255 rather than 2^63, `255 < 100`
  is false because an unsigned type compares unsigned, and `>>` brings in zeros
  for an unsigned type — the logical shift `Int` could never express. An
  `Array<U8>` is **one byte per element**; the array header carries the stride,
  and a byte buffer that cost eight bytes a byte would not be one. FNV-1a over
  a byte array is in the tests, which is the first real hash in this repository.

  A literal takes the type being asked of it — `let b: U8 = 65`, the `56` in
  `U8::wrapping_add(b, 56)`, and the `0` in `Array::new(4, 0)` when the binding
  says `Array<U8>`. It is a hint rather than a demand, re-armed only where a
  type passes through unchanged, so the `0` in `array[0]` stays an index. The
  sign is part of the literal too: `-128` is an `I8` even though `128` is not.

  Conversions are explicit and go through `Int` — `U8::of` traps, `U8::wrapping`
  truncates, `U8::to_int` goes back — which is four methods per type instead of
  one for each of the forty-two ordered pairs. `docs/design/numbers.md` has the
  reasoning.

  Two older bugs came out of it, both silent: a `let` annotation was parsed and
  then ignored (errata 36), and a row entry's label went stale when its variable
  was solved from outside the row (errata 37). A third was in the test harness
  rather than the compiler — every test binary now builds the runtime archive it
  links, because one of them doing it was a race the others sometimes lost
  (errata 38).

  **Overflow traps, in every build.** Swift's answer rather
  than Rust's: a program that passes its tests and then wraps in production is
  the failure worth spending a branch to prevent, and two behaviors put the
  difference where it is most expensive to find. LLVM's `with.overflow`
  intrinsics return the result and the flag together, so the check is a branch
  the optimizer can usually see through, and phase 9 can remove many of them.

  `/` and `%` trap as well, on a zero divisor and on the minimum over minus
  one. Both are undefined in LLVM and both fault on hardware with no message
  attached, so a trap that names the operation is strictly better whatever the
  eventual answer is — and whether a division by zero should *raise* rather
  than trap is still open, because a divisor off a socket is data rather than
  a mistake. `docs/design/numbers.md` has the argument; `Int::checked_div` is
  probably where it lands.

  `Int::wrapping_add` and its siblings are how you ask for the other thing, by
  name, in the places that genuinely want it — a hash, a checksum, a PRNG. The
  bit operations landed with them, which is what let the hash map stop
  apologizing for its hash.

  `^`, `&`, `|`, `<<` and `>>` are five new tokens and `>>` has to be told
  apart from the end of two nested type arguments. Not hard, and not what a
  hash function was waiting for.

  Methods rather than operators for the bit operations, and the same seven
  operations exist on every fixed-width type — `docs/design/numbers.md` has the
  table and why it reads like one.

  **A string's bytes**, finally. `String::byte_length`, `String::byte` and
  `String::bytes` — named for bytes because a `String` is UTF-8 and a `length`
  that quietly meant characters would be wrong for half its callers and silent
  about which half. `+` on two strings works now too; it had been declared and
  unimplemented since phase 2.

  There is deliberately no `String::from_bytes`. Going the other way has to
  answer what happens to bytes that are not UTF-8, and the honest answer is a
  `Result` rather than a trap — bytes off a socket are data, not a programmer's
  mistake. That wants the error channel wired into an intrinsic, which belongs
  with phase 7 rather than being decided in passing.
- **6.3 Floats — done.** `Float` is IEEE-754 double precision: `f64` in the
  backend, a decimal literal in the grammar, `+ - * /` and the six comparisons.
  No overflow trap, because IEEE arithmetic reaches infinity rather than
  wrapping — the opposite of the integer rule, for a reason rather than by
  oversight.

  **`Float` implements neither `Eq` nor `Ord`, and that was decided rather than
  asked.** `==` and `<` are *primitive* on floats and mean what IEEE says, which
  is what every reader coming from Go, Rust or TypeScript expects; but `Eq` in
  `std::core` is an equivalence, and `NaN == NaN` being false means a
  law-abiding `Eq` cannot include `Float`. The operator is primitive; the trait
  is for lawful equality. Khora can afford the split without Rust's second trait
  because `==` never went through `Eq` to begin with. The cost is real and
  intended: no `Float` keys in anything that hashes.

  **No implicit promotion.** `1 + 2.0` is an error — the left operand decides
  which arithmetic is happening and the right must match. Go and Rust both do
  this, and it is what stops a rounding surprise from being invisible.

  `docs/design/numbers.md` carries the reasoning for this and for the overflow
  rule above. `Float32` is not here; one float type is enough until `std::ai`
  needs the other.
- **6.4 Arrays — done**, and taken before 6.2 and 6.3 because the phase's exit
  is a hash map and arrays are what block it. Contiguous, fixed-length,
  bounds-checked; `List` is a linked list, which is the wrong shape for almost
  everything and the wrong shape for reuse analysis to pay off on.

  Fixed length because growing is a *library* question, and it turned out to
  be one with a wrinkle. `Vector<A>` is in `std::core` now, but it is
  `{ mut items: Array<A>, mut len: Int, mut wanted: Int }` — `Array::new`
  wants a value to fill with and an empty vector has none, so the backing
  array could not be made at all until `Array::empty()` was added beside it.
  The third field is what keeps `with_capacity`'s promise in the meantime. See
  the "Not yet" entry, which carries the mistake that came first.

  Allocation and release are runtime calls, because both need the length at run
  time. Reading an element is a bounds check and a load, because the layout is
  a contract with the code generator rather than something the runtime hides.
  An index outside the array stops the program and says which index and what
  length — the same reasoning as trapping on overflow.

**Exit — met, and then met properly.** `Map<K, V>` is in `std::core`, written
in Khora: an array for the buckets, a `mut` field for the count, and a
recursive ADT for each chain. Sixty inserts followed by sixty removals leave
the live-object count at zero —
`a_round_trip_of_inserts_and_removals_leaves_nothing` in
`crates/khora-codegen-llvm/tests/hashmap.rs`.

Its key is **any type with a `Hash`**, which is what the bytes were for. `Hash`
is a trait in the standard library requiring `Eq` — equal values must hash
equal, or an entry can be inserted and never found — and `impl Hash for String`
folds FNV-1a over the bytes, in Khora. `Float` is not an instance, because it
is not an instance of `Eq`.

Getting there needed a compiler fix: a bound on an *impl block*'s type
parameters parsed and then meant nothing, so `impl<K: Hash, V> Map<K, V>` was
told `K` had no bounds (errata 39). `the_standard_maps_keys_can_be_strings` in
`tests/modules.rs` runs against the real `std/core.kh`, and includes a key
built at run time so the lookup cannot be matching on a pointer.

One thing the map is still honest about: its keys are `Int`. There are bytes
now, and an `Array<U8>` is packed, but nothing turns a `String` into one — so
hashing a string is the piece still missing rather than the bytes themselves.
The hash itself is no longer an apology — once wrapping multiplication and the
bit operations landed, `Map::slot` became a Fibonacci multiply and an xor-shift,
which is what a hash is supposed to look like.

---

## Phase 7 — The foreign boundary

Per A6 and `docs/design/ecosystem.md`. Small, because the boundary already
exists: every runtime call generated code makes is a C ABI crossing, and the
rule for what may cross was settled the hard way in errata 35.

- **7.1 D8 — decided, in `docs/design/ffi.md`.** In one line: *a foreign
  function takes and returns scalars and pointers, requires capabilities
  without receiving them, and cannot raise; everything else is a Khora
  wrapper's job.*

  **And the compiler now holds to it.** A function declared without a body is a
  foreign function, and its signature is checked where the call is generated: a
  parameter or return the C ABI cannot carry is an error naming the type and
  the reason. Before this, `fn f(p: Pair) -> Int;` compiled and handed a
  reference-counted heap object to C — only the missing symbol stopped it, and
  a symbol that happened to exist would have been worse. That is errata 35's
  rule turned from a lesson into a check.

  `raises` on a foreign declaration is refused, and for the better of the two
  available reasons: a fallible function returns the very aggregate errata 35
  says must not cross, and *C has no error channel* — it has a return value
  that means something, differently in every library. The three lines that turn
  a negative return into a raise are written in Khora, where a reader can see
  which convention this one uses.
- **7.2 Effect clauses on a foreign declaration — the capability half is
  done.** **A `with` clause on a foreign function is a permission, and nothing
  is appended to the call.** A C function has no use for a Khora record of
  closures, but the requirement is worth everything: nothing can open a file
  without holding `Fs`, and `Fs` is not something a function can conjure — it
  comes from `main`, through every frame that needs it, visible in every
  signature on the way. That is D4's teeth, with no runtime check and no
  sandbox.

  A foreign function is opaque, so its row is a promise the compiler takes on
  trust and then enforces on every caller. Which is the argument for bindings
  to the operating system living in the standard library, reviewed once,
  rather than being written afresh in every package.

  **`extern fn` says it out loud.** A function without a body used to *be* a
  foreign function, silently — the same trap as errata 36 and 39, with the
  worst possible symptom: a misspelled name became a C symbol nobody defines,
  and the only sign was `undefined symbol` from the linker. Now there are three
  kinds of declaration and they are three things: a Khora body, an `extern fn`
  that is a C symbol, and a bodyless `fn` that is a promise nobody has kept
  yet. The last is still allowed — `std::net::http` is nothing but those — and
  refused at the *call*, in a sentence that names the function and suggests the
  keyword.

  Almost every language with an FFI makes you say it: Rust's `extern "C"`,
  TypeScript's `declare`, C#'s `extern`, Java's `native`, Kotlin's `external`,
  Zig's `extern`, Haskell's `foreign import`. Go allows the bodyless form but
  refuses it unless the package really contains assembly. C is the one place a
  bodyless declaration silently means "elsewhere", and C is where the
  undefined-symbol experience comes from.

  Contextual rather than reserved, on the principle the keyword audit
  established: it costs nothing here, and adding the word cannot break a
  program already using it.
- **7.3 Foreign resources as counted values — done, and it needed nothing.**
  `acquire(value, release)` registers a release with the enclosing `Scope`, a
  `Scope` is a region, and a region runs its deferred work on every way out.
  So `acquire(open_file(path), fn f => { fclose(f); })` closes the file on
  every path out including a raise passing through — not because a file is
  special but because everything is a counted value and this is what counted
  values already did.

  `a_file_is_closed_on_the_error_path` does not take Khora's word for it: the
  program opens a real file, registers the close, raises, and lets the raise
  leave the region; then the *test* deletes the file, which Windows refuses to
  do while a handle is open.

  **`Ptr` exists now**: a C `void *`, opaque, not counted, not dereferenceable,
  and never a pointer into Khora's own heap. `Ptr::null` and `Ptr::is_null` are
  the whole of what it can do. Since nothing turns a Khora value into one, a
  dangling `Ptr` is not something the language can express — every pointer that
  exists came from the other side.

  **A buffer is lent by `with_data`**, which hands a body a `Ptr` and a count
  for the duration of the call and no longer. The bound is a call because no
  other bound is right: a bare `data(self) -> Ptr` is a dangling pointer the
  compiler creates for you, since Perceus releases the array at its last use —
  the `data` call itself — and no scope is right for all of a straight line, a
  branch and a loop body. The array is released by a scope rather than by a
  statement after the call, so a body that raises does not leak it; errata 34,
  for the third time. Only an array of numbers can be lent, because an array of
  Khora objects holds counted pointers and handing those across is the mistake
  the boundary exists to prevent.
- **7.4 Syscalls — files done, sockets blocked on something else.** `fopen`,
  `fread`, `fclose` and `strlen` are ISO C: the same names on every target
  Khora has, and `FILE *` is exactly what `Ptr` is for. `tests/files.rs` reads
  a real file into an `Array<U8>` with no Rust anywhere in between, from seven
  declarations.

  `String::with_c_string` is what made it possible — every C function taking a
  string takes a `const char *` and finds the end by looking for a zero, and a
  Khora string knows its length instead. A copy, necessarily, living exactly as
  long as the call.

  **A socket is not ISO C** — it is Winsock or it is Berkeley sockets, and the
  two do not even agree on what a socket *is*. Choosing between them is no
  longer the obstacle, though: see 7.5. What remains is writing them, which is
  a `std::net` and therefore phase 8's.
- **7.5 One target's files at a time — done.** A source file whose name ends in
  `_windows`, `_linux`, `_macos` or `_posix` is compiled only on those targets,
  so two files may declare the same module and at most one is ever in the
  build.

  Go's rule, for Go's reasons. An `#[if(windows)]` attribute would put two
  targets' code in one file — every reader reads both, the compiler parses
  both, and a third target grows a nest of conditions in the middle of
  otherwise ordinary code. A suffix keeps each target's version whole and
  readable on its own, and makes *which files did this build use?* a question
  `ls` can answer. It deliberately cannot make a *fragment* differ: if two
  targets share ninety per cent of a file, the other ten belongs behind a
  function they both call.

  A file named outright on the command line is read whichever target it names,
  because asking for a file by name is asking for it.

**Exit — the file half is met.** Read a file, from Khora, with the file closed
by the region that opened it, on the error path as well as the ordinary one:
`tests/files.rs`. Writing it to a *socket* now waits only on somebody writing
`std::net`, which is phase 8.

---

## Phase 8 — A standard library worth using

The first real test of whether Khora is pleasant to write libraries in, which
is a question no amount of compiler work answers. Collections, strings and
encoding, JSON, time, logging, and HTTP over the syscalls from phase 7 —
everything a normal program touches, written in Khora and generic over its
effects.

- **8.1 `std::fs` — done, and it is the answer to the question above.** The
  whole module is written in Khora: the C conventions, the region that closes
  the file, the effect that gates access to it.

  Two layers, and the split is the point. *Inside* are the foreign declarations
  and the code that gets their conventions right — a null `FILE *` means the
  open failed, a short read means something went wrong, and the file has to
  close on the path where it failed as much as on the path where it did not.
  None of that is exported; the module is the trusted boundary, the way Rust's
  standard library is where `unsafe` lives so nothing above it needs to.

  *Outside* is the `Fs` effect, which buys two things at once. It is a
  **permission** — a function that reads a file says so in its signature, all
  the way up to the `main` that allowed it — and it is a **seam**: a test
  installs its own handler and the code under test cannot tell.
  `the_file_system_can_be_replaced_wholesale` reads `/etc/passwd` on Windows
  and gets back what the mock decided, which is what an effect system is *for*
  and what a file-system mock is usually a poor imitation of.

  `String::from_bytes` and `Array::is_utf8` came with it, and are two things
  rather than one on purpose. The conversion **traps** on bytes that are not
  UTF-8 — the same bargain `Array::get` makes about an index, where the check
  exists and calling without it is the mistake. An `Option` would have put the
  decision in the wrong place: what to *do* about bytes that are not text
  depends on where they came from, and `read_text` is where that is known.

  Found on the way and then fixed: a mock that cannot fail now satisfies an
  operation declared to fail. See 8.1a.
- **8.1a What a lambda raises is a lower bound.** A body's error row says what
  it raises *at least*; the context may ask it to be declared as raising more.
  So a stub that never fails satisfies `raises IoError`, because raising fewer
  things is always safe — and a test double no longer has to raise on a branch
  it never takes, which was a tax on exactly the code an effect system exists
  to make easy.

  Mechanically it is small: a lambda's inferred row is left *open*, with a
  variable tail that whatever it is checked against fills in. What made it more
  than one line is what happens when nothing fills it in — an open row is a
  fallible one to the code generator, so every lambda would have returned a
  tagged pair for nothing. A tail nobody constrained is closed to empty once
  the body is done: nothing said this could fail, so it cannot.

  The widening only goes one way. Raising something the interface did not
  mention is still refused, a body that can fail is still refused where nothing
  may, and a call that really can leave still needs its `!`.

TLS is bound and done: `rustls` in the runtime, both ends,
`docs/design/ecosystem.md`'s rule applied. The other bindings A6 names —
crypto, compression, numeric kernels — are
consumers of phase 7 and are *not* on this critical path.

- **8.2 One entry point, and the manifest names the rest — done.**
  `khora build ./app` is the whole of what a developer says. Which packages it
  is built against is a property of the package rather than of the invocation,
  and repeating it at every call is how the two come to disagree. `path`
  dependencies in `[dependencies]` are resolved relative to the nearest
  `khora.toml`; a `version` says plainly that it needs a registry, which is
  10.2.

  **`std` is not declared at all.** It is found beside the compiler, the way
  `rustc` finds its sysroot and `go` finds `GOROOT` — a line every package
  repeats and none can get wrong is not a line worth writing, and a program
  with no manifest still has a standard library. Same search as the runtime
  archive: `KHORA_STD`, then beside the executable, then this workspace.

  This is what made the reference application measurable. Building it went from
  twelve `cannot find module` errors to six real ones, which is now the list
  phase 8 is working through.

- **8.9 What a program is told, and what time it is.** `std::env`: arguments,
  environment variables, and a clock, as two capabilities — `Env` for what the
  process was handed, `Clock` for the time, because they are different things
  to deny a dependency and a test usually wants to pin them differently.

  **This is the smallest thing separating a program from a demo.** Until it
  existed, nothing a Khora program did could depend on anything outside its own
  source: every path, port and setting was compiled in. Almost all of it is ISO
  C — `getenv`, `strlen`, `memcpy`, `time` — and the one exception is the
  argument vector, which no C function returns because it arrives through
  `main` and is gone. So the generated `main` takes `argc` and `argv` and hands
  them to the runtime first thing.
- **8.10 Numbers as text, and order.** `Float::to_string`, which a program
  could `print` but could not put in a message; **`<` reaching an `Ord` impl**,
  the same bargain `==` makes with `Eq`, resolved through a bound inside a
  generic function so `A: Ord` means what it looks like; `Ord for String` by
  byte order; and `List::sort`, a stable merge sort in Khora.

  The sort was not stable at first. It split by dealing alternately, which is
  one pass and needs no length — and puts two equal elements at positions 1 and
  2 into *different* halves with the later one on the left, so a merge that
  ties towards the left swaps them. The test said so. It counts to the middle
  now.

- **8.11 JSON.** `std::json`, written in Khora: `encode`, a recursive-descent
  `parse` reporting a byte offset, and accessors. Complete on escapes both ways
  including surrogate pairs, because a parser that cannot read an emoji is not
  one. Numbers accumulate as `Float` throughout — an `Int` accumulator is exact
  for small values and *traps* on overflow, and a parser that dies on input it
  was handed is not a parser either.

  It found errata 44: a variant payload narrower than a word was read as an
  `i64` and stored into its own smaller slot, writing over the frame. A leak in
  `Option<Bool>` was the symptom and a stack buffer overflow was the cause.

- **8.12 `std::net::http`, for real.** Query strings with percent-decoding, and
  the path a route matches is the part before `?` so a client adding a
  parameter does not break a route. Headers, folded to lower case *on arrival*
  rather than on lookup, so two spellings collide — which is the correct
  reading — and a response that can carry its own. A body read to its
  `Content-Length` across as many `recv`s as it takes, into a buffer allocated
  once, so a lying length cannot make it allocate.

  Two findings came out of it and neither is about HTTP.

  **`std::core`'s text helpers recursed once per byte**, and the stack gave out
  around 9 KB — which capped *every* Khora program's text handling, not just a
  request body. The comments justified recursion with "a `while` would need a
  `mut` binding and this needs neither", which was wrong: it needs a bounded
  stack. `slice`, `index_of`, `matches_at`, the byte comparison behind
  `Ord for String` and the string hash are all loops now, and a 100 KB slice
  works. `Array::prefix` also trapped on an empty array, which is fixed.

  **A fiber per connection was impossible**, and that was 8.13.

- **8.13 What may cross into a fiber — decided, and three holes closed.**
  `docs/design/sharing.md`. An effect is a record of function types and a
  closure is unshareable because its captures are not in its type, so **every
  handler was unshareable and a fiber could never be spawned from a function
  holding one** — the shape of every concurrent server.

  Decided: the question is asked where the thing being asserted is *visible*.
  An effect is shareable, paid for by checking each operation at the
  `handler for` literal; a closure that has to be forwarded is wrapped by
  `SharedFn::of`, checked the same way, which is how a `Router` full of
  handlers now crosses. Rejected: a shareability bit in the function type,
  which colors every container of a function; and a blanket ban on capturing
  anything writable, which passed the whole corpus and would still have made
  an ordinary accumulating callback illegal.

  An outside review of the first attempt found three ways to get an unshareable
  value onto another fiber, all of which compiled and raced:

  - **An opaque type answered "yes" for want of anything to look at.** `Array`
    is written through `Array::set` and `Ptr` points at foreign memory; both
    are bodyless. A type with no body is now unshareable until `impl Share`,
    which may only be written where there is nothing to check.
  - **A generic function laundered anything.** `fn f<A>(v: A) -> Fiber` spawned
    with `v` captured, and `A` was assumed shareable. It now needs `A: Share`.
  - **A pre-bound closure bypassed handler certification.** `let leak = fn ..`
    then `handler for C { op: leak }` had nothing at the literal to look at,
    and was accepted. Refused now.

  The runtime owes what the impls promise, so `Region`, the nursery and a fiber
  handle all take locks, and `khora_fibers_wait` drains in rounds — a child may
  adopt while its parent is waiting, and one pass would return with a
  grandchild still running.

  The HTTP server answers on a fiber per connection, pinned by a client that
  connects and says nothing while another is served past it.

- **Errata 45 — a wildcard `catch` was checked but not generated.**
  `lower_catch` grouped arms by the error type they name; `_` names none, so it
  was skipped and the switch's default still propagated. The checker said the
  function could not fail while the code took the unhandled path, and a program
  with no `raises` clause walked into `unreachable` — `catch { _ => -1 }` around
  a raise printed nothing and exited 130. `std`'s own `serve_connection` was
  built on it, so a failing handler would have killed the fiber rather than
  answering 500.

  The arm takes the fall-through now, with cancellation and a test failure kept
  on the propagate path by explicit cases: a `_` that stopped a cancellation
  would break every nursery. Releasing what it caught needed a new piece — the
  arm binds nothing and has no static type, and the row may be `'e`, which
  nothing at that point can enumerate. `Backend::emit_error_releaser` emits one
  function at the end of compilation, when every error type has an id, and
  switches on it. Pinned by a live-object count of zero after catching an error
  that carried a boxed field.

- **Errata 48 — a lambda did not know its parameter type until too late.**
  `expect` works out what an argument has to be, sets it as the hint, infers,
  then requires — and the lambda arm ignored the hint, meeting the expected
  type only in that final `require`. Too late for anything inside: a `match`
  destructuring the parameter bound its name against a type that was still a
  variable, `bind_pattern` cannot take one of those apart, so the binding got
  `Unknown` and every field read off it did too. Silently, because an unsolved
  owner is the one case a field read declines to complain about — so it
  surfaced as the `Unknown` audit failing at the end, pointing at
  `url: found.url` while `found.created` beside it was fine. The same body as a
  *named* function worked, which is the tell.

  The parameter variables are unified with the expected type's before the
  patterns are bound. Found by writing the link shortener, which is what it
  took: no test in the suite passed a lambda that destructured its own
  argument.

- **Errata 47 — a generic record's field was read as declared.**
  `read_field` asked the *declaration* for a field's type, so `Pair<K, V>`'s
  `value` was a rigid parameter — never boxed — and a `Pair<Int, String>` loaded
  its string as an integer, then handed it to a `+` that wanted a pointer. Drop
  glue had already learned this and had `instantiated_variants`; field access
  had not, and only a generic record whose field is boxed at one instantiation
  and not another could show it. `Dict` was the first. Both read the fields at
  the instantiation now.

- **Errata 46 — `Share` was forgeable.** It was recognized by the bare name, so
  any file could declare `trait Share {}`, write `impl<A> Share for Array<A>`,
  and hand two fibers an array that `Array::set` writes. Only the module that
  declares a type may assert its shareability now, and an imported impl is
  skipped rather than re-judged.

  What remains is identity: `Share`, `Fiber`, `SharedFn` and the rest are still
  matched by name rather than by where they were declared, so a file declaring
  its own `Array` gets the array intrinsics. Not new and not reachable by
  accident, but it is what stands between this and calling `Share` a boundary.
  It wants compiler-known identity for the whole set at once.

**Exit — the real one.** *You can write a useful program.* The served request
below is a milestone rather than the criterion: it proved the stack works end
to end and it measured the compiler, not the library. What the library still
owes is in "Not yet" at the end of this section.

**Milestone — met.** The reference application runs and serves a request,
pinned by `the_reference_application_serves_a_request`. A real socket, a real request
line, `/analyze/:account_id` matched and its parameter bound, the handler run
with the `ai` and `ledger` capabilities its signature asked for, the ledger
flagged, and a 200 with a JSON body whose `Content-Length` is its actual
length:

```text
POST /analyze/acc_9921 HTTP/1.1

HTTP/1.1 200 OK
Content-Type: application/json
Content-Length: 87

{"account_id": "acc_9921", "risk": "critical: Immediate fund freeze", "confidence": 98}
```

That is phase 4's unmet half, closed. It was the criterion because it exercises
the whole stack, and it did: every gap it found is listed above, and none of
them was in the part anybody was worried about.

- **8.3a The checker will not finish a body it did not understand.** A
  published type of `Unknown` is now an error: `Unknown` is compatible with
  everything, so it is right downstream of a mistake and invisible everywhere
  else, and five errata are the same sentence about different holes. Errata 41.

  It found two things on the first run. A `loop` had no type at all — the
  comment said "left open rather than guessed", and left open meant
  `let n: Bool = loop { break 1 }` was accepted; a loop now takes the type its
  `break`s agree on, or `()` when none carries a value. And **the reference
  application does not typecheck**, which is the next item.
- **8.3 A module-level `let` is a constant — done.** It used to be a name with
  no type: resolved, never checked, never lowered. `Unknown` is compatible with
  everything so nothing complained, and the first sign was the code generator
  three layers away. Errata 40, and the fourth entry to say that **`Unknown` is
  a silence, not a type**.

  It is Rust's `const` rather than its `static`: lowered wherever it is
  mentioned, so there is no initialization order to get wrong, nothing to
  release at exit, and no shared state for two fibers to reach. `let mut` at
  module level is refused for that last reason.

  It is also *spelled* `const` now — that came later, and only the word
  changed. See `docs/design/keywords.md`.

  This was five of the six things standing between the reference application
  and a binary.

- **8.4 An effect operation is rank-1 — decided and done.**
  `docs/design/polymorphic-operations.md`. An operation is a *field of a
  handler*, and a field has one type, so a `forall` in one cannot be laid out
  by a compiler that monomorphizes — Rust cannot put a generic function in a
  struct field either, and for the same reason.

  The polymorphism moves one level out, into a generic function over the
  effect. `LLMService` keeps `complete` and `embed_raw`; `extract<A: Extract>`
  is an ordinary function that describes, calls, and parses. Not a compromise:
  a mock now fakes one string instead of fabricating whatever the caller asked
  for, the schema-and-parse logic is testable with no model near it, and the
  effect describes what an LLM *is* rather than what one library wanted from
  it. `Extract` gained the `parse` it was always missing, and `embed`'s
  dimension stopped pretending to be the caller's choice.

  **The reference application typechecks** — for real, with the `Unknown` audit
  watching, which is the first time that sentence has been true.

- **8.6 Text, written in Khora.** `String::slice`, `index_of`, `starts_with`,
  `split_once` and `Int::to_string` — all of it in `std::core`, over
  `String::byte` and `Array<U8>`, **with no new intrinsic behind any of it**.
  That was the test as much as the feature: if slicing a string needed the
  compiler's help, so would everything above it.

  It found errata 42 on the way. `Int::to_string` is a written function whose
  owner the code generator recognizes, so the `Int::` intrinsic table ate it and
  asked a `String` to be an `i64`. The rule now applies once, before every
  intrinsic: **a method somebody wrote wins over one the backend implements.**
  `attempt` had the same bug in phase 5 and was fixed one call site at a time.

- **8.7 Sockets.** `std::net::socket`, one file per target and only one of
  them ever in a build. The Berkeley calls are `extern` declarations; the
  sixteen bytes of a `sockaddr_in` are laid out in an `Array<U8>` and lent as a
  `Ptr`, because no struct crosses the C ABI and sixteen bytes is not worth a
  runtime function. Windows and Linux; **macOS is deliberately absent**, since
  its `sockaddr_in` puts a length byte where the others put half the family and
  a wrong layout is a `bind` that fails for no visible reason. A build there
  gets "cannot find module", which is worse to read and much better to debug.
- **8.8 `std::net::http`.** A request line, headers skipped, a body, and a
  response with a length on it. The router is a list of routes carrying their
  handlers' rows, `:name` matches one segment, and `Response::json` asks for
  `Show` until there is a JSON module. Enough of the protocol to serve a
  request and no more — chunked transfer, keep-alive and TLS are all absent and
  all deliberate. *Later:* keep-alive and TLS both landed; chunked transfer and
  multipart have not.

  Three compiler gaps came out of writing it, and each is worth more than the
  module: **a rigid row variable now subsumes** (a demand of `'r` against a
  promise of `{ 'r | scope: Scope }` is satisfied rather than a rigidity
  error — every row-polymorphic library function that adds a capability needed
  this); **an impl is found anywhere in the program** during monomorphization,
  not only in the file the generic body lives in, which is what
  `extract<A: Extract>` in `std::ai` needs when the `AnalysisReport` is the
  application's; and **string literals process escapes**, which they never had
  (errata 43).
- **8.5 `==` reaches an `Eq` impl — done.** A scalar compares with one
  instruction and a `String` by its bytes; **anything with a shape decides for
  itself**, in an `Eq` impl written in Khora. One meaning for the operator
  rather than two, and the type gets to say — two `Critical`s with different
  actions are different risks, and only `RiskLevel` knows that.

  The rule is not circular because `impl Eq for Int` is written *in terms of*
  `==` rather than the other way round, which is also why `Float` can have the
  operator and not the trait. `!=` is `==` negated, so a type is never asked to
  be consistent about something it cannot get wrong.

  Missing impls are reported where the comparison is, not where the code
  generator gives up. Ordering — `<`, `>` — still does not reach `Ord`; the
  message says so now instead of claiming `==` is refused too.

### Positions to hold, not gaps to close

Three things an outside review asked for a straight answer on. None is a bug;
each is a claim that would be wrong if made too broadly.

- **`Share` is not yet a safety boundary.** The orphan rule closes the forgery
  that was demonstrated, but `Share`, `Fiber`, `SharedFn` and `Array` are still
  recognized by their bare names rather than by where they were declared. It is
  a real rule with a real hole, and calling it a guarantee needs
  compiler-known identity for the whole set. `docs/design/sharing.md`.
- **The manifest is not a sandbox.** The compile-time gate is total over Khora
  code and has `extern fn` underneath it, which reaches the operating system
  with no row to gate on. Closing that needs package identity, which is 10.2.
  `docs/design/permissions.md` now says so at the top rather than at the end.
- **Fiber-per-connection is thread-per-connection.** Right for tens or
  hundreds of concurrent callers, wrong for tens of thousands. The ceiling is
  the runtime's to raise — `docs/design/fibers.md` promises a program cannot
  tell a thread from a coroutine — and until it does, the position is a bounded
  number of connections rather than an event loop that happens not to be
  written yet.

### Not yet

What still stands between here and a program somebody would use, in the order
they will be missed:

- ~~**A growable list.**~~ Done — `Vector<A>` in `std::core`, contiguous,
  indexed in constant time and appended to in amortized constant time.
  Fiber-local, like `Map`: the `mut` fields that make `push` cheap are exactly
  what the sharing rules refuse to a second fiber, and the shareable sequence
  is a `Shared<List<A>>` or a `Shared<Dict<K, V>>`.

  It is `{ mut items: Array<A>, mut len: Int, mut wanted: Int }`, and the third
  field is the interesting part. `Array::new(length, fill)` demands a value to
  fill with and `Vector::new()` has no `A` in its hands, so there was no way to
  make the backing array at all — the first attempt made the cells `Option<A>`,
  which type checked, passed its tests, read perfectly well, and cost a heap
  allocation per element: a hundred integers were a hundred and three live
  objects. `Array::empty()` closes the real gap — a zero-length array needs
  nothing to fill — the first `push` allocates using the element being pushed,
  and `wanted` is what keeps `with_capacity`'s promise until there is a value
  to keep it with. A thousand integers are two objects.
- ~~**`derive`.**~~ Done. `derive(Eq, Ord, Show, Hash)` above a `type`, with
  `derive` a contextual keyword so a program that already has a field called
  `derive` keeps it. Expanded source-to-source into ordinary impls before the
  checker runs, so nothing downstream — inference, exhaustiveness, Perceus,
  monomorphization, the backend — learns that it exists, and every range in a
  generated body points at the `derive` clause the author wrote.

  A trailing `impl Eq, Ord` clause was tried for a day, on the grounds that
  `derive(..)` is attribute-shaped in a language with no attributes. It was
  reverted: `impl` already names a block, so spending it on a clause is two
  meanings for one word, and the terminology kept leaking — into prose, and
  into four of the compiler's own diagnostics. A word a Rust reader already
  knows, used for exactly one thing, beats a word this language already uses,
  stretched to a second.

  Structural, and refusing rather than guessing: a field whose type lacks the
  trait is named. `Ord` and `Hash` require `Eq` rather than implying it, read
  off the trait's declared supertraits. Field and declaration order decide
  comparison order. A derived `Hash` and a derived `Eq` read the same fields in
  the same order, so equal values hash equal by construction, and both operands
  are reduced at every step because `*` and `+` trap on overflow and
  `Hash for Int` is the identity. Generic types get the bound: `derive(Eq)` on
  `Box<A>` is `impl<A: Eq> Eq for Box<A>`.

  Converting `std`'s hand-written impls is the follow-up.
- ~~**A finer clock.**~~ Done. `Clock` gained `unix_millis` and
  `monotonic_millis`, and `unix_seconds` is now derived from the first rather
  than from `time`, so the two can never straddle a tick. They are separate
  operations on purpose: a wall clock jumps backwards when something corrects
  it, so a difference of two readings is not a duration, and a monotonic clock
  has no epoch anyone outside the process can name, so it is never a
  timestamp. One `millis` would have been the wrong one about half the time.
- **macOS sockets.** `std::net::socket` has Windows and Linux; a `sockaddr_in`
  there puts a length byte where the others put half the family. Processes are
  already covered — `std/process_posix.kh` is named for the family rather than
  for Linux, because `popen` and a wait status are the same on both — but it
  has never been run, and neither has the Linux half.
- ~~**Processes**~~ and ~~**randomness**~~, both done.

  `std::process` is a capability with `status` and `capture`. A non-zero exit
  is not an error — it ran, and its status is the answer — so only
  `checked_output` promotes one. It goes through a shell, which means the
  caller is writing a command line and the usual quoting and injection
  concerns are theirs; an argv-based `spawn` wants `CreateProcess` and
  `posix_spawn`, which take structs the C ABI rule forbids, so it is a runtime
  function and the follow-up.

  `std::random` is a capability too, and for a sharper reason than most:
  `Random::seeded(n)` is what makes a test that draws reproducible instead of
  passing ninety-nine runs in a hundred. Its state is a `Shared<Int>`, so two
  fibers drawing at once are serialized by the same cell every other shared
  value uses. It is splitmix64 and says loudly that it is not cryptographic —
  a token wants a differently-named capability, so that a program says which
  one it needed.
- ~~**`Shared<A>`.**~~ Done — `docs/design/shared.md`. A cell of shareable
  values, not a lock over a mutable record: nothing unshareable goes in or
  comes out, so the escape question Rust answers with lifetimes does not arise.
  `change` cannot fail, which is what makes the lock safe rather than carefully
  handled — a function with no error row has no channel to be canceled on. A
  stateful test double is a `Shared<Int>` the handler captures, and a shared
  table is a `Shared<Dict<K, V>>`.
- ~~**Evidence parameters for a lambda.**~~ Done —
  `docs/design/capability-passing.md`. A lambda resolves a capability lexically
  if it can and requires it if it cannot, so `nursery(fn () => serve()!)` works
  and eta-expansion no longer changes meaning. What remains is narrow: a lambda
  can require a capability it never mentions, but cannot *mention* one that is
  not in scope, because a bare name is resolved by ordinary lookup.

What is left needs no decision; it is library work over a language that came
out of phase 8 in good shape.

---

## Phase 8.5 — Correctness and credibility

The language can run useful programs. Before optimizing those programs, close
the gaps in claims already made about the surface they use. A safety boundary
that depends on spelling and a compatibility promise nobody has written are
more expensive than an allocation Phase 9 has not removed yet.

This phase is deliberately bounded. It adds one piece of application-facing
library surface that was already requested, makes existing compiler-special
rules identify the declarations they mean, and decides what future releases
promise. It does not add another execution model or widen the language.

- **8.5.1 `derive(ToJson, FromJson)`.** Ordinary traits in `std::json`, with
  source-expanded impls like the existing structural derives. Records encode
  as objects. Variants have one documented stable representation. A decoding
  failure retains the path to the field or payload that disagreed. The backend
  does not learn that JSON derivation exists.
- **8.5.2 Compiler-known declaration identity — done, and it was two things.**
  The hole was worse than the item assumed. A user type called `Array` did not
  merely receive an intrinsic it should not have: it was given the runtime's
  array layout, and dropping one read a garbage element width and aborted the
  process. Errata 46.

  **A type carries its declaring module now.** Resolved at `named_type`,
  compared by unification, carried into the mangled symbol, and asked for by
  every lookup a `Type` drives. Two modules may each declare a `Point`; an
  alias is the type it renames. Three further places had been storing the
  wrong module or deduplicating by the right name and the wrong key —
  `Resolution::Variant`, the backend's `merged_types`, and the two field
  lookups code generation keeps of its own.

  **The guard stays.** A name the compiler already means still may not be given
  a definition, because the *backend* recognizes `Array`, `Shared`, `Fiber` and
  the rest by bare name. That is a smaller, more contained version of the same
  problem, and it goes when those declarations get an identity the code
  generator can ask about rather than when the type system does. Package
  identity extends this in 10.2.

- **8.5.3 Decide D12 — done.** `docs/design/compatibility.md`, and the
  open-question table records it. Pre-1.0 and 1.0 are written separately:
  before 1.0 the promise is procedural — anything may change, every change that
  alters what a valid program does is named, and an edition arrives with the
  first change that needs one. After 1.0 a program that compiles keeps
  compiling and keeps meaning the same thing, within an edition, for the life
  of a major version.

  Two answers are load-bearing beyond the policy itself. **When memory is
  allocated and freed is not observable** — which is what makes Phase 9 a
  legal thing to do, and the reason this moved out of Phase 10. And **there is
  no Khora ABI**, because whole-program monomorphization means a generic
  function does not exist as code until something calls it at a type; a package
  ships source, and the only stable ABI is C's at `extern`.

  Deciding the policy does not declare the implementation stable, and the
  document says what 1.0 still waits on: package identity, declaration
  identity, and an audit of everything `std` exports.
- **8.5.4 Audit claims against the executable repository.** The README,
  positioning, vision and design notes must agree about what is implemented,
  what is only designed, and what is explicitly bounded. In particular: the
  manifest is not called a sandbox before 10.2 enforces the foreign boundary;
  fibers are OS threads today; performance numbers name their workload and
  machine; and a reference application is evidence of composition rather than
  a claim of production completeness. Effect remains a headline comparison in
  the positioning because it is half of the language's thesis, not an
  implementation detail.
- **8.5.5 Establish the correctness baseline Phase 9 must preserve — done.**
  `sh scripts/baseline.sh`: the native suite, `clippy -D warnings`, the corpus
  check and formatter over `std`, `examples` and `bench`, every reference
  application built, and `scripts/http_conformance.sh` — twelve checks against
  a real `curl`, including a POST with a body, a percent-encoded redirect
  target, three requests down one connection, and a 9 KB header that must be a
  413 rather than a crash. `curl` rather than a socket test on purpose: the
  reader that stopped at the first short recv passed its own tests and returned
  400 to a real client.

  The throughput workload is recorded too, in `bench/` — four servers and the
  load generator, with `bench/README.md` carrying the method, the machine and
  the numbers. It is deliberately *not* in the baseline script, because a
  figure measured on a machine that is also running a test suite is not a
  figure.

  Nothing failed that revealed wrong behavior. Two things found along the way
  were recorded as open questions rather than fixed here: D13 and D14, both
  since closed — see the design questions above.

Explicitly out of scope here: macOS and cross-targets, package resolution,
permission enforcement that depends on package identity, the linter, LSP, and
general formatter cleanup. Those remain Phase 10 or ordinary maintenance. The
point of 8.5 is to make the foundation honest before optimizing it, not to make
the whole product complete before Phase 9 can begin.

**Exit — met.** A native round-trip test
covers derived records and variants and a negative test names a nested decode
path. `docs/design/compatibility.md` closes D12 and the open-question table
records it. Public claims match the measured implementation. The full corpus
checks and formats, the test suite is green, the applications run, ordinary
HTTP clients conform, the benchmark is reproducible in `bench/`, and clippy is
clean under `-D warnings`.

8.5.2 met its own wording in the end, though not in one go: the guard landed
first and identity followed. A `Type::Adt` knows the declaration it came from,
and `khora-types/tests/identity.rs` pins both halves — two modules declaring one
name, an alias unifying with what it renames, and the lookalike definitions that
are still refused because the backend has not caught up.

---

## Phase 9 — Perceus reuse and FBIP — done

Reuse analysis, drop specialization, borrowed parameters, and as much of the
escape analysis D10 promised as can be had without a flow analysis.

Later than it used to be, deliberately. An optimization is measured against
real code and there was none; reuse analysis over a linked list is also worth
much less than over the arrays phase 6 brings.

Together, on an 80-byte HTTP request: **2,440ns at the start of the phase, 1,555
now**, and 14,560 to 7,345 on a browser's request.

`bench/service` measured 507k req/s before the phase and 548k during it, and
then 538k in the final sitting where all four servers were run back to back —
which is the figure `bench/README.md` and the README carry, because it is the
one taken alongside its controls. All three are inside the eight per cent that
benchmark varies by. The honest reading is that nothing regressed, not that
anything was gained: most of what a request parser does is build strings and
hash them.

Two things the phase got wrong on paper and right in the measurement, both
recorded where they happened: 9.3 was called "the cheapest of the four and the
least interesting" and was the second largest win, and 9.4's remaining half
cannot be had from the `Share` marker however much it looks like it should.

`docs/design/reuse.md` has the plan, the order, and what is left.

- **9.0 A field-less constructor is a static — done.** `Option::None` was a
  heap allocation, and so was `List::Nil`, and so was every case of an enum
  with no payloads: twenty-four bytes and a pair of atomic reference-count
  operations for a value described entirely by its tag. One private global per
  `(type, case)` now, with an immortal count, the same way a string literal
  works. Measured: a hundred failed `Map::get` calls went from 107 allocations
  to 5, an HTTP request parse from 61 to 55, a JSON round trip from 142 to 128.
  Server throughput did not move, which is worth saying plainly — the parser's
  cost is strings and hashing.
- **9.1 Ownership at the last use — done for bodies that cannot unwind.** A
  backward liveness pass: a read the binding does not outlive takes its
  reference instead of copying it, and a branch that takes on one path is
  balanced by a release at the head of the arms that do not. That second half is
  what makes it worth anything — "all reads unconditional", which is what this
  was before, excludes nearly every read in real code. 314 reference-count
  operations in an HTTP parse down to 278, and 1,955ns to 1,855ns.

  Three rules earn their keep, each of them found by a double free rather than
  by thinking:

  - A `match` arm's bindings are projections of the scrutinee and own nothing,
    so their reads always copy. Taking one freed a list node its own recursion
    was standing on.
  - An arm release goes at the arm's *head*, so only an arm that never mentions
    the binding may be given one. An arm that borrows it would read freed
    memory; that branch consumes nothing and its block releases as before.
  - A binding an arm introduces itself is not the branch's to settle — it does
    not exist on the other paths, where the release would read a slot nothing
    ever wrote.

  **Bodies that can unwind are in too**, which they were not at first. The
  cleanup stack is positional and cannot express a live set that depends on how
  far execution got — so the fix is to stop asking it. The block keeps its
  release and a take clears the slot: before the take the binding is the
  block's and a `raise` releases it, after it the slot is null and releasing
  null is a no-op. The store is emitted only where something can unwind.

  56 of the 280 reference-count operations in an HTTP parse, and **no
  measurable change to the clock** — after 9.3 each operation is a handful of
  instructions, so a fifth of them is near 1% of a 1,570ns parse and beneath
  what the benchmark resolves.

  **It found a bug older than the pass, and that was worth more.** Clearing the
  slot turns a wrong answer into a null dereference rather than a stale pointer
  that usually still works, and the first thing it caught was that **a
  capability is read where nothing mentions it**: code generation hands the
  evidence to any callee that wants the same one, with no expression for the
  read. The link shortener's `health` mentions `clock` once and forwards it
  twice, so the mention was called a last use. Reachable before this too, and
  survivable then — the binding still pointed at a live handler, so the count
  was one short rather than the pointer wrong. `docs/design/reuse.md` §1.
- **9.4a Borrowed parameters — done, and it was the one that paid.** The calls
  that already borrowed and said otherwise: `Region::defer`, `Shared::get` and
  friends, `String::byte`, `Array::get`. Each took an owned reference and
  dropped it, two atomic operations to pass something the callee only reads.
  **A borrow applies inside a loop**, which is what separates it from a last
  use: 14,560ns to 10,210ns on a browser's request, and 310ns to 90ns on
  lowercasing a header.

  It also fixed 9.1's hedge. Moving a `Region` to its last use ran its
  finalizers early, which read as "some types have an observable release" and
  produced a restriction to `String`; the real cause was that `defer` borrows
  and the plan said it consumed. The restriction is gone.
- **9.2 Reuse tokens — done, and the phase's exit criterion with them.** A
  ten-element `map` over a list nothing else holds now allocates nothing.

  9.1 removed two of the three references holding a matched cell at the arm's
  constructor. The third was the `match`'s own — `lower_match` held the
  scrutinee in a scope cleanup across the arms — and moving it could not be done
  by moving a line, because an arm's bindings did not own what they pointed at.
  `bind_pattern` stores the loaded field into the slot and reads of it copy, so
  releasing the scrutinee at the arm's head would have freed the payload out
  from under every binding. So the order became the ordinary owning one: copy
  the bindings the body reads at the arm's head, release the scrutinee there,
  and let their reads be settled by 9.1 like any others.

  Then `khora_drop_reuse` at the arm's head, `khora_alloc_reuse` at its
  constructor. A token is memory with no owner, so the rule for taking one is
  syntactic and narrow: the arm's body must **be** the constructor, and nothing
  inside it may leave the frame early. The shapes are compared at run time out
  of the header, so an arm need not prove what it is about to build.

  Beyond the exit criterion: an HTTP parse from 54 allocations to 50 and 1,855ns
  to 1,770ns, `bench/service` from 507k to 548k req/s. Reuse pays where a
  program walks a structure and rebuilds it; a request parser mostly builds
  strings and hashes them, and mostly does not.
- **9.3 Drop specialization — done, and it was not the cheapest.** Written
  expecting nothing; the second largest win in the phase.

  The entry here used to call it "the cheapest of the four and the least
  interesting", reasoning about the work the runtime does. What cost was the
  **call**. An HTTP parse performs 280 reference-count operations against 50
  allocations, and 230 of those calls did nothing but add or subtract one from a
  word. The refcount is the first field of the header, so a `dup` is now a null
  test and one relaxed atomic add emitted inline, and a `drop` is a null test, a
  release atomic subtract and a branch that is not taken — only the last
  reference calls into the runtime. 1,770ns to 1,670ns on an HTTP parse, 8,935
  to 8,360 on a browser's.

  The first attempt to *measure* it before writing it went wrong in a way worth
  recording: a throwaway runtime with `dup` and `drop` returning immediately ran
  **slower**, because nothing is ever freed and the working set stops fitting in
  cache. A no-op runtime measures a program with a leak, not what counting
  costs.
- **9.4 Non-atomic counting — done where the compiler can prove one thread.**
  Measured first: with counts kept correct and the atomics removed, an HTTP
  parse ran 1,670ns to 1,555ns and a browser's 8,360 to 7,345. Seven and twelve
  per cent, a ceiling rather than an estimate.

  `Fiber::spawn` is the only way a Khora program starts a thread, so a program
  that never mentions it has one thread for its life and can count references
  with plain arithmetic. Whole-program monomorphization makes that answerable —
  the compiler already holds every body it will emit — and the scan is
  conservative in both available directions: a mention rather than a call, over
  the whole expression arena rather than a walk from the root.

  **Checked at run time as well.** A data race in a refcount is memory
  corruption arriving far from its cause and no test finds it reliably, so the
  generated `main` tells the runtime what was decided and `khora_fiber_spawn`
  aborts if a thread starts anyway. Forcing the flag on turns
  `a_program_that_spawns_counts_references_atomically` into that abort, which is
  how the guard was confirmed to guard something.

  **What is left is per-allocation-site, and no type-level rule supplies it.**
  The `Share` marker cannot: `String` is shareable, and so is every ordinary
  immutable container, because sharing an immutable value is the thing that
  ought to be allowed. Nor can the sharper version — the types a spawn's closure
  actually captures — because `bench/service`'s spawned closure captures the
  router, a router holds its route paths, and one `String` in one long-lived
  structure poisons the whole type for the program.

  **And its ceiling cannot be measured without building it.** The 7% and 12%
  above are the win already taken, from a benchmark that never spawns. Forcing
  a spawning program non-atomic to price the rest gave 82 requests a second and
  then zero — `bench/service` corrupts itself in a few hundred requests. That
  is not a measurement; it is a demonstration that this is the one optimization
  in the phase with no margin for being approximately right. What can be said:
  atomics are ~7% of a parse, a parse is a fraction of what a server does, so a
  few per cent of throughput — inside the eight the benchmark varies by.

  So neither remaining shape is started, and neither should be started for the
  number. `docs/design/reuse.md` §4 has both written up against what is known.

  This entry used to be "priced at 12%" and to claim borrowed parameters as part
  of itself. Those landed as 9.4a during the throughput work and are recorded
  above.

**Exit: met.** `map` over a uniquely-owned list performs zero allocations,
asserted by `a_uniquely_owned_walk_allocates_nothing` in
`crates/khora-codegen-llvm/tests/reuse.rs` — written before the work, and no
longer ignored.

One piece is deliberately not done, and it is not part of the exit criterion:
the per-object half of 9.4, which wants an escape analysis or biased reference
counting. It is written up against its measurement.

---

## Phase 9.5 — Surface completeness

Everything here is something a stranger hits in the first afternoon. None of it
is deep, all of it is the difference between "interesting" and "usable", and
none of it was on the roadmap because each piece was individually small enough
to keep not doing.

The order is by damage prevented, and the shape of the damage matters: three of
the four are things that **parse and type-check and then fail further down**,
which is the pattern D14 was closed for and which reads to a newcomer as a
compiler that does not know what it supports.

- **9.5.1 Tuples and irrefutable `let` — done.** `(1, 2)` parsed, type-checked,
  survived exhaustiveness checking, and then failed in the backend with
  *"phase 2 handles `Int`, `Bool`, `String`, `()` and ADTs"* — an internal phase
  number in a user-facing error. The front end had been complete for a long
  time; only the layout was missing.

  **A tuple is an anonymous record**: one heap object, positional fields,
  counted and released like every other aggregate. `instantiated_variants`
  answers for one out of its type, and that is the whole of it — the reference
  counting plan, the drop glue, pattern binding and the reuse analysis all ask
  that question already and none of them learned that tuples exist. Boxed
  rather than in registers, consistently with every other aggregate, and
  `docs/design/compatibility.md` keeps unboxing legal later.

  `let (a, b) = pair` works too, for any pattern that **cannot fail** — a tuple,
  or a constructor whose type has one case, recursively. One that can fail still
  needs a `match`, and now says which of the two it is instead of refusing all
  destructuring.

  Two bugs on the way, both found by the live-object count. A tuple took a null
  `drop_fields`, because `drop_glue` matched on `Type::Adt` and gave everything
  else nothing — so tuples were freed and their boxed elements were not. And
  pattern binding read field types from the *declaration*, so a tuple inside a
  generic container arrived as the rigid parameter `A`; both callers know the
  matched value's type now, which also retires the workaround `bind_pattern` was
  carrying for the same reason.

- **9.5.2 macOS, and a CI matrix — green.** `std/net` had
  `socket_windows.kh` and `socket_linux.kh` and nothing for macOS, so a Mac got
  "cannot find module `std::net::socket`" — and there was no CI at all, so
  nothing but one Windows desktop was known to work.

  `socket_macos.kh` is a copy of the Linux file with the two BSD differences: a
  `sockaddr_in` begins with a length byte where Linux puts the low half of the
  family, and `SOL_SOCKET`/`SO_RCVTIMEO` are `0xffff`/`0x1006` rather than 1 and
  20. File-suffix selection picks whole files, so two lines of difference still
  means a file, and a fix to one belongs in both.

  **A Mac has now run it.** The full suite and the whole baseline pass on
  `macos-latest`, including a Khora HTTP server binding a real socket and
  answering twelve `curl` checks. That is the part no amount of type checking
  could establish — a `sockaddr_in` with the family in the wrong byte
  type-checks perfectly — so the numbers are now known to be right rather than
  believed to be.

  It took three rounds to get there, and none of the three was the macOS file.
  The backend job had **never once passed on any platform**: `setup-llvm.sh` let
  the installers' stdout escape into its own answer, so `$GITHUB_ENV` got a
  multi-line value and refused it. Behind that were two more, both real and both
  invisible from Windows — `RelocMode::Default` produces objects Linux will not
  link into a PIE, and the macOS entry in `SYSTEM_LIBS` was a placeholder that
  had never been run, missing the `CoreFoundation` and `Security` frameworks
  `rustls` reaches the trust store through.

  Two tests now keep all of this findable from a laptop.
  `khora-types/tests/portability.rs` type-checks `std` for every target from any
  host, and `khora-codegen-llvm/tests/portability.rs` generates and *verifies* a
  module for every target — added after a symbol collision that existed only in
  the combination of modules a POSIX build compiles together, which no Windows
  developer could reproduce. See phase 10.0's neighbors in the log.
- **9.5.3 An install story that is not a specific tarball — done.**
  `scripts/setup-llvm.sh`, which CI runs too, so a failure there is a failure of
  the documented install rather than of a CI-only path.

  The discovery that made it easy: **`brew install llvm@22` is pinned at exactly
  22.1.8** and bottled for macOS and Linux, and apt.llvm.org has a 22 channel.
  The tarball is only needed on Windows — which is fortunate, because the LLVM
  22.1.8 release publishes binaries for Windows and `armv7a-linux` and nothing
  else. There was never a Linux or macOS tarball to point at.
- **9.5.4 String interpolation — done.** `"hello ${name}"` compiled and printed
  `hello ${name}`. That is what every language without interpolation does, and
  it is still a trap for anyone arriving from JavaScript, Kotlin or Swift,
  because it is wrong silently rather than loudly.

  `"a ${e} b"` is now `"a " + e + " b"`. Joining with the operator somebody
  would have written is the whole of the feature: `+` on strings already
  requires both sides to be `String` and already says *"string concatenation:
  expected `String`, found `Int`"*, which is the right thing to say about
  `"${count}"`. Numbers go through `Int::to_string` as they always did.

  **Nothing was added to the grammar.** A string literal is still one token; the
  holes are found in its text during HIR lowering and each is parsed as a little
  source file of its own. The cost of that is `Ctx::range_shift`, which moves a
  fragment's ranges back to where the text is — without it every diagnostic
  about an interpolated expression points at the top of the file. With it, the
  caret lands on the name.

  The lexer learned exactly one thing: a `"` inside a hole opens a nested string
  rather than ending the literal. Without it `"${f("x")}"` ends at the third
  quote and the rest of the line lexes as code, arriving as `expected )` — the
  same fail-further-down shape this phase exists to remove. `\$` is a literal
  dollar, so a template for another tool still fits in a Khora string, and `${}`
  is refused rather than quietly becoming `""`.

  Both reference applications use it now, which is the only real test of whether
  it reads better.

**Exit:** someone with a Mac and no prior knowledge can install the compiler and
write a hundred lines without hitting a wall that isn't their own mistake.

Three of the four are done. What is left is a green CI run on a real Mac, which
needs the workflow to have run once.

---

## Phase 9.6 — Internal boundaries — done

**The crate architecture is clean; the architecture inside four of the crates
is not.** From an outside review, confirmed by measurement:

| file | size |
| --- | --- |
| `khora-codegen-llvm/src/lower.rs` | 252 KB |
| `khora-types/src/lib.rs` | 205 KB |
| `khora-rt/src/lib.rs` | 107 KB |
| `khora-codegen-llvm/src/backend.rs` | 102 KB |
| `khora-hir/src/body.rs` | 84 KB |

Large files are not the problem in themselves. Two things make this worth a
phase of its own:

**Phase 10 is when navigation starts to matter.** It adds a language server and
invites contributors, and both are people trying to find where function-call
inference happens without reading 205 KB first.

**Phase 11 rewrites `khora-rt`'s deepest invariant.** Splitting the runtime
*during* the scheduler work means refactoring a giant module at the same moment
its concurrency model changes, which is the one ordering guaranteed to make
both harder.

**The boundaries have already begun to erode**, which is the argument that this
is not premature. `khora-rt/src/lib.rs` carries `// --- section ---` banners and
three of them are already wrong: `khora_str_find` and `khora_str_eq` live under
"Allocation and reference counting", `khora_utf8_valid` and `khora_sum_bytes`
under "Allocation accounting", and `khora_print_float` and the process arguments
under "arrays". A banner nobody can trust is worse than no banner.

Split by **compiler responsibility**, not by size, and as **move-only commits**
— no behavior change, no API change, verified by the full suite and
`scripts/baseline.sh` at each step. The cost worth naming: a pure move breaks
`git blame` for a codebase whose comments and bug stories are its main asset, so
a move commit must contain nothing but moves.

- **9.6.1 `khora-rt`.** First, for the Phase 11 reason. Its banners already name
  the seams and `tls.rs` proves the pattern works in this crate. The `no_mangle`
  C ABI must come out byte-identical.
- **9.6.2 `khora-codegen-llvm`.** `lower.rs` and `backend.rs`, 354 KB between
  them. The review missed this one; it is the largest file in the repository and
  Phase 11 touches its cleanup stack too.
- **9.6.3 `khora-types`.** One `Checker` with about fifty methods that already
  cluster: calls, effects and rows, expression forms, patterns, traits and
  bounds, sharing, diagnostics. Inherent impls may be split across modules
  within a crate and a child module can see the parent's private fields, so this
  is a pure move.
- **9.6.4 `khora-hir/body.rs`**, and the tense.

  Module documentation ages every time the roadmap advances. `khora-perceus`
  opens with "Roadmap phase 2.3" and a section called "What phase 9 has to
  change here"; `khora-hir` calls itself "the first half of roadmap phase 2.1".
  Phase 9 is done and 2.1 is two years of work ago. The explanations are good
  and stay; the tense goes, so a source file describes what a pass *does*
  instead of where it sat in a plan.

**Exit — met.** 745 KB across five files became 59 modules. The largest source
file in the repository is now `khora-types/src/unify.rs` at 44 KB, which was
already one thing with one name. The suite and the baseline were clean at every
step.

| | before | after, largest |
| --- | --- | --- |
| `khora-codegen-llvm` lowering | 252 KB, one file | 14 modules, 38 KB |
| `khora-types` checking | 205 KB, one file | 11 modules, 40 KB |
| `khora-rt` | 107 KB, one file | 16 modules, 16 KB |
| `khora-codegen-llvm` backend | 102 KB, one file | 9 modules, 19 KB |
| `khora-hir` body lowering | 84 KB, one file | 6 modules, 24 KB |
| `khora-perceus` | 53 KB, one file | 5 modules, 16 KB |

**Nothing changed behavior.** Each split was verified three ways: the function
definitions before and after, the doc-comment lines before and after, and the
baseline. The doc-line check earned its keep — a patch script failed halfway
through reuniting a comment with its function, deleting it from one file
without adding it to the other, and nothing else would have noticed.

Two visibility widenings were forced and neither leaves a crate: methods that
cross a module boundary are `pub(super)`, and `khora-types`'s `Checker` fields
are `pub(crate)` because the query layer builds one and reads what it inferred.
`khora-rt`'s modules are private and re-exported wholesale, because that crate's
API is a C ABI reached by symbol and `khora_rt::heap::khora_alloc` would be a
second name for one function.

**What the exercise found, beyond navigability.** Section banners had begun to
disagree with their contents in three of the five files, always in the same
direction: a section grows, absorbs a neighbor, and nobody renames it. The
worst was `backend.rs`, which had an empty "Drop glue" heading immediately
followed by "Closures" with the glue filed under the latter. A banner is a
promise with no compiler behind it, and a module is the same promise the
compiler checks.

---

## Phase 10 — Packaging and toolchain

Ordered by value, not by §6's numbering.

- **10.0 Prove the incrementality the rest of the phase assumes — done, and it
  was false.** `khora-hir/tests/incremental.rs`. The promise as `testing.md`
  worded it turned out to be trivially true; the claim one layer out was not.
  `Item` carries a `TextRange`, so a character typed into the first function of
  a file shifted every declaration below it, `ItemMap` compared unequal, and
  salsa correctly rebuilt `module_graph` and the `file_scope` of every importer.
  `file_scope`'s own doc comment had asserted the opposite since the day it was
  written.

  The fix is a barrier rather than a rewrite: `module_api` is a span-free
  projection of `item_map` that every *cross-file* query reads instead. It
  re-executes on each edit, compares equal, and the invalidation stops there.
  `item_map` keeps its spans for diagnostics and for go-to-definition. `Variant`
  lost its `range`, which nothing had ever read.

  A one-character body edit now re-runs the edited file's own item collection,
  scope and bodies, and nothing else. The whole of `docs/design/testing.md`
  §"What writing the first one found" is about why this was the right test to
  write first.

  The original entry, for the record:

- ~~**10.0 Prove the incrementality the rest of the phase assumes.** One test,
  first, because it is a prerequisite rather than a part: *editing a function
  body does not invalidate item collection for unrelated modules.* Everything
  asserted today is at the parse layer — `khora-db/tests/incremental.rs` proves
  an edit to file B does not reparse file A, and that reverting text is
  backdated. Item collection is a different query and nothing measures it. It
  is the claim 10.4 rests on, `khora-db` already logs query execution so the
  machinery exists, and if it is false that changes the language server's design
  rather than adding a bug to fix. From `docs/design/testing.md`.~~
- **10.1 Apply D12 at publication — the enforceable half, done.**
  `khora-manifest`'s `semver` module. `compatibility.md` is written entirely in
  terms of major, minor and patch, and none of it meant anything against a
  version string nobody parsed: `"1.2"`, `"v1.2.3"` and `"latest"` were all
  accepted, and the first place any of them would have been noticed is a
  resolver comparing two and giving an answer nobody could explain. A leading
  zero is refused too, so `01.0.0` and `1.0.0` cannot become two spellings of
  one version in a lockfile.

  **The rest genuinely waits on the registry.** The substance of "apply D12 at
  publication" is comparing a package's public surface against its previous
  published version and refusing a minor release that added a case to a sum
  type, a field to a record, or a requirement to a `with` row. There is nothing
  to compare against until something has been published, so this is blocked on
  the registry rather than on effort.
- **10.2 `khora-pkg` — mostly done.** `khora.lock`, a content-addressed store,
  transitive resolution and the task DAG all exist, and the exit criterion
  below is met. `crates/khora-pkg`, and `khora-codegen-llvm/tests/packages.rs`
  is the end-to-end proof.

  **A `git` source was added ahead of the registry.** The manifest modeled
  `path` and `version`, and neither exercises what a package manager is for: a
  path is not fetched, so nothing is hashed, pinned or cached, and `version`
  needs a registry that does not exist. `{ git = "...", rev = "..." }` is the
  smallest source that is really a source, and a git dependency with no
  revision is refused rather than quietly taking the default branch.

  A git package is pinned twice, to a full commit id and to the SHA-256 of the
  tree it produced. The commit id is what a server said it was serving; the
  hash is what arrived, and them disagreeing is the case a lockfile exists for.

  There is **no version solver**, because every source names one exact thing.
  Two packages wanting different revisions of a third is therefore an error
  naming both askers. That is where a solver goes when a registry arrives.

  Still open here: the orphan rule is not yet *enforced* across packages, and
  the registry and `khora publish` do not exist.

  Both things the outside review left at this bullet are done:

  - **The borrow table's rule is enforced rather than remembered.**
    `borrowed_arguments()`'s doc comment always said only bodyless declarations
    may appear, because a Khora body owns its parameters and releases them.
    Nothing checked it, and packages made it uncheckable by hand: the key is a
    bare type name, and anybody may declare a `Shared` with a `get`. The
    planner now takes `Defined` — what the program implements in Khora — and
    consults the table only for a pair nothing implements.

    Worth knowing before touching it: restricting the table to types `std`
    declares is the obvious fix and is **wrong**. A self-contained program may
    declare its own `Region` and let the runtime implement `defer`, which most
    of the backend's tests do, and refusing to lend to them reorders
    finalizers. `docs/design/reuse.md` §1.
  - **The `extern` hole is closed, not merely tested.** `permissions.md` had
    carried it as "cannot be implemented yet, because packages do not exist",
    which stopped being true earlier in this same phase — going to write the
    test is what noticed. `[permissions] extern = [..]` now decides which
    packages may declare a foreign function; `std` always may, absent grants
    everything, and `khora-cli/tests/permissions.rs` holds both the refusal and
    the two cases saying the hole is no wider than documented.

- **10.3 Linter — done, two of three, plus one 13.17 added.**
  `crates/khora-lint`, wired to the `[lints]` table through `khora check`. The
  third the entry asked for already existed: a `match` arm that cannot be
  reached is a *type error*, out of the same usefulness algorithm that decides
  exhaustiveness, and making it a lint as well would give one mistake two
  voices.

  `std`, all three examples, `packages/` and `bench/service` are clean.

  **They are narrow on purpose.** A lint people learn to ignore is worse than
  no lint, so where a judgment was available each takes the quiet side.
  `dangling-expression` reports only an expression that *cannot* do anything —
  no call, no assignment, nothing that could raise — which leaves out the
  general case of a call whose result is discarded, because deciding *that*
  needs a purity analysis rather than a table. `unused-capability` stays silent
  whenever the body contains any call, because a call may be forwarding the
  capability without naming it.

  **`discarded-result` is the narrow slice of the general case that is worth
  taking**, added under 13.17 because it had already cost twice. `expr!` is a
  mark on the effect row and the identity on values, so `db.execute(..)!` as a
  statement does nothing about the `Result` — `tests/postgres.rs` reported a
  transaction as committed when the server had aborted it, and
  `ledger_service` printed "schema ready" against a database that was not
  running. No purity analysis is needed: the *type* is the signal, and the
  escape is `let _ =`, which `std::db`'s deliberate rollback discard now
  writes.

  Sharpening the second is a small, well-defined piece of work: `BodyTypes`
  needs a per-call-site record of the labels the callee required. The checker
  computes exactly that in `check/effects.rs` to do its row subtraction and
  then drops it; `lambda_captures` is the same fact published for a different
  consumer and is the shape to copy. With it, "used" becomes "read, or required
  by something this body calls" and the call-free restriction goes away.
- **10.4 LSP — the half that answers, done.** `crates/khora-lsp`, and
  `khora lsp` starts it. Diagnostics (parse, type, and lints at their manifest
  level) and hover. Completion, capability inlay hints and rename are not
  here: each needs an index the server does not build, and a completion that
  half answers is worse than none.

  One thread, one message at a time. Nothing is slow enough yet to want
  cancellation, and a single thread means the database has one owner and no
  locking — worth keeping until something measured says otherwise.

  **10.0 is why this works at all**, and it is worth restating where it will be
  read: an editor asks the compiler a question after every keystroke, so a
  keystroke that invalidates the world is a language server that recompiles the
  world. One did. `khora-hir/tests/incremental.rs` holds it closed.

  Two things worth knowing before extending it. `serve` is generic over its
  streams, so `tests/session.rs` drives a whole session through two buffers
  with no editor and no subprocess — that is why there are seventeen session
  tests rather than none. And positions are UTF-16 code units by default while
  the compiler counts bytes: they agree exactly until the first accented
  letter, which is why `position.rs` has its own tests and why the negotiated
  encoding is echoed back in the `initialize` reply.
- **10.5 `khora bench` and filtering — done. Snapshots are not.**

  **`bench` had been in the grammar since phase 1 and nothing collected it.** A
  `bench` block parsed, type-checked, and then compiled to nothing and ran
  never — silently, which is the worst way for a promised feature not to work.
  Four places had to learn about it, and the last one is the reason it stayed
  hidden: without a synthesized signature in `type_map`, no instance is
  registered, so `emit_function` declines to declare the body, so the entry
  point's registration loop finds no function to point at. The build succeeds
  and prints `no benchmarks`.

  `khora bench` reports **P50, P95, P99 and a sample count, and no mean**. A
  mean over a run containing one scheduler preemption describes none of the
  iterations, and the tail is usually the interesting half. Percentiles are
  nearest-rank, so every number reported is a measurement that happened rather
  than an interpolation between two that did.

  Two limits worth knowing. There is **no `black_box`**: a bench whose body
  computes something nobody reads may be optimized away and will then report a
  few nanoseconds very confidently. Adding one means a compiler intrinsic, not
  a library function. And benches run **one at a time**, unlike tests —
  overlapping tests find tests that lie, and overlapping benches contend for
  cores and measure that.

  `--filter` on both, matching a name by substring, read from `argv` rather
  than from the environment so the compiled harness behaves the same when
  somebody runs it by hand. A filter that matches nothing says how many it
  skipped, because otherwise it reads identically to a file with no tests and
  one of those is a typo.

  **Snapshots with `--update-snapshots` are not written.** They need a file
  format, a comparison that reports a readable diff, and an assertion API in
  `std` — the last of which is a language-surface decision rather than a
  toolchain one, since `assert_snapshot` has to name the file it is comparing
  against.
- **10.5.5 Toolchain versions — done.** Not previously on this list, and it
  should have been: everything above assumes one Khora on the machine, and the
  moment a project has a lockfile it also wants to say which compiler produced
  it.

  ```toml
  [toolchain]
  version = "0.1.0"
  ```

  **In `khora.toml` rather than a file of its own**, which is the opposite of
  what Rust and Node do. Their argument — a compiler version is not a property
  of the package — is good, and it loses to a simpler one: a project with two
  files describing how to build it has two that must both be found and both be
  committed, and only one anybody remembers.

  Toolchains live in `$KHORA_HOME/toolchains/<version>/bin/`, the same root the
  package store uses, so a machine has one Khora directory rather than two.
  `khora` hands over to the version pinned by **the project the command names**,
  or by the working directory when it names none. A line this build cannot
  parse goes to the working directory's pin, so inside a project pinning a
  version with flags this build has never heard of, those flags still work —
  which is the whole point of a pin.

  **A missing pinned version stops the build.** Falling back is the exact
  failure the feature exists to prevent: a build that quietly used a different
  compiler looks like it worked.

  **`khora` installs `khora`.** `khora toolchain install [version]` downloads
  a published release, verifies it against the checksum published beside it,
  and unpacks it into `toolchains/<version>/`; `khora update` is that plus
  making it the default, which is what somebody wants nearly every time. There
  is no second program, which is 13.25's whole argument: Rust makes a newcomer
  learn that `rustup` and `cargo` are different things before they can use
  either, and nothing here needs that split.

  **The bootstrap toolchain is the one on the path**, where `install.sh` put
  it, and is never replaced. Everything installed afterwards sits beside it
  under `toolchains/`, and `<home>/default` — one line, one version — chooses
  between them. So going back after a bad update is
  `khora toolchain default <old>` rather than a reinstall, and
  `khora toolchain list` shows the bootstrap alongside the rest so that the old
  version is visible to go back *to*.

  **A default and a pin are not the same kind of thing.** A pin is what the
  project requires, so a pinned version that is not installed stops the
  command. A default is a preference somebody expressed once, possibly about a
  toolchain since removed, so a missing one warns and runs what is on the path
  — refusing every command in every unpinned directory would be a machine that
  has to be repaired before it can be used.

  Two things worth knowing before extending it. `khora toolchain ...` never
  hands over, because otherwise standing in a project whose pin is missing
  leaves you unable to run the command that installs it — the pin becomes a
  trap. And there is **no `install`**, because there is nothing to download
  from; `link` registers a build already on disk, and copies rather than
  symlinks so a `cargo clean` cannot leave a toolchain pointing at nothing.

- **10.5.6 An MCP server, so an agent can ask the compiler — done.**
  `crates/khora-mcp`, started by `khora mcp`. Also not previously on this list.

  **The premise is that no model has seen Khora.** An agent asked to write some
  produces something plausible — it borrows enough syntax from Rust and enough
  ideas from Effect that a good guess is easy — and is wrong in ways it cannot
  detect by reading. The failures with no analog elsewhere are the expensive
  ones: a capability that must appear in a `with` row, an error that must
  appear in `raises`, `Share` on anything crossing into a fiber.

  So the server is not documentation. It is `khora_check`: the agent writes
  Khora, the real compiler answers with real diagnostics against the real
  `std`, and the agent learns from the answer. That loop needs no training data
  and cannot go stale, because the thing answering is the thing that will
  compile the code. Four other tools — searching `std`, the grammar, the design
  notes, the formatter — exist so the first guess is worth checking.

  Version-aware for free: `khora mcp` goes through the toolchain shim, so a
  pinned project gets that compiler and that `std` answering.

  Two things to know. The transport is **newline-delimited JSON**, which is MCP
  stdio and is *not* what `khora-lsp` uses — LSP frames with `Content-Length`,
  and confusing the two gives a client that hangs on the first message. And a
  tool failure comes back as content with `isError` rather than as a JSON-RPC
  error, because an agent can read the first and usually cannot see the second.

- **10.6 Cross-targets**: `x86_64-unknown-linux-musl`, `aarch64-apple-darwin`.
- **10.7 WASM build plugins** via wasmtime. Last: largest scope, least critical,
  and it needs D4 settled first.

Note that A7 pulls the *quality* of diagnostics and LSP latency forward into
Phases 2 and 3. What remains here is surface area, not standards.

**Exit — met for 10.0 and 10.2.** A package built outside this repository,
resolved through `khora.lock`, compiled and run:

```
$ khora build src/main.kh
built ticket from 14 module(s)
$ ./ticket
910a2dec-8902-4cc1-beeb-8da1658eec67
```

`uuid` is at `~/dev/khora-uuid` — RFC 4122 version 4, eleven of its own tests,
no permissions at all because randomness arrives as the caller's capability. It
is not in this repository and not in `std`.

The repository's own proof is a test rather than an example, because an example
whose manifest reads `file:///C:/Users/...` builds on one machine.
`khora-codegen-llvm/tests/packages.rs` builds the repository, the commit, the
manifest and the app in a temporary directory, then compiles and runs. The
package it builds has a type, an `impl` of a standard library trait and a
generic, so the expected output only appears if a dependency's types are
visible, its trait impls are found by the consumer's checker, and
monomorphization crossed the boundary.

10.0's test still passes, which was the thing to watch: a resolver is the most
likely thing to make item collection depend on something it should not.

**Watch D15 throughout.** Not an item to schedule; a thing to notice. The
trigger is measurable and this is the phase where a language server starts
asking the compiler questions it was never asked before: introduce a
post-typecheck core IR when code generation must reconstruct semantics from
three or more independently-computed side tables to lower one ordinary
expression.

---

## Phase 11 — The scheduler

**A fiber becomes a stackful coroutine multiplexed onto worker threads**, which
is what `docs/design/fibers.md` decided a fiber *is*. Phase 5.3 shipped the
interface and made each fiber an operating-system thread, on the argument that
a program cannot tell the difference. That argument is sound and it has a
price, and this is the entry that names the price rather than leaving it in a
design note.

**Why it is load-bearing rather than an optimization.** A fiber costs about
33 KB today, so a server holds thousands of connections and not hundreds of
thousands — `std::net::http` says so in its own doc comment, and
`docs/positioning.md` claims Khora should be a candidate wherever a team
compares Rust, Go and TypeScript. Go's answer to that comparison *is* cheap
goroutines. Until this lands, the honest version of the claim is "for services
with hundreds of concurrent callers", which is a smaller claim than the one the
positioning makes.

It is also what makes the language's concurrency bet pay. Khora has **one**
concurrency model on purpose: the state-machine transform was rejected outright
because "can this suspend" colors every call graph, and there is deliberately
no non-blocking socket API for a framework to build a competing event loop on.
The upside is that there is no tokio-versus-async-std schism to have and every
library composes with every other. The downside is that the ceiling is the
runtime's alone to raise, and nobody else can work around it.

**What it costs**, from `docs/design/fibers.md` §"a real project":

- context switching, which is per-target assembly;
- stacks that start small and grow, which needs guard pages or segmentation;
- a work-stealing scheduler across worker threads;
- and the part that is easy to forget: **a reactor**. A scheduler whose fibers
  make blocking syscalls parks a worker thread per blocked fiber and has bought
  nothing, so `khora-rt` needs `epoll`, `kqueue` and IOCP underneath. That work
  stays inside the runtime — no Khora program sees a readiness API, and
  `std::net::socket` keeps its blocking shape — which is precisely the property
  that lets every existing program benefit without being rewritten.

**What it does not change: anything a program can see.** No signature in `std`,
no line in a reference application, no `async` keyword. `Fiber::spawn`, `join`,
`cancel` and the nursery mean what they meant. That is the whole reason 5.3 was
allowed to ship threads, and this phase either honors it or invalidates the
decision retroactively.

**Ordering.** After Phase 10 rather than before, and it is a genuine trade: the
scheduler is one deep piece of runtime work that one person does, while
packaging is what lets anybody else do anything at all. If the goal changes to
"be credible for services" before "be contributable to", these swap.

**Exit:** a hundred thousand fibers, each holding an idle connection, on a
machine that could not hold a hundred thousand threads — and every test in the
suite passing unchanged, because none of them can tell.

**Designed before it is built: `docs/design/scheduler.md`.** An outside review
went through this entry and the runtime, and most of what it asked for is
adopted there. Four things are worth pulling up to here, because they change
what the phase *is* rather than how it is done.

- **Yield points are not cancellation points.** The largest addition. A
  cancellation is observed at `!` in something that can raise, so
  `fn crunch() { while true { calculate() } }` has no cancellation points at
  all — which is fine on a thread and owns a worker forever on M:N. The runtime
  needs a second, cheaper idea: a safepoint that asks "should somebody else
  run?", cannot fail, and unwinds nothing. Loop back-edges are the required
  site, and emitting them is a **compiler** change, which is why it is decided
  now rather than discovered in the middle.

- **The reactor's interface is operation-oriented, not readiness-oriented**,
  which is where the design disagrees with the obvious answer. A
  `register/poll/wake` interface is epoll's model, and IOCP is
  completion-based; forcing IOCP to fake readiness costs a buffer and a copy on
  the platform this compiler is developed on. Submitting an operation and
  suspending until it completes is native on Windows and easy to emulate on
  epoll and kqueue — the retry lives inside the backend and the scheduler never
  learns it happened.

- **Growable stacks and an object-graph-ignorant scheduler pull against each
  other**, and the usual resolution does not survive the target. Growing by
  copying needs to know which stack slots hold references, which is exactly the
  knowledge Perceus lets the scheduler avoid. Growing by guard page keeps that
  separation and splits a mapping per stack — and Linux's `vm.max_map_count`
  defaults to **65530**, so a hundred thousand fibers with guard pages fails to
  allocate long before it runs out of memory. The recommendation is one large
  reservation carved into fixed slots with a prologue stack-limit check, which
  costs one mapping, commits lazily, needs no stack maps, and turns overflow
  into a clean error naming the fiber.

- **One thread-local in the runtime is already a bug waiting for this phase.**
  `shared.rs` keeps a per-fiber id in thread-local storage so `Shared::update`
  can refuse re-entry. Under M:N it fails in both directions, and the worse one
  is the false positive: a fiber scheduled onto a worker whose previous
  occupant holds the lock reads the same id, matches the recorded holder, and
  is killed with `fatal()` for a re-entry it never performed. A correct program
  aborts, dependent on timing. The runtime needs an explicit current-fiber
  pointer.

Staged **11A–11F** so a failure is attributable: the context switch first, then
workers and fairness, then the reactor and timers, then stealing, then the
bounded blocking pool, then soak. Khora stays buildable throughout; threads
remain the implementation wherever a backend has not landed.

**Where it has got to.** 11A through 11G are built, on Windows and on Linux —
the latter through `scripts/check-linux.sh`, which runs the runtime's tests
under WSL2 and is now part of the baseline. `Fiber::spawn` still makes threads,
deliberately, until the remaining backends land.

| | |
| --- | --- |
| 11A | context switch, and fiber identity that survives it |
| 11B | workers, queues, and a loop back-edge safepoint from the compiler |
| 11C | the wait protocol, timers, park and wake, cancel-while-waiting |
| 11C.2 | a `poll` reactor, so a socket read suspends a fiber and not a worker |
| 11C.3 | `recv`, `send` and `accept` that suspend a fiber rather than a worker |
| 11D | work stealing, so a burst spawned on one worker reaches the others |
| 11E | a bounded blocking pool, and `std::fs` routed through it |
| 11F | adversarial soak, a full state audit, and the scale numbers |
| 11G | `std::net` and `Fiber::spawn` wired to it, behind `KHORA_FIBERS` |
| 11H | the reactor could not be woken, and that was the twelve times |
| 11I | idle workers poll the backend themselves — 55% to 63% of threads |
| 11J | **next** — the wake path's remaining locks, then epoll, kqueue and IOCP |
| — | epoll, kqueue and IOCP, which is what the *socket* scale row waits for |

Measured on both platforms now, and they agree to within one per cent. **A
hundred thousand fibers waiting at once cost 407 MB and every one of them
woke** — about 4,270 bytes each, against roughly 33 KB for a thread, and flat
from a thousand up. The round trip is 1.04 s on Windows and 4.49 s on Linux.
And the compiler's safepoint is under `bench/service`'s noise floor: 800,730
req/s without it against 796,116 / 781,456 / 784,215 with, where the spread
among the three is wider than the gap.

**`vm.max_map_count` has an answer.** Two mappings per fiber, so a kernel at
the traditional default of 65,530 caps a program near 32,700 fibers. The one
measured here allows 1,048,576. The slot allocator the design argued about is
the fix if that ever bites, and it is not needed to reach the phase's number.

Three things found by building it rather than by designing it:

- A yielder installed once per body rather than once per resume is undefined
  behavior that *looks* like it works, because every yielder switches back to
  the same worker. It survived a three-fiber interleaving test and became an
  access violation at five hundred fibers across four workers. The regression
  test keeps a value on the fiber's own stack across a suspension, which fails
  deterministically with three.
- The slot allocator the design argued for is not needed on Windows: stacks
  commit one page each and stay flat to a hundred thousand. Linux is unmeasured
  and is where `vm.max_map_count` would bite.
- The safepoint is a call and a budget rather than the inlined flag and timer
  the design assumed, and costs less than either was expected to.
- **A thread-local read on both sides of a stack switch is a use-after-move of
  the thread itself.** The compiler computes a thread-local's base address once
  and reuses it across a function, which is correct everywhere except in a
  scheduler, where the thread can change in the middle of one. `coro.rs` did
  exactly that with the yielder, and the result was a `SIGSEGV` a quarter of
  the time on Linux, never on Windows, landing on an unrelated thread long
  afterwards. Reading the code did not find it and neither did assertions,
  which perturbed the timing enough to hide it; core dumps and ThreadSanitizer
  did. `docs/design/scheduler.md` has the account, and the rule it produced
  applies to every thread-local this runtime touches.
- **Wiring it up found what six commits of testing could not.** Every number
  in 11A–11F measures the scheduler in isolation, and all of them are good: a
  hundred thousand waiting fibers cost 407 MB rather than 3.3 GB, and the soak
  runs millions of them without losing one. Then `bench/service` went through
  it and answered **59,965 requests a second against 760,771 on threads**, one
  machine, one sitting, which is the only comparison `bench/README.md` says
  travels. Correctness was never the problem — the HTTP conformance suite
  passes on both paths, pipelining and all — and no amount of soaking would
  have said so. 11H is that number.
- **A scheduler's bugs are arithmetic, not answers.** Nothing in 11F was
  found by a test that computed something wrong; every one was a count that
  did not come back to zero, and the instrument that found them —
  `Scheduler::audit`, naming all six places a fiber can be — was worth more
  than any individual test. The corollary is that the audit has to be
  *complete*: a waker carrying a task between two queues is a place, and
  omitting it reported ten fibers missing on four workers.
- **And the rule was not believed hard enough the first time.** Having found it
  in the yielder, the design doc asserted that the other four thread-locals had
  been checked and were fine. Stealing disproved that within a day: `current()`
  had the identical bug, a fiber asked who it was and was told about a
  different one, and the worker that panicked took the fiber it was holding
  with it. Every thread-local in `khora-rt` now goes through an
  `#[inline(never)]` accessor, with the safepoint budget the one documented
  exception.

Two things the review assumed were missing and are not. `bounded_nursery`
already exists, so the backpressure that cheap fibers make necessary has its
primitive. And `Shared<A>` exists, which unblocks the one item `fibers.md` left
open — a child's failure reaching its nursery rather than stderr — and that is
worth finishing alongside the scheduler, since structured concurrency is not
complete until a failing child cancels its siblings and hands its parent a
typed error.

---

## Phase 12 — What a service needs that Khora has not got

Phase 11 finished the concurrency claim. This is the list of everything else
`docs/positioning.md` promises and the tree does not have, found by reading the
positioning against the code rather than by planning.

**Two of these contradict the positioning outright**, which is why they are
first. The rest is ordered by what blocks deployment, then by daily friction.

`docs/design/ecosystem.md` §"Applying the rule to what is not written yet"
decides for each of these whether it is `std`'s, a package's, or neither, and
most of them are neither — they belong to the compiler or the runtime. Nothing
below should widen `std`.

### 12.0 `Decimal` — the positioning's own claim — **done, without the literal**

`std/decimal.kh` and `crates/khora-rt/src/decimal.rs`. A scaled integer: a
significand counted in steps of `10^-scale`, exact for anything written in
decimal, which is what money is.

*Written when the significand was sixty-four bits and almost all of the module
was Khora. It is a hundred and twenty-eight now and the arithmetic is all in
the runtime — see §"Unboxed records" below for why, and `numbers.md`
§"Sixty-four bits, and why it had to be a hundred and twenty-eight" for what
changed. What follows is the original entry.*

Add, subtract, multiply, compare and rescale were `Int` arithmetic with the
scales lined up, trapping on overflow like every other number. Only division
needed the runtime, because its intermediate overflows sixty-four bits for
ordinary money and is done in a Rust `i128` nobody above has to see.

Seven tests compile and run, and the first is the one that matters:
`0.1 + 0.2 == 0.3` is `exact`. Also that `1.0` and `1.00` are equal, that `1.50`
prints as `1.50`, that a hundred pounds splits three ways to `33.33` with a
penny left over, that half-to-even sends `0.125` down and `0.135` up, and that
`1e-3` is refused as text because a number in exponent notation has been
through a float somewhere.

**The literal is not built.** `numbers.md` specifies `0.01d` and it stays
worth doing — an exact *constant* is most of the point — but the type without
the literal is useful and the literal without the type is not.

The original entry:


`positioning.md` says "particularly well suited to financial reconciliation".
There is no exact decimal type anywhere: not in `docs/design/numbers.md`, not
in `std`, not in `khora-types`. Only `Int` and `Float`, and `Float` deliberately
implements neither `Eq` nor `Ord` because its equality is a trap. An engine that
cannot represent ten pence reconciles nothing.

First because it is `std`'s and partly the language's, and because everything
written before it that touches money will have to be written again after.
`numbers.md` §"Decimal" has the four decisions.

**The literal is decided: `0.01` stays a `Float`, and a decimal is `0.01d` or
`Decimal::of(...)`.** Making bare decimals exact would be the single most
visible thing about the language and would make it a finance language whatever
the documentation said — and `positioning.md`'s first paragraph says it is not
one. Finance is what this is tested against, not what it is. That makes `0.01d`
the language's first literal suffix, which `numbers.md` spells out along with
the three lexer traps in it.

### 12.1 Civil dates and time zones — **done, and the split held**

`std/time.kh`. `Date`, `Time`, `DateTime` and `Offset`, on the proleptic
Gregorian calendar, with Howard Hinnant's civil-day algorithms — exact over the
whole range of an `Int`, no tables, and no leap-day special case because
shifting March to the start of the year removes it from the middle of the
arithmetic.

Eight tests against dates whose answers are known independently: 1900 is not a
leap year and 2000 is; the thirty-first of February is refused rather than
rolled into March; the millisecond before the epoch belongs to 1969, which is
where a truncating division puts the answer a whole day out; and four weekdays
including the moon landing.

**The tzdb is not here and cannot be**, exactly as `ecosystem.md` argued.
`Offset` is minutes east of UTC — an answer — and the rules that produce one
are a dataset released several times a year, which nothing behind a
compatibility promise can carry. A program that stores UTC and renders with an
offset it was handed is correct forever; one that bakes in zone rules is wrong
the next time a government moves a clock.

One thing found while writing the tests: `2024-02-28` plus 366 days is
`2025-02-28`, not the first of March, because the span contains the leap day.
I expected March and the calendar was right.

The original entry:


`Clock` gives `unix_millis` and `monotonic_millis`, and that is the whole of
time. Reconciliation is date-bucketed by its nature — value dates, settlement
dates, business-day calendars, what day it was in Tokyo — and none of that is
expressible.

The split is the interesting part and `ecosystem.md` argues it: the **types** are
`std`'s, and the **IANA database** cannot be, because it is a dataset released
several times a year and `std` is behind a compatibility promise that cannot
move that fast.

### 12.2 Cross-compilation — **step one done, and wasm comes out of it**

`KHORA_TARGET` now takes a target triple as well as the three platform names,
and `target_machine` initializes every backend inkwell was built with rather
than only the host's. `crates/khora-codegen-llvm/tests/targets.rs` reads the
first bytes of what comes out: **a WebAssembly module, an aarch64 ELF and an
x86-64 ELF, all emitted from a Windows host**, and a triple with no backend
refused by name.

Reusing `KHORA_TARGET` rather than adding a flag beside it is deliberate. It
already chose which `std` files a build reads; a second setting could disagree
with it, and then a build would generate for one platform while compiling
another's bindings.

**Nothing runs on another machine yet.** Steps two to four — a cross-built
`khora-rt`, a linker and sysroot, and a toolchain that fetches them — are not
done, so a cross build stops at the link. It now says so usefully: the raw
failure was `lld-link: unknown file type` about a perfectly good aarch64
object, and it now names the target the object was for and what is missing.

One thing worth keeping, **since fixed**: `family_of` mapped `wasm32` to the
`linux` `std` files, which was wrong — a Worker has no sockets and no
filesystem. It was written down in `khora-db` as the next thing that had to
change, and then was not for several entries. A comment admitting a bug reads
like a decision and is an outstanding defect; this one shipped underneath wasm
code generation.

WebAssembly is its own family now, and `_native` marks the five unsuffixed
modules that call an operating system — `fs`, `env`, `process`, `net/http`,
`net/tls`. A wasm build selects eight `std` files rather than sixteen, and
`portability.rs` checks that the remainder has no dangling import, which is the
failure removing modules actually causes. `docs/design/targets.md` §"Which
`std` a wasm build gets".

The original entry:


`khora-codegen-llvm` calls `initialize_native` and `get_default_triple`; there
is no `--target`. Competing with Go without `GOOS`/`GOARCH` is a losing
position: no arm64 container, no musl static binary in a `scratch` image, no
macOS build from a Linux runner — and that last one is what
`.github/workflows/runtime.yml` pays a ten-times billing multiplier to avoid.

**WebAssembly is wanted for edge hosting** and is the hardest consumer of the
same mechanism, so it goes second rather than first. `docs/design/targets.md`
has it in full, including the part that is not a matter of effort:
**WebAssembly cannot switch stacks**, so Phase 11's coroutines cannot exist
there until the stack-switching proposal ships. The recommendation is to ship
wasm *without* fibers — an isolate is single-threaded anyway, and 11E's
blocking pool already falls through to inline when there is no worker to
protect — rather than pay Asyncify's cost on every wasm user.

**The first wasm target is `wasm32-unknown-unknown`, for Cloudflare Workers**,
which is the motivating platform. It settles several questions at once: the
host does the networking, so sockets and TLS are not needed; the isolate is
single-threaded, so the no-fibers build is the right one; and there is no
filesystem, so `Db` is satisfied by D1 behind the capability rather than by
SQLite. Fastly and Spin want `wasip1` instead, so a second wasm target is
separate work rather than a rename.

That document also records a correction worth keeping: **AWS CloudFront does
not run WebAssembly.** CloudFront Functions is restricted JavaScript and
Lambda@Edge is Node or Python.

### 12.3 Observability — **the middle layer, done**

`std/trace.kh`. The vocabulary — `Context`, `Span`, `Attribute`, `Value`,
`Status` — plus W3C `traceparent` in both directions, a `Tracer` effect, and a
no-op handler that is the default because tracing which costs when it is off
gets turned off.

Five tests, and the ones that matter are about the wire format, since that is
the only part another system reads: a header round-trips exactly, the sampled
flag survives, and six malformed headers are refused — short, wrong version,
uppercase hex, wrong separator, non-hex digits. A header half-read is a trace
joined to the wrong parent, which is worse than starting a fresh one.

**The rank-2 question `observability.md` left open turned out not to need
answering.** A scoped `around` is generic in the body's result, and an effect
field that is itself polymorphic is a different feature from ordinary
generics — so `around` is an ordinary generic *function* that takes the tracer
as an argument instead. Same scoping, no type-system change, and the effect
stays monomorphic.

Exporters remain a package, by the same rule that keeps Postgres out. What is
not built yet is the part `observability.md` calls the real middle layer:
propagation across a spawn, a steal and a cancellation, which needs the
scheduler to carry the context. The types exist for it now.

The original entry:


Nothing in `std` emits a log line, let alone a span. For services, workers and
event consumers that is disqualifying — and Khora can do it better than the
ecosystems it is competing with, because the three things that make
instrumentation manual elsewhere are structural here: a capability is an
interception point, a fiber's lifetime is a span's lifetime, and code generation
already inserts runtime calls at loop back-edges.

`docs/design/observability.md` has the design. `std` owns propagation and the
vocabulary; exporters are a package, by the same rule that keeps Postgres out.

### 12.4 Debug information — **line tables and locals; heap layout not**

A trap used to say what happened and not where:

    khora: Int addition overflowed

and that was the whole of it, in a program of any size. `khora_bounds_fail`'s
own doc comment said "the useful thing to do is say where", which it could not.
Now:

    khora: Int addition overflowed
       6: deep
                 at examples/demo/src/main.kh:6
       7: middle
                 at examples/demo/src/main.kh:10
       8: main
                 at examples/demo/src/main.kh:15

**What is emitted.** `khora-codegen-llvm/src/debug.rs`: a compile unit, a
`DISubprogram` per emitted function naming its own file and line, and a debug
location on every expression. One `DIFile` per source file, because a build is
whole-program — a specialization of `List::map` belongs to `std/list.kh`
however deep in an application it was reached from, and a backtrace that walks
out of user code into `std` should say so. DWARF everywhere, CodeView on an
MSVC target, chosen by the triple.

**And the locals, since.** Every slot gets a `DILocalVariable` and a
`dbg.declare`, so a frame lists what is in it:

    units: Int    = 7
    wide:  U8     = 3
    flag:  Bool   = true
    label: String = 0x7ff6...

Scalars are described exactly — `Int` is `DW_ATE_signed` at 64 bits, `Bool` is
`DW_ATE_boolean`, `U8` is unsigned and eight — so a debugger prints them rather
than showing a word. A boxed value is a **named pointer**: the type's name and
the address, which is what a frame can show without the heap layout.

**What is still not there** is following that pointer. Describing `KhoraHeader`
and every ADT's field layout as DWARF structs is a third piece of work, and
separating it was right: the names, the lines and the scalars are most of the
distance from a bare backtrace, and none of them needed the layout.

**One thing cost an hour and is worth knowing.** Since LLVM 19 a `dbg.declare`
is a *debug record* rather than an instruction. inkwell 0.10 aliases the C
entry point to the record one — correctly — and then wraps its return in an
`InstructionValue`, whose constructor asserts `value.is_instruction()`. Every
test that compiled a function with a local died inside the crate. The record is
created correctly and only the wrapper is wrong, so `debug.rs` calls
`LLVMDIBuilderInsertDeclareRecordAtEnd` through `inkwell::llvm_sys` and ignores
the return.

### Four places it silently did nothing, which is the story worth keeping

Every one of these verified clean, produced no error, and emitted no usable
debug information. That is this feature's failure mode: it does not break, it
evaporates.

**The builder keeps its last location across functions.** `Debug::leave`
forgot the subprogram but the *builder* held the location, and the next
function's `alloca`s inherited it. LLVM's verifier calls that "!dbg attachment
points at wrong subprogram" — a failed build, and the right answer: a location
naming another function's scope is not a worse answer, it is a corrupt one. 42
tests caught it at once.

**A lifted lambda is not its enclosing function.** The closure pass re-entered
the *owner's* symbol, so `create_function` attached a second `DISubprogram` to a
function that already had one, and every instruction in the lambda pointed at a
scope it was not in.

**The linker discards what it is not asked for.** The object carried `.debug$S`
and `.debug$T`; the executable had neither and no PDB was written. Perfect
metadata, emitted into an artifact that threw it away. `-g` on the link.

**The trap handler's own frames are not the answer.** Six frames of
`backtrace_rs` and `force_capture` sat above the line that overflowed, and the
top of a backtrace is what anybody reads first.

Which is why the tests assert on **the output of a program that trapped**
rather than on the metadata. Every intermediate check — the IR has
`DISubprogram`, the object has debug sections — passed at a point where the
feature did not work.

### The cost, measured

| | executable | cold build |
| --- | --- | --- |
| `risk_analyzer`, debug info on | 5,898 KB | 2,470 ms |
| off (`KHORA_DEBUG=0`) | 3,816 KB | 2,192 ms |

About 2 MB and 13%, which is what `-g` costs in any toolchain. **On by
default**, and that is a decision worth revisiting rather than a law: there is
no release mode to hang it off yet, and the default that serves a language
being brought up is the one where a crash can be read. It should become part of
an optimization level when there is one — and 12.2 makes that sooner rather
than later, because a Cloudflare Worker has a size limit and 2 MB of DWARF is a
material fraction of it.

Backtraces themselves are behind `RUST_BACKTRACE`, the switch every Rust binary
on the machine already answers to rather than a Khora-specific one nobody would
guess. A trap without it says how to get one.

**Verified on Windows only, locally.** The DWARF half — every non-MSVC target —
is exercised by CI's backend job on ubuntu and macos and by nothing on this
machine, because WSL has no LLVM. That is a gap in what was checked before
pushing, not a claim about what works.

### 12.5 Database access — **the capability and the contract, done**

`std/db.kh`. The `Db` effect, the `Cell`/`Row` types two packages must agree on
to exchange a result, a deliberately coarse `DbError`, and `transaction`.

**`transaction` is the whole reason the module is in `std`.** A caller who
writes begin, body and commit by hand has written the correct thing only for
the path where nothing goes wrong; the paths where something does are the ones
that leave a connection holding locks until somebody restarts the service.
Four tests run against a handler that prints what it was told to do, so the
transcript *is* the assertion: a body that returns commits and does not roll
back, a body that fails rolls back and never commits, a refused commit is
reported as itself, and cells do not coerce.

`Cell::Money` carries a `Decimal` and there is no `Float` variant, which is
12.0's argument applied here: a `NUMERIC` column read through a float is a
number that has already lost.

**Still open, and it is the half that matters most:** rolling back when the
fiber is *canceled* rather than when the body returns an error. That needs
`Region`'s `defer` threaded through `transaction`, and the doc comment says so
where it will go.

### Three things this cost, which are worth more than the module

Writing the tests hit three rough edges, none of them in the database code.

**`+` on `String` did not infer inside a closure — since fixed, and it was
not about handlers.** `soFar + "begin;"` in a `Shared<String>` update reported
`arithmetic: expected Int, found String` with the parameter annotated `String`.
Recorded here as a handler problem because that is where it was met; it was
nothing of the sort. `+` on a `String` failed inside **any** closure, and two
separate bugs were stacked under it — see "The closure that could not
concatenate" below. `std/json.kh` was unaffected only because its
concatenations are of literals and named-function parameters, never of a
closure's.

**A generic error parameter did not monomorphize.** `transaction<A, E: Show>`
failed with "`problem` has no type the backend can represent" even where `E`
was plainly `String`. The signature is now concrete in `DbError`, which is
better design anyway — but it was chosen under pressure from a limitation, not
freely, and that is worth recording.

**A diagnostic named the wrong problem, again.** An ambiguous type variable —
a body that only ever returns `Err`, so nothing says what `A` is — reports
"`answer` has no type the backend can represent; phase 2 handles `Int`,
`Bool`, `String`, `()` and ADTs". The type is not unrepresentable, it is
*unknown*, and the message sends the reader looking at the backend's
capabilities instead of at their own annotation. This is the second such
message this session; `vision.md` non-negotiable 4 says diagnostics are the
product.

The original entry:


Nothing. `ecosystem.md` decides the shape: the `Db` capability, the row and
value types, and **what a transaction does when its fiber is canceled** belong
to `std`; the SQLite engine is a first-party package; Postgres is a package.
The transaction-under-cancellation contract is the middle layer here and the
only part that fails in production rather than in testing.

### The closure that could not concatenate — two bugs, one symptom

Chased because 12.5 left it undiagnosed, and it was worth the hour: the
symptom was one line in one test, and underneath it were two independent
defects, each of which silently mistyped correct programs.

**One: the string check ran before zonking.** `infer_binary` asked
`matches!(left, Type::Str)` on whatever `infer` handed back, and two lines
below it the arithmetic branch asked the same question of the *zonked* type.
A `String` that arrives as a solved inference variable — which is what every
closure parameter is — answered "not a string", fell through to arithmetic, and
was reported as `expected Int, found String`. Only two literals worked. That
one branch zonked and the other did not was the whole of it.

**Two: a closure parameter's annotation was dropped in lowering.**
`lower_lambda_named` read `p.name()` and never `p.ty()`, so `fn (s: String) =>
…` reached the checker with the annotation gone and the parameter got a bare
variable. This is errata 36 exactly — `let x: Bool = 5` compiling clean —
committed a second time in a different place, and the `TypeRef` doc comment
that describes the first sits forty lines from the code that repeated it. An
annotation that is only a comment is worse than no annotation, because it is
believed.

The two hid each other. Fixing the zonk alone still left `let g = fn (s:
String) => s + "b"` broken, because a closure in a `let` has no call site yet
to hint from and the annotation is its only evidence.

**And a third thing, found by fixing the first two.** `fn s => s + "b"`, with
nothing on the left to go on, defaulted the variable to `Int` and then reported
the *string literal* as the mismatch — naming the wrong operand in a line where
nothing is wrong. The left operand decides which arithmetic this is, but it can
only decide when it knows something; where it is still a variable, a `String`
on the right settles it, because there is no `Int + String` to be ambiguous
with. Arithmetic defaults exactly as it did.

Regressions in `khora-types/tests/closures.rs` for each, and one in
`khora-codegen-llvm/tests/shared.rs` that accumulates a log through
`Shared::update` — compiled and run, because the original symptom was a program
and not a judgment.

### A type name that names nothing — **fixed**

Found while confirming the concatenation fix, by writing down what the compiler
*should* say and checking, and the most serious thing this session turned up.

**`fn f(x: Wibble) -> Int { 1 }` type-checked clean.** Unresolved names become
`Type::Adt { home: None }`, whose comment says the error is "already an error
where the name was resolved" — and `TypeHomes::of` says the same thing. For a
*value* name it is true, and `cannot find x in this scope` is reported. For a
type name nothing resolved it and nothing complained. Two comments asserting
that somebody else handles it, and nobody did.

What kept it alive is that the consequence looks mild. The invented type is
nominal and distinct from everything, so it never unifies and genuine
mismatches are still caught — reported as ``this function returns `Wibble`, but
its body has type `Int` ``, which reads as two real types disagreeing. The
reader goes looking for a mismatch instead of for a typo, and a typo in a
signature is the ordinary way to meet this.

The same gap made a bound naming no trait surface as ``no method `hi` on `A`,
whose bounds are `Wibble` `` — blaming the method for the bound's problem, and
reading as though `Wibble` were a real trait that happens to lack `hi`. One
fix covers both, because a bound is a type mention.

`khora-types/src/unresolved.rs`, walked over the syntax rather than over
resolved types: the point is to report the written name where it was written,
and by the time a `Type` exists the range is gone. Deliberately narrow in two
places — every type parameter in a declaration counts as one scope rather than
being scoped precisely, and a qualified name is passed over — because a
diagnostic that has never existed before earns its place by never being wrong,
and both narrowings can only make it report less.

Ten tests, half of them cases that must stay quiet: the builtins, type
parameters in their own declaration, `Self` and `Self::Item`, function and
tuple types, positional variant payloads. The real check was the corpus — all
of `std`, both reference applications and the whole test suite pass with it on,
which is what says the over-approximations are the right ones.

### 12.6 A C export surface — **done**

`khora build --lib`. `docs/design/c-export.md`.

```khora
pub extern fn price(units: Int, scale: Int) -> Int {
  units * scale
}
```

Two words the language already has: `extern` is the C boundary, `export` is
visible outside. A body tells the directions apart, which is a rule that
already existed — errata 5 makes a body optional, so `extern fn` without one is
a symbol to find at link time and with one is a symbol to publish.

**The spelling was decided against a manifest section, and the manifest was the
anti-pattern.** `permissions.md` draws Khora's line: a decidable fact about the
program goes where the compiler keeps it, a policy about values and trust goes
in the manifest. `check_extern_allowlist` is the two layers working — the
source declares `extern fn`, the manifest permits it **by package name**, and
the manifest never names a function. "Is this part of the C ABI?" is a per-item
type-level fact that constrains the signature, so a `[lib] exports = [...]`
list would have been the first manifest key naming functions, imposing a
constraint on a source line that gives no hint it is special. It would also
split visibility across two files, when the keyword audit renamed `pub` to
`export` for exactly that coherence.

Three of the four design questions were answered by things already in the tree:
what may cross is `ffi.md` §1 unchanged; who owns a returned buffer is
`khora_float_text(value, into, capacity) -> Int`, caller-provided, no shared
allocator; and the runtime needs no start at all.

**Four things the build turned up**, and the first is why the tests compile and
run a real C program rather than reading the object:

- **Windows publishes only what carries `dllexport`.** The library built, the
  header generated, the import library was written, and `lld-link` told the
  first C caller `undefined symbol: price`. Every artifact present, nothing
  reachable — 12.4's failure mode again.
- **A library is never single-threaded.** The host chooses which of its threads
  calls in and may use several, so reference counting must stay atomic whatever
  the Khora code contains. It falls out of `Entry::Library`, which is
  load-bearing rather than incidental: wrong here is a data race in a refcount.
- **No runtime start is needed.** The heap is lazy and `SINGLE_THREADED`
  defaults to the atomic answer, so a wrapper is a forwarding call and nothing
  else.
- **Two modules cannot publish one C symbol.** The namespace is flat; a linker
  would pick one silently. Refused by name.

Thirteen tests. Six in the checker — the accepted shapes, `extern` with a body
and no `export`, a `String` either way, a generic, and the advice about buffers
— and seven in the backend, ending with a C program compiled against the
generated header, linked against the library, run, and checked for Khora's
answers.

**And it made 12.8 harder**, which is worth more than the feature. `traps.md`
leans on an external supervisor restarting a process that trapped; a library
inside somebody's Python interpreter has no supervisor and its owner never
agreed to run one. Recorded in `traps.md` §6, whose third overturning condition
now names this case. The decision stands — unwinding is still the blocker — but
it rests on two arguments rather than three.

### 12.7 The compile-time budget — **measured, and it is not a crisis**

`vision.md` non-negotiable 4 calls compile speed a requirement tested from the
first working compiler, and "cold `khora build` beats `cargo build` on an
equivalent Rust program" is one of its falsifiable checks. Nobody had run it.

Cold builds of the three reference applications, each including all of `std`
and the link:

| | lines | cold build |
| --- | --- | --- |
| `core_demo` | 43 | 1,382 ms |
| `risk_analyzer` | 245 | 1,527 ms |
| `link_shortener` | 430 | 1,723 ms |

**The shape matters more than the numbers.** About 1.3 seconds is fixed —
`std`, code generation, the link — and 387 extra lines cost about 340 ms. That
is a fixed-cost-dominated profile, which is what says whole-program
monomorphization is not yet superlinear at this size. It would be the first
thing to look at if that line ever bent.

Two honest caveats. These are a **debug** compiler; a release build of `khora`
would change them substantially and the comparison against `cargo` is not fair
until it is made. And the corpus is small — the number worth defending is the
one taken when there is a program big enough to strain it.

Not a crisis, so not a project. Recorded so the next measurement has something
to be compared against, which was the point of the check.

The original entry:


Whole-program monomorphization plus LLVM is superlinear in program size, and
compile speed is the headline feature of the language Khora is compared to.
Nobody has measured it. The corpus is still small enough that a baseline is
cheap to take and expensive to reconstruct later — this entry is a measurement
and a number to defend, not a project.

### 12.8 What a trap does to a process — **argued, and contained where it can be**

`docs/design/traps.md`. The argument this entry said had not been had, had.

**A trap ends the process, and that stays true.** Not because containment is
wrong — a server wants it, and phase 11 already built the boundary it would use
— but because the mechanism it needs is phase-sized and taxes every program
that never traps.

**The decisive argument is mechanical, not philosophical.** Containment means
unwinding, and Khora deliberately has no unwinder: `backend/types.rs` says "no
landing pads, no personality routine: a raise is a return with a tag". Perceus
is what makes removing that expensive — every live value between the trap and
the fiber boundary holds a reference count, so ending a fiber without running
the decrements leaks everything it touched. On a server that is memory growth
proportional to the rate of the bug with no allocation site to blame, which is
the worst possible shape for a production problem. And the unwinding would have
to cross a `corosensei` stack switch, which is the part with no recipe.

Of the three cheaper answers, two fail and one is already deployed: leaking on
cancel turns a trap into a denial-of-service primitive an attacker can drive;
region-backed allocation would sidestep the whole problem and is the
interesting long-term answer, but allocation is not arena-backed and `Shared`
outlives its scope by design; and an external supervisor — a container runtime,
systemd, a Workers isolate — needs no language change and is what operators
actually run. Its real cost is that in-flight requests on that process are lost
and not just the bad one, which is the honest weakness of this decision.

**What the decision obliges.** A trap that cannot be contained must be
maximally diagnosable. 12.4 gave it the line and its callers; this entry adds
the fiber:

    khora: Int addition overflowed on fiber 4102

Empty on the root, where a number would be noise. On a machine running a
thousand at once, that clause is what lets a crash be matched against a request
log instead of guessed at.

And `docs/positioning.md` promises no fault isolation, which this decision means
it must not start. A language that says one request cannot take the others down
and then does is worse than one that never said it.

**Three things would overturn it**, written down so the decision is falsifiable
rather than permanent: a real service showing traps frequent enough that
restart is an availability problem; region-backed allocation landing for other
reasons; or a target with no supervisor to restart anything.

**And the third one arrived**, which is what falsifiable was for. 12.6 put a
Khora library inside somebody else's process — a Python interpreter, a Node
runtime — where there is no supervisor and its owner never agreed to run one.
Working out what containment would cost *there* changed the answer: an exported
function takes scalars and `Ptr`, returns scalars, cannot raise and cannot hold
a capability, so it can reach no effect and every allocation it makes is
reachable only from its own stack. The escape argument that fails for a fiber
holds here by construction, and §4's second answer — the one rejected as
unavailable — is available at exactly this boundary.

So it is built: a per-call allocation registry, a `setjmp` landing point in
twelve lines of C, opt-in per process, 2.6% on the allocation path of programs
that never use it. `docs/design/c-export.md` §8. **The decision is unchanged
everywhere else**, and the reason is now sharper than the one first written
down. `khora_shared_update` holds the cell's mutex *across the change
function* — it must, or a read-modify-write is not atomic against other fibers
— so a trap inside one, contained by a non-local exit, skips the guard and
leaves the mutex locked with no owner. Every fiber that later touches that cell
blocks forever. **A hung server is worse than a crashed one**: a crash is loud
and a supervisor ends it, a deadlock is silent and survives any health check
that only pings a socket.

`traps.md` §4 also had an argument wrong and now says so. It rejected
leak-on-cancel because an attacker could drive the leak — comparing leaking
against nothing, when the alternative is the process ending. An attacker who
can trigger a trap today gets a total outage; leak-containment would give them
gradual memory growth. That trade favors the defender, and the mutex is the
real objection rather than the leak.

Which makes the falsifiable list four items instead of three: a transactional
`Shared::update`, computing against a copy and swapping under a lock that
never spans user code, would leave a trapped fiber holding nothing and put
fiber containment back on the table.

### 12.9 Supply chain — **the SBOM, not the signature**

`khora sbom` writes CycloneDX 1.5 JSON. `khora-pkg/src/sbom.rs`.

Almost nothing new is computed. `khora.lock` already records every resolved
package, the immutable revision it came from, the SHA-256 of its visible files
and what each depends on — which is most of a bill of materials already. This
renders it in the shape scanners read.

Three decisions worth keeping:

**No timestamp.** §6.1 asks for bit-for-bit reproducible builds, and a clock in
a generated artifact is the ordinary way to lose that: the same input would
produce two documents and nothing downstream could tell a real change from time
passing. CycloneDX makes `metadata.timestamp` optional, so it is omitted and the
document is a pure function of the manifest and the lockfile. Components are
sorted by name for the same reason — a resolver may reorder without anything
having changed. The cost, named rather than hidden: a consumer that wants to
know when a document was produced has to learn it from where the file came from.

**Rendered from the resolution, not from a lockfile read off disk.** Those
differ exactly when the lockfile is stale, which is the case an audit most wants
not to be misled about. `--locked` refuses the difference rather than absorbing
it.

**A path dependency says it is unpinned**, in a property, because there is no
immutable thing to hash and a component with no checksum otherwise reads as an
omission.

**Not signing.** It needs a decision about keys that this does not make. An
unsigned SBOM is still what a scanner reads; a signature is what makes it
*evidence*, and inventing a key story to have one sooner would be worse than
saying so.

### And the thing signing would have been standing in for — **builds are
reproducible now, and were not**

`docs/project.md` §6.1 asks for bit-for-bit reproducible builds. Nothing had
checked, and they were not: two runs of `khora build` over an unchanged
`risk_analyzer` produced different objects, differing in 112 lines of IR.

**Rust's `HashSet` was the whole of it.** Every one is seeded with a
per-process random value, and `khora-perceus` iterated one to decide which
locals a `match` arm releases and in what order — so the release sequence came
out differently each run. `Live` is a `BTreeSet` now, keyed on a `LocalId`
that is a `u32` in declaration order, which makes the order the source's own
and costs nothing anybody has to think about.

    risk_analyzer: reproducible
    link_shortener: reproducible
    core_demo: reproducible

**The linker needed telling too**, and half-listened. A PE header carries a
`TimeDateStamp` that is the clock unless `/Brepro` replaces it with a content
hash, which is now passed. That is sufficient *without* debug information and
not with it: relinking one unchanged object twice gives identical bytes with
`KHORA_DEBUG=0` and different bytes otherwise, `/Brepro` or not, and what
varies is inside lld-link's PDB emission. Measured rather than assumed. So the
honest statement is **`KHORA_DEBUG=0 khora build` is bit-for-bit reproducible
on Windows**, and the debug-information case is a known limit rather than a
claim quietly weakened.

**This is most of what signing was for.** A build anybody can repeat byte for
byte is verifiable by repeating it, which is a stronger claim than a signature
over an artifact nobody can reproduce — the signature says who built it, the
reproduction says what it is. So the remaining work is smaller than it looked:
emit a canonical provenance document and let existing tooling — cosign,
minisign — sign it, rather than putting key management inside a language
toolchain that has no business holding keys.

Two tests, and the second is the one that could see the bug: within one process
every `HashSet` shares a seed, so a cross-process check through the `khora`
binary is the only way to vary it.

Eleven tests: seven on the document's shape, four running the binary — the
empty case produces a document rather than nothing, two runs agree byte for
byte, and a directory with no `khora.toml` is refused by name.

### A feature gate that only the front-end build could catch

Found while wiring the command up, and worth its own note because the thing it
broke is the thing the gate exists for. 12.4 added `mod debug;` without
`#[cfg(feature = "llvm")]`, so `cargo build` with no features failed on
inkwell. Every check in `scripts/baseline.sh` passes `--features llvm`; CI's
`check` job is the only thing that builds without it, and this would have gone
to CI green from here.

Moving the gate then broke the other way: `toolchain.rs` is unconditional and
needs `debug_info_wanted()` to decide whether to pass `-g`. An environment
variable does not belong behind an LLVM feature, so it lives in `toolchain`
now, with a comment saying why it is not where it looks like it should be.

### 11H — the reactor could not be woken, and that was the twelve times

`bench/service`, one machine, one sitting, 48 reused connections:

| | req/s |
| --- | --- |
| threads | 782,149 |
| scheduler, after this entry | 429,000 |
| scheduler, before it | 59,965 |

**One `poll` that could not be interrupted was the whole of it.** The reactor
waited on the set of sockets it had been given, and a socket registered a
microsecond later was not in that set — so a fiber that had just parked waited
for the timeout rather than for its data. At a millisecond that is not a
latency, it is a ceiling: 48 connections divided by a millisecond is about the
number of requests a second that were coming out.

The fix is a loopback pair the reactor also watches. `register` writes a byte
to it, `poll` returns at once, and the next round includes the new socket. That
also lets the timeout go from one millisecond to fifty, because it is now a
backstop rather than the mechanism.

**Claiming `polling` before reading the watch list is the correctness
argument** for nudging only when somebody is waiting. A registration that sees
it false knows the reactor is not in a `poll`, so the entry it just pushed will
be read when the next one starts. A registration that sees it true may not be
in this round's list, so it nudges. Reading the list first would leave a window
where a registration is neither visible nor able to announce itself, and that
fiber waits out the timeout.

### The trail

Kept because the rejections are worth as much as the fix, and because a single
benchmark number with several changes folded into it says nothing.

| | change | req/s |
| --- | --- | --- |
| — | scheduler, as 11G left it | 57,467 |
| E1 | `BUDGET` 128 → 4,000,000,000, so nothing is preempted | 59,197 |
| E2 | reactor spins instead of sleeping — diagnostic only | 613,571 |
| E3 | wakeable reactor, 50 ms backstop | 422,346 |
| E4 | nudge only while `polling`, claimed before the list is read | 415,708 |
| E5 | one `recv` retry before parking | 428,874 |
| — | E4, measured again at the end | 440,012 / 418,247 |

E2 is not a candidate implementation: it is a core at a hundred per cent to
prove where the time went. E1 and E5 were reverted.

### What did not work, and one of them was my own first answer

**Preemption is not the cost, though it looks like it.** The counters said
587,130 of 747,963 resumes ended on the safepoint budget running out — 78%,
about twice per request — which is a striking number and the obvious suspect.
Raising `BUDGET` from 128 to four billion moved throughput from 57,467 to
59,197, which is nothing. A preempted fiber goes back on its own worker's queue
and is picked up again immediately; it never touches the reactor, the parked
map or another thread. **A large counter is not a large cost**, and the only
way to tell is to turn the thing off.

**One retry before parking does not help.** Registered, then read again before
suspending, on the theory that a keep-alive connection is read the moment its
response is written and the data is nearly there: 428,874 against 415,708,
inside the eight per cent this repository calls noise. The data is genuinely
not there a microsecond later. Deleted rather than kept on the grounds that it
might help somewhere else.

### 11I — the worker that will run the fiber is the one that notices its socket

`bench/service`, one sitting: **513,500 against 816,963 on threads, 63%**, from
429,000 and 55%.

An idle worker now waits on the backend instead of on the condvar, and wakes
what it finds. Readiness discovered that way is discovered by the thread that
is about to run the fiber, which is one operating-system handoff shorter than
being told about it — `scheduler.md` §10a's argument, which is that a socket
becoming ready and a task being injected are the same kind of event and should
end the same wait.

Three things make it work and each is load-bearing:

  - **Exactly one worker waits on the backend**, held by a token. Every idle
    worker in `epoll_wait` is a herd; on a completion port it would be right,
    which is why who may block stays a backend's business.
  - **`inject` nudges the reactor**, because a worker waiting in `poll` cannot
    hear a condvar, and the worker best placed to run an injected task would
    otherwise be the last to know.
  - **The reactor thread stays**, as a backstop. A pool that never goes idle
    would otherwise never poll, and correctness must not depend on a lull.

A ten-millisecond slice rather than one: throughput is the same to within
noise, and an idle worker wakes a hundredth as often. The nudge is what makes
the longer slice safe.

### What is left, in the order worth trying

The gap is now 1.8× rather than 12×, and spinning the reactor instead of
sleeping gives 613,571 — so roughly half of what remains is still the wake
path and the rest is elsewhere.

  - ~~Let workers poll the reactor themselves.~~ Done in 11I, above.
  - **Carry the fiber's state in the `Watch`** rather than looking it up in the
    `live` map on every readiness. One global `HashMap` lock per wake, for
    something the registration already had in its hand. **A wake token may
    carry the state and must never carry the `Task`** — enough to mark a fiber
    runnable, not the thing that gets resumed. Only the scheduler path owns and
    moves a runnable `Task`, and a token holding one would put a second owner
    on the far side of the reactor, which is exactly what `Audit::in_hand`
    exists to catch.
  - **Batch the wake.** A `poll` that finds thirty ready sockets currently
    takes the shared queue thirty times and notifies thirty times.
  - **Then epoll, kqueue and IOCP.** The row above this one in the phase table
    has been waiting for a measurement to justify it and now has one — but
    after the three items above, because each of them is cheaper and none of
    them is made unnecessary by a better `poll`. Not io_uring: nothing yet
    says it is needed.

`docs/design/scheduler.md` §10a is where that goes, written before it is built:
the shape to move toward, the invariants a new I/O architecture may not bend to
get there, who is allowed to block in the backend, and the acceptance criterion
— seventy to eighty-five per cent of the thread figure, which E2 showed is
reachable.

**And the measurement to take first.** The remaining gap is 429,000 against
613,571 spinning, and nothing says which part of the wake path that is. Sample
the stages, report percentiles, then choose. 11H is the argument: the counter
that looked most damning was the one that cost nothing.

## Phase 13 — What stands between here and a release

Phases 1 to 12 answered "does the language work". This one answers "can a
stranger use it", which is a different question and mostly not a language
question at all. The list is the repository owner's, kept in their numbering so
that 13.7 means item 7 and nothing has to be translated in conversation.

**Two things make this phase unlike the ones above it.** Half of it is
*finishing* work whose hard part is already decided and written down — those
entries point at the section that owns the detail rather than restating it. The
other half is work phases 1 to 12 never touched at all: governance, a license,
an install story, documentation for somebody who was not here. Nothing in the
tree so far has any opinion about those, which is itself the finding.

### Where each item stands

| | | Today |
| --- | --- | --- |
| 13.1 | Scheduler and I/O architecture | **Half.** 11I and 11J landed; the next three steps and the acceptance criterion are written in "What is left, in the order worth trying" above and `scheduler.md` §10a. Threads are still the default — making the scheduler one is a decision, not a flag flip |
| 13.2 | Concurrency under real load | **Covered, and it found one.** Eight tests in `tests/load.rs` hold the claims `std/core.kh` had only asserted in prose: a bounded nursery bounds, a full channel stops its sender, overload is latency rather than loss, a closed channel drains, a service recovers, and a server serving four answers twenty-four at once. The listening backlog was **16** against a concurrency bound of 256 — the backlog *is* the overload buffer, and it is 511 now |
| 13.3 | DB cancellation safety | **Done.** `transaction` registers the rollback with a region of its own before the body runs, so it fires on every way out — and the body carries a `raises` row, without which no cancellation could reach it. Finalizers are shielded from the cancellation running them. Proved against a real server: the canceled insert is gone, the committed one is there |
| 13.4 | Trace propagation | **Designed, not built — but a span now closes.** `observability.md` §Propagation says a span's parent must survive spawn, steal, suspension, wake and cancellation, and that the fiber carries it; the fiber does not carry it yet. What 13.3's region work made possible was the smaller half: `around` and `around_result` register the finish before the body runs, so a span closes on a raise and on a cancellation instead of being left open and read as still running |
| 13.5 | `Decimal` | **Done.** `0.01d` is built — the language's only literal suffix, desugared to `Decimal::of_parts` during lowering — with the scale-alignment and overflow tests 13.5 asked for. `docs/design/numbers.md` |
| 13.6 | Runtime soundness audit | **Done, with one gap the tool cannot close.** Three defects found and fixed, one reachable; the FFI boundary and the atomicity decision are enforced by tests; ThreadSanitizer is clean over thirty-eight tests in six modules (`sh scripts/tsan.sh`). It cannot see through a stack switch, so the scheduler is unsanitized — `docs/design/soundness.md` |
| 13.7 | Deployable cross-compilation | **One target of several.** `targets.md` steps 2 and 3 are done for wasm; aarch64 and musl need a sysroot, and step 4 — fetching a runtime — is untouched |
| 13.8 | WebAssembly product path | **A module exists and runs.** 1.9 MB, hand-built runtime, no deployment example, no host integration |
| 13.9 | Debugging ergonomics | **Half.** 12.4 gives line tables and named locals; following a pointer into an object needs `KhoraHeader` and every ADT described in DWARF |
| 13.10 | Build profiles | **Done.** `debug` and `release`, `khora build --release` or `KHORA_PROFILE`. Release runs `default<O2>`, drops debug information, and is bit-for-bit reproducible **including the executable** — which is what 12.9 could only claim with a variable set by hand. Debug is unchanged, deliberately. `docs/design/profiles.md` |
| 13.11 | Public surface audit | **Done.** 390 items in `std` reviewed; 94 said nothing and now say something, held by a test. **`export` means something inside an `impl`** as of this item — a method without it is its module's — so 24 helpers that were promises by accident are private, and the refusal names the one-word fix. 241 methods gained the keyword. `docs/design/std-surface.md` |
| 13.12 | Production ecosystem | **Postgres and an HTTP client.** The driver: wire protocol, both query protocols, bound parameters, `Cell` mapping, the `Db` capability with `transaction`, and a pool — all against a real server; no SCRAM or TLS. And `HttpClient`, a capability from `Call` to `Answer`, reading all three of the ways an answer can be framed; no connection pool and no redirects. OTLP not started |
| 13.13 | Package distribution | **Publishing, consuming and discovery done.** `publish = true`, `subdir`, `khora install <url>` — see `docs/design/distribution.md`; versions as tags with minimal version selection; `khora publish` (a tag behind checks and an API diff against the previous release); the curated git index `codyspate/khora-index`, read by `khora search` and `khora install <name>` and never by a build |
| 13.14 | Installation | **Done, pending a release being cut.** `scripts/package.sh` assembles a toolchain, `.github/workflows/release.yml` builds one per platform and attaches them to a draft release somebody created — publishing is a person's decision and only publishing makes it the release `install.sh` finds — and `install.sh` / `install.ps1` are the `curl | sh`, with `--pre` for a candidate. Two channels, out of GitHub's own pre-release flag: a candidate is installable by name and skipped by a plain install. **`/releases/latest` itself is no longer asked**: it means "newest release in this repository that is not a candidate", and once the editor extension was released here too that was the extension — errata 52. The installers list `/releases` and keep the tags that name a toolchain. The compiler was already relocatable — `standard_library()` and `runtime_archive()` both probe beside the binary. The one thing not in the download is a linker, and that is the platform's. **13.25 closed the gap between the installer and the side-by-side layout**: the bootstrap toolchain stays where `install.sh` put it, on the path, and `khora toolchain install` puts every later one under `toolchains/<version>/` beside it |
| 13.15 | User documentation | **API reference generated; the rest not started.** `khora doc` writes a page per `std` module from `///` and `//!`, gated by `--check` in the baseline. Getting Started, the guide and the cookbook are the docs agent's `website/` work |
| 13.16 | Editor and tooling | **Less than half, and this row overstated it.** The language server answers diagnostics and hover. Not formatting, not completion, not navigation — none of those exist. And the VS Code extension is grammar-only: no `main`, no client, so **nothing has ever connected to the server**. Packaging an extension that speaks to it is the release blocker; Phase 14 is where the rest is planned |
| 13.17 | Diagnostics pass | **Ongoing, and it works.** Six misleading messages were found and fixed by *using* the language during phase 12, and the `discarded-result` lint by two real bugs that a message could not have caught — `expr!` is the identity on values, so a discarded `Result` looks handled. A corpus makes that systematic instead of incidental |
| 13.18 | Reference applications | **The service exists.** `ledger_service` is HTTP + PostgreSQL + a pool + transactions + tracing, verified against a real server; `risk_analyzer` and `link_shortener` alongside it. The wasm one is still missing |
| 13.19 | External alpha | **Not started**, and nothing substitutes for it |
| 13.20 | CI as a hard gate | **Most of it, and personally earned.** CI runs the suite on three platforms. The accidental-ignore half is closed: the baseline leaves a receipt naming the tree it passed for, `scripts/gate.sh` asks whether one exists for the tree as it stands, and `scripts/install-hooks.sh` puts that in a pre-push hook — a status can be dropped by the shell chain around a script and a file cannot. Required checks on the branch are a GitHub setting nobody here can commit |
| 13.21 | Release and security infrastructure | **A fifth.** 12.9 emits an SBOM and builds are reproducible, and `SECURITY.md` names a disclosure channel — GitHub private advisories, no address published. Signing, provenance and automated releases do not exist |
| 13.22 | Governance | **Licensed.** `LICENSE-MIT` and `LICENSE-APACHE`, matching what `Cargo.toml` always claimed, with the inbound-equals-outbound line in the README. A contribution guide, the language-change process and ownership rules are not written |
| 13.23 | ✅ Performance at scale | **The harness was not the ceiling; it was the number.** `bench/load.py` reported one connection's rate multiplied by the number of connections — one process per connection, each timing itself, divided by the duration it was *asked* for — so every figure this repository published was two to twelve times too high and no ladder could ever flatten. Errata 77. `bench/loadgen.rs` replaces it: a few threads driving many non-blocking connections, whose own rate stops changing when given more of the machine, and `bench/measure.py` checks all four conditions from `/docs/performance/` and prints what failed instead of a number. Measured: `std::net::http` **174,201 req/s**, p50 161us, p99 554us, peak RSS **8.4 MB** — a little under Go's `net/http` on rate, a third under Kestrel, about 4× Node, where this repository had claimed 10× Go and 6× Kestrel; and against Go's 21.8 MB, Node's 86.8, Kestrel's 240 and the JDK's 699, which is the column nobody had instrumented and the one Khora leads. Threads beat the scheduler by 23% at 32 connections, which re-establishes the `fibers.md` decision on evidence that measures what it claims. A second machine would still turn `floor`'s lower bound into a figure |
| 13.24 | Clean-machine release test | **Begun, and it found something on the first try.** `v0.1.0-rc.1` installs from the published release, verifies its checksum, unpacks, finds its own `std/`, and compiles and runs a program. Two defects came out of the attempt: `install.ps1` reported "no stable release yet" as a page of PowerShell exception text, because `Invoke-RestMethod` throws on the 404 that a candidates-only repository returns; and **the first program written on Windows did not parse**, because every editor there writes a byte order mark and the lexer had no rule for it (errata 49). Still to do on a machine with no toolchain at all: the linker check, which this one cannot answer |
| 13.25 | A toolchain that manages itself | **Done.** `khora toolchain install`, `khora toolchain default`, `khora toolchain remove` and `khora update`. `curl \| sh` is now only the bootstrap: it puts one `khora` on the path and everything after that is `khora`'s own job, so there is no `khoraup` to learn about. Downloads are verified against the checksum published beside them, in-process rather than through a `sha256sum` that may not be there. `curl`, `wget` and `tar` are shelled out to, following `khora-pkg`'s decision about `git`, rather than linking an HTTP client, a TLS stack, gzip and zip into a compiler that needs none of them |

### The three that are bigger than one line makes them look

**13.6, the soundness audit.** `khora-rt` has stackful coroutines, work
stealing, fiber migration between threads, thread-locals read across stack
switches, `Send` boundaries around `Task`, an FFI surface, a `longjmp`, and now
an allocation registry. Phase 11 found three bugs in that neighborhood by
running into them — a cached TLS address, a counter underflow, a livelock — and
the honest reading is that an inventory would find more. This is the item most
likely to change the shape of the release rather than just add to it.

**13.10, build profiles, is entangled with two decisions already taken.**
Debug info is on by default because there is no release mode to hang it off;
the reproducible build is the one with it *off*. Whatever profiles turn out to
be, they have to answer both, and 12.4's and 12.9's entries are the constraints.

*Answered.* The profile owns the debug-information decision and `release` turns
it off, which is what makes the shipped artifact the reproducible one rather
than a build somebody remembered to configure. `KHORA_DEBUG` survives as an
override in both directions, so a profiling build needs no third profile.
`docs/design/profiles.md`.

**13.1's last clause is a decision, not a step.** Threads are the default
deliberately — `fiber.rs` says so in its first paragraph — because the
scheduler was slower and less proven. Making it the default is the moment that
stops being true, and it should be taken against the acceptance criterion in
`scheduler.md` §10a rather than by flipping a boolean.

### One thing the list is missing, and it is a language question

**A cycle leaks, and the thing that breaks one does not exist.**

`docs/design/memory.md` §4 settles the policy and settles it well: a tracing
collector is ruled out by non-negotiable 5, so a cycle leaks and *a weak
reference is what breaks it*. It then says weak references "do not exist yet",
and that they are wanted "the first time somebody writes a parent pointer".

Phase 6.1 shipped mutable fields, so `a.next = b; b.next = a` compiles today.
The escape hatch the design names has still not been built, and there is no
diagnostic — nothing in `khora-lint` or `khora-types` mentions a cycle. A
parent pointer, a doubly-linked list, a back-reference from a child to the
cache holding it: each is an ordinary thing to write, each leaks, and nothing
says so.

That matters for a *release* specifically, because §4 anticipates the audience
it will surprise:

> A Swift developer reads this immediately; a Rust developer knows
> `Rc`/`Weak`; a TypeScript or Go developer has never had to think about it and
> will need the diagnostic to be good.

The diagnostic does not exist. The failure is quiet by construction — nothing
is freed early and nothing is read after free, the memory is simply never
returned — which is the right failure to have and the hardest kind for somebody
to attribute to their own code.

**Three ways to close it, smallest first**, and this is a language-surface
question so it is the repository owner's call rather than one to be taken here:

1. **Document it and leave it**, in 13.15's known-limitations chapter, with
   `khora_live_count` named as the way to see it. Cheapest, and it makes the
   limitation the reader's problem the first time they meet it.
2. **A lint.** A field assignment that could close a cycle is not decidable in
   general, but the common shapes — assigning into something reachable from the
   value being assigned — are worth a warning. Catches the accidental case and
   says nothing about the deliberate one.
3. **Weak references.** What §4 says the answer is. A language-surface addition
   with a real design behind it already, and the only one of the three that
   lets somebody *write* a parent pointer rather than avoid one.

**Decided: the lint now, weak references when there is evidence somebody needs
one.** Named rather than numbered — these were presented in a different order
in conversation, and a decision that depends on which list you are holding is
not a decision.

The vision asks for the diagnostic more urgently than the feature. §4 predicts
the reader who will be surprised and says the diagnostic "will need to be
good"; there is none, and non-negotiable 4 makes a silent failure the worst
kind there is. Without weak references a programmer restructures their data.
Without a warning they ship a leak and find out in production, which is the
outcome the whole document exists to prevent.

Doing the lint first also produces the evidence for whether weak references are
worth their cost — they touch Perceus, drop glue and reuse, and 11H's lesson is
that the thing which looks most damning is often the one that costs nothing.
If the lint fires often on real code, that is the argument for building them.
If it never fires, that is an answer too.

### Two places the list understates the work

**13.12 is three projects, not one item.** A production Postgres driver is the
wire protocol, SCRAM-SHA-256, TLS, prepared statements, the type mapping, and a
connection pool — and then it is a permanent maintenance commitment, because a
database driver is never finished. An OTLP exporter is protobuf plus a
transport. An HTTP client is TLS, redirects, timeouts, connection reuse. Each
is comparable in size to `std::net::http`, which took a phase.

There is a strategic question inside that sizing which the list does not ask:
**does the Khora project need to own these, or does it need somebody else to be
able to?** Owning them produces the ecosystem on day one and buys a permanent
maintenance burden for a language team that is currently one person. Not owning
them means 13.13's distribution story has to be good enough that a stranger can
publish a driver and be found — which is work the list already contains.

**Decided: a package, in this repository for now, moved out later.** Not `std`
— `ecosystem.md` settled that and nothing here reopens it. It lives in the tree
while it is being written because the point of writing it is to *use the
language hard*, which is how phase 12 found six misleading diagnostics; a
driver that lives elsewhere cannot do that job. Moving it to its own repository
is then a 13.13 exercise rather than a rewrite, and a good test of whether the
distribution story works.

**13.6 should come before 13.19 and before 13.1's last clause.** An external
alpha is for finding usability problems; it is a poor and expensive way to find
memory-safety bugs, and the people it exposes them to did not sign up for that.
Making the scheduler the default likewise multiplies the blast radius of
anything the audit would have found. The audit is not just large, it gates two
other items.

### What the list gets right that this document did not

Five of these correspond to nothing anywhere in phases 1 to 12: **13.15**
documentation, **13.19** external testing, **13.22** governance, **13.24** the
clean-machine test, and **13.14** installation as something a person does
rather than something a developer scripts. That is not an oversight to be
embarrassed about — a compiler with no users needs none of them — but it does
mean roughly a fifth of the remaining work has no design behind it yet, and
estimating the phase without saying so would be wrong.

**And the ordering has one hard edge.** 13.24 is not a task, it is the
acceptance test for 13.13 through 13.16; 13.19 is worth nothing before them and
worth a great deal immediately after.

### The order being worked in

Chosen rather than given, on two principles: **use the language before
polishing it**, because that is what has found every diagnostic bug so far; and
**audit before exposure**, because an alpha is a poor way to discover
memory-safety bugs and the people in it did not sign up for that.

1. ~~**The cycle lint**~~ — **done**, and it earned its place before it was
   finished: run against `std`, `examples` and `bench` it reported two cycles
   in `std/core.kh` that were not cycles. `self.wanted = held`, with `held` an
   `Int` from `Array::length` — a scalar is copied into a field, not pointed
   at from one, and can no more make a loop than adding two numbers can. Two
   false positives across twenty-one files, on the first real code the pass
   ever saw, which is exactly the failure the crate documentation says a lint
   cannot have. It now asks `khora-perceus::is_boxed` whether the value is
   even on the heap.

   The other thing worth keeping: the first version walked `body.exprs()`,
   which is arena order rather than program order — lowering is depth-first and
   append-only, so a block is built *after* every statement in it, and an
   assignment was examined before the `let` two lines above it. The pass missed
   the shape it exists to catch and said nothing, which is the worst way for a
   lint to be wrong. It walks structurally from the root now.
2. **13.12's Postgres package** — the largest single piece of Khora anybody has
   written, and therefore the best available test of the language. Expected to
   produce more diagnostic and ergonomic findings than any deliberate pass
   would. 13.3's cancellation safety and 13.18's service application both need
   it and follow directly.
3. **13.1 and 13.2** — the scheduler's remaining work and load hardening, which
   the service application will exercise honestly rather than synthetically.
4. **13.6** — the soundness audit, before 13.19 and before making the scheduler
   the default, both of which multiply what it would have caught.
5. **Everything else**, with 13.24 last because it is the acceptance test.

That order is a plan and not a promise; evidence from any step can reorder what
follows it.

### What comes next, and the case for each

Steps 1 to 4 of that order are done, and 5 — "everything else" — is not an
order. What is left divides three ways, and the divisions matter more than the
numbering does.

**Nothing substitutes for these, and they are a chain.** 13.14 is "there is
nothing to *download*"; 13.24 is the acceptance test; 13.19 is the alpha. No
alpha without an install story, and no install story without release artifacts.
This is most of what "releasable" means and none of it is interesting work.

**These are capability gaps somebody meets in their first week.** 13.12's
missing HTTP client, 13.2's untested behavior under overload, 13.16's editor
extension that nobody can install.

**And these are depth**: 13.9's heap layout in DWARF, 13.23's numbers at scale,
13.21's signing, 13.22's governance documents, 13.7 and 13.8's remaining
targets.

#### The next one should be the HTTP client — **done**

**Khora can serve HTTP and cannot call it.** `std::net::http` is a server —
`Router`, `Request`, `Response`, TLS, a fiber per connection — and there is no
outbound side at all. Every service calls another service: an auth check, a
payment API, a webhook, its own sibling. `docs/positioning.md` claims Khora
should be a candidate wherever a team compares Go, backend TypeScript or
application Rust, and a service language that cannot make a request is not one.

It is also the last real *capability* hole. Everything else left in this phase
is infrastructure around a language that already works.

The shape was settled by what existed. Sockets, TLS and header parsing were
already here; the client is an **effect** — `with { http: HttpClient }` — so
that it is mockable in a test, interceptable by the tracing wrapper the way
`Fs` is in `observability.md`, and covered by `[permissions] network` once that
is enforced rather than recorded. The same shape `Db` has.

**What it cost, and the one thing that surprised me.** The transport was free:
`Transport` is three closures and `over_socket`/`over_tls` already existed, so
the client dials with the same two lines the server accepts with. The parsing
was not. A *response* has three framings and the server only ever needed one —
`Content-Length`, a chunked body, or nothing at all, where the close is the
frame. The third is how HTTP/1.0 and a few proxies still answer, and a client
that did not read it would be broken against them with no error to show for it.
So `read_answer` is a second loop rather than a reuse of `read_request`, and
chunked decoding is new code. That asymmetry is worth remembering: the server
has needed one framing for a year and the client needed all three on day one.

**No connection pool**, which is the deliberate limitation. Every call carries
`Connection: close`, so the answer is framed by the close and there is no
keep-alive state, no pipelining, and no half-read connection handed back to a
pool. It costs a handshake per call — and a TLS handshake and a trust-store
load per `https` call. The fix is known and is not invented: `postgres::pool`
is a channel of connections with a fiber owning each, and nothing about it was
specific to Postgres.

#### 13.2, done before the alpha — and the case was right

13.2 is not on the critical path, and the argument for it was that an alpha
user finds it *for* you, badly. That turned out to be literally true: the first
thing the load tests found was in the tree rather than in the tests.

**The listening backlog was 16.** `bounded_nursery`'s own documentation says
overload "becomes latency instead of collapse", absorbed by "the listening
socket's backlog" — and `Router::listen` bounds itself to 256 concurrent
connections while `listen_on` asked the kernel to queue sixteen. Every number
above it was larger than it. A burst of two dozen clients does not become
latency at sixteen; it becomes a failed connect, which a client sees as the
server being down rather than slow.

It was found by a test hanging, which is the honest version of the story: the
test opened twenty-four connections before sending anything, the seventeenth
stalled, and the reason took longer to find than the fix. 511 now, on all three
platforms — nginx's default, and a number every kernel clamps to its own
maximum, so it is a request rather than a claim about the machine.

**What the eight tests pin**, all of it previously prose:

- a bounded nursery never runs more than its limit, and still runs everything;
- a full channel stops its sender — the depth never exceeds the capacity, and
  all two hundred values arrive, in order;
- a closed channel drains what was queued before it answers `None`;
- overload is latency rather than loss: three hundred units through a queue of
  eight and four workers, every one done exactly once, both bounds held;
- a service recovers — a burst, then quiet, then ordinary work, with the heap
  back to zero;
- shutdown completes what was already accepted;
- and a server bounded to four answers twenty-four simultaneous clients, with
  each answer carrying the highest number of handlers that ever ran at once.

That last one is the shape worth copying. The assertion is not "it did not
fall over" but **the number the design claims**: greater than one, so the load
really did overlap, and no greater than four, so the bound was not decoration.
A test that only checked for a crash would have passed against a server with no
bound at all.

#### The other case for doing 13.2 before the alpha

13.2 is not on the critical path, and the argument for it is that an alpha user
finds it *for* you, badly. Overload, backpressure, bounded queues, graceful
shutdown and recovery are all uncovered — 11F's soak is adversarial
*scheduling*, not adversarial *load*. One report of a service falling over is
worth more damage than an early alpha is worth in signal.

`bench/service` and a real scheduler both exist, so this is measurement and
hardening rather than invention, which makes it cheap now and expensive after
somebody has been burned.

#### And the case for 13.14 first

Only that it is the chain everything ends in, and that it is the item most
likely to reveal that something else was missing. Against it: it needs
decisions rather than work — where artifacts live, whether the toolchain ships
LLVM or expects it, what the installer is called — and three-platform CI runs
bill around two hours each.

The ordering taken here is **client, then load, then install**, on the same
principle the original order used: use the language before polishing it. An
alpha of something that cannot make an HTTP request produces feedback about the
missing HTTP request.

### The channel, and the gap that made it necessary

Not on the list, and it had to come first. `docs/design/channels.md` is the
reasoning; this is what happened.

`std::db`'s `Db` is an effect, so its handler must be safe to hand to another
fiber and may not capture anything writable. A PostgreSQL `Connection` is
writable — it buffers the bytes that arrived and were not yet a whole message —
and is also strictly serial, since two fibers writing one socket interleave
their frames. **So the capability could not be written at all.** `Shared<A>`
does not help: it requires `A: Share`, and its change function is forbidden
from failing precisely so that no lock is ever held across I/O. Three doors,
all correctly locked, and `sharing.md`'s list of open questions did not mention
this one.

The answer is a **bounded channel** in `std::core`: one fiber owns the
resource, the others send it requests, and the handler captures the channel
rather than the connection. A mutex would have been smaller and was rejected
twice over — a lock held across a network round trip is the exact hazard
`shared.rs` warns about, and 13.2 needs bounded queues and backpressure anyway,
which a channel *is*. Runtime, intrinsic, `std::core` declaration, seven
end-to-end tests including two that assert on the live-object count, because
this is the class of mistake that shows up as a slow leak rather than a wrong
answer.

**Three findings came out of building it**, and they are the reason writing a
real package was worth the time.

*A type's shareability depended on who was asking.* `Cell` holds a `Decimal`,
so answering "may two fibers hold a `Cell`" means looking inside `Decimal` —
and the looking stopped at the edge of what the *importing* file happened to
name. A file that imported `Cell` without also importing `std::decimal` was
told `Cell` could not be shared. Same type, same question, two answers, decided
by an unrelated line at the top of the file. Fixed by carrying the reachable
bodies across the import boundary, in a list of their own so the names stay out
of scope.

*A spawned fiber cannot be handed a connection.* Captures are copied — `Sync`,
not `Send`, which `sharing.md` already lists as open — so `serve` takes
connection *settings* and opens its own. That is better than the workaround it
started as: the connection's lifetime becomes exactly the serving fiber's, so
it cannot be used before the fiber starts, cannot outlive it, and cannot be
left open by a caller who forgot.

*`expr!` is the identity on values.* It marks the effect row; it does nothing
to a `Result`. So `db.execute(..)!` as a statement **silently discards the
answer** — which is how the first draft of the transaction test reported a
commit that PostgreSQL had actually aborted. The test now matches every
`Result` explicitly. A discarded `Result` should be a lint; it is not one, and
that belongs to 13.11 and 13.17.

### 13.6 — the audit, and what reading found that running had not

`docs/design/soundness.md` is the record: 179 `unsafe` blocks, 100 exported C
symbols, three `unsafe impl Send`, six thread-locals, four places a fiber
suspends from Rust. Three defects, of which one was reachable.

**A `main` program that publishes a C symbol was counting references without
atomics.** The proof of single-threadedness was "this is a `main` build and
nothing mentions `Fiber::spawn`" — and `emit_c_exports` runs for every entry
point, so a program with an `pub extern fn` hands its address to whatever it
is linked against, and a C library calls the callback it was given on whichever
thread it likes. Non-atomic counting for a function a foreign thread can enter.
There is no way to see it go wrong except as corruption long afterwards, so the
decision is now a named function, `counts_non_atomically`, with a test per way
a second thread arrives.

**Five exported functions declared no preconditions and had them.** All four of
`std::fs`'s shims, each already carrying a `SAFETY` comment discharging an
obligation that had never been given to anybody — a safe `extern "C" fn` says
there is nothing to get wrong — and `khora_array_new`, which keeps a drop
routine and calls it once per element. That last one is the same shape as the
code generator's type-key collision from the week before: a glue routine
belonging to another type, releasing values through the wrong field list.

**The enforcement is the point.** `crates/khora-rt/tests/ffi_surface.rs` reads
the runtime's own sources and fails if an export takes a pointer, or keeps a
`glue`, without being `unsafe`. Reverting the array fix makes it fail, which is
how it was checked.

What was read and found sound is written up rather than summarized here: the
`Send` claim on a suspended stack, thread-affinity, why trap containment cannot
span a migration, the reference-counting orderings, unwinding, and the line in
the blocking pool that quietly guarantees a single-threaded program has no pool
thread. Two things are recorded as still open — the policy that a fiber may not
suspend inside an `extern` call, which nothing enforces, and that no sanitizer
has been run. The second is the larger half of 13.6 and is machine time rather
than reading time.

### 13.18 — the service, and the two bugs it found

`examples/ledger_service` answers HTTP from PostgreSQL, over a pool, in
transactions, under tracing. Four routes, integer minor units, every value a
bound parameter. It works against a real server: posting an account named
`a'; drop table entries; --` stores that text and the table survives, which is
the demonstration the whole of 13.12 was for.

It exists to be the first program here that puts those pieces together, and
what it was worth is what it found on the way.

**Drop glue was keyed by the type's printed name.** `Display` leaves the module
out on purpose — `Request` reads better than `std.net.http.Request` in an error
— and this file imports `std::net::http`'s `Request` *and* `postgres::db`'s. So
they shared one drop routine, and one record's fields were released through the
other's field list. The crash named `#Tracer::none` as the drop routine of a
database request, three frames from anything related; the quiet version of the
same bug is a leak. Keyed by module and name now, arguments included,
recursively, and the same flaw is fixed in the change-shim cache. A test with
two modules exporting differently-shaped types of one name pins it, and fails
without the fix.

**A nursery handed to a function is released there.** `open_pool(crew, …)` was
the caller's last use of `crew`, so Perceus moved it — and releasing a nursery
cancels its children and waits, which is every serving fiber the pool had just
started. The pool hung before it was ever used, two rooms from the cause. The
`Pool` holds its crew now, which is the honest ownership as well as the fix:
those fibers exist for that pool, and `close` finally has something to wait on.

**One smaller thing.** `Option::Some`'s *declared* field type is the parameter
`A`, not the type an instantiation carries, so building an `Option` in the
backend from a runtime word chose its payload's layout for a type that does not
exist. Only the channel's `receive` builds one that way, so only it was
affected.

### The pool, and a lease that outlived its call

A pool is a channel holding the idle connections. Taking one is a receive,
giving it back is a send, and waiting when they are all busy is what a channel
already does -- so there is no free list, no condition variable and no count of
who has what, which are the parts a pool usually is. Backpressure comes with
it: a fifth fiber against a pool of four waits, having given its worker back,
rather than queueing work against the database.

**The first version deadlocked, and the reason is worth keeping.** `with_db`
registered the lease's return with `acquire` and required a `Scope` from its
caller. That reads as flexible and means the lease is held until the *caller's*
region ends rather than until the call returns — so four jobs against a pool of
two, all inside one `scoped`, took both connections and gave neither back. A
pool of `n` behaved like a pool of `n` uses, and the third job waited for ever.

`with_db` opens a region per lease now. The caller needs no capability, which
is also the better API: the lifetime of the lease is the call, and a reader can
see that without knowing where the enclosing `scoped` is. The test holds four
jobs against two connections and one body that raises, and asserts the pool has
both connections back at the end — the assertion that a pool losing a
connection to an error would fail.

### 13.15 — a standard-library reference that cannot drift

`khora doc` reads the `///` and `//!` comments already in the source and writes
one markdown page per module into `website/content/docs/stdlib/api`. Fifteen
pages, four thousand lines, out of prose that was already written and until now
only reachable by opening `std/`. `docs/design/documentation.md` is the
reasoning.

**`//!` for module documentation**, which is the one language-surface change
and the only one worth asking about. `///` was already the convention and
needed no decision; module-level prose was the problem. Seventeen of eighteen
`std` files opened with a `//` block explaining what the module is — the best
writing in the project — and nothing distinguished it from the note two lines
below saying which function is slow. The alternatives were publishing the first
`//` block, which cannot tell documentation from an internal note, and skipping
module prose, which leaves every page without the part a newcomer reads first.
`//!` needed no lexer change, so the whole cost was rewriting seventeen
headers, and what it buys is permanent: **`///` and `//!` are published, `//`
is not**, visible to whoever is writing the line.

**Read out of the syntax tree, because the HIR does not have the API in it.**
`collect_decl` returns early on `Decl::Impl` — an impl has no name of its own,
and recording one would give two impls for a type a spurious duplicate — so
every method in `std` is absent from `item_map`. `std/core.kh` declares nine
top-level functions and two hundred and thirty-seven methods; a reference built
on the HIR would have documented the nine. The tree also still has the comments
in it, which is the other half of why.

**Gated rather than trusted.** The output is a pure function of the input — no
timestamp, no version, no path from the machine that ran it — so regenerating
after no change produces no diff, and `khora doc --check` runs in the baseline
and fails when the checked-in pages no longer match the source. Without both
halves the gate is unusable: a generated tree that always differs from itself
fails on every commit and gets switched off within a week.

**Two things writing it found.** Documentation cannot use the build's file
list: a build reads `socket_windows.kh` and never opens `socket_linux.kh`, so
the published page for `std::net::socket` would have been whichever platform
generated it, and `--check` would fail in CI for a reason nobody could see.
Documentation reads all three and merges them, keeping every distinct `//!`
block — each one describes its own platform, and publishing the first as though
it were the module's would have been Linux's notes on a Windows reader's page.
The five platform files were rewritten so the merged pages read as one document
with `# On Linux` / `# On macOS` / `# On Windows` sections, which also fixed a
stale reference to a `socket_posix.kh` that does not exist.

**Compiled examples are the next slice and were deliberately not done here.**
A ` ```khora ` block in a doc comment is prose today, so an example can be
wrong and nothing notices — which is the one remaining way this reference can
lie to somebody. Cross-links are the slice after that.

### 13.12 — bound parameters, which was the driver's one unacceptable gap

The driver spoke the **simple query** protocol: one string in, rows out. Every
value a caller wanted to send had to be concatenated into that string, and a
driver that requires concatenation into SQL is a driver that ships the oldest
hole there is. That was written down as the next slice, and it was.

`ask(c, sql, values)` speaks the **extended** protocol — Parse, Bind, Describe,
Execute, Sync — with parameters as `$1`, `$2`, numbered from one. The SQL and
the data travel in different messages, so there is no string for a quote mark
to escape out of. It is one write and one read, the same round trips as `run`.

Four decisions inside it worth keeping:

- **The values are `List<Cell>`,** which is the same type rows come back as.
  What comes out can go back in, and there was no reason to invent a second
  vocabulary for the same five shapes.
- **Text format both ways.** Binary would be fewer bytes and a second encoding
  to get wrong per type. The server parses these exactly as it parses a
  literal, so `Number` reaching an `int4` and `Text` reaching a `date` both
  work, and the server says so when they do not.
- **Zero parameter type OIDs**, which asks the server to infer every type from
  where the parameter appears. Naming types the caller guessed at would turn a
  server-side coercion into a client-side error.
- **The unnamed statement**, thrown away each time. A named one would save a
  parse and would also mean tracking what this connection has prepared and
  invalidating it when the schema changes — a cache, not a slice of protocol.

`run` stays, for statements with no parameters, and the documentation is blunt
about which to reach for. The only defense a library can offer against
interpolation is to make the safe call the shorter one, and it now is.

Tested twice: nine assertions on the bytes, every expected value written out by
hand rather than computed (a test that computes what it expects the same way
the code does agrees with the code and not with PostgreSQL), and ten against a
real PostgreSQL 18.6 — including `'; --` as a value, `''` and NULL giving
different answers to `is null`, `$1` used twice, and a rejected statement
leaving the connection usable.

`packages/postgres/README.md` now exists, because the package is installable
and a package somebody can install is a package somebody lands on.

**Two things found by writing it.** The four hand-written `Vector`-to-`List`
copies in `conn.kh`, under a comment explaining that they could not be one
generic function — they could; nobody had tried. That is the wrong kind of
wrong: a note that documents a limitation which was never tested reads as
authority and stops the next person looking. And `khora fmt` **dedents a
wrapped `let` initializer to the same column as the `let`**, so a continuation
line reads as a new statement. Not fixed here; it belongs to 13.16 and it is
the kind of thing that has to be right before anybody else's code goes through
the formatter.

### 13.13 — publishing, done while the Postgres package needed it

Reached early because the Postgres package made it concrete: a driver nobody
can install is not a deliverable, and the question "how would somebody actually
get this" turned out to have an answer the resolver could not express.
`docs/design/distribution.md` is the reasoning; three things landed.

**`publish = true`, defaulting to no.** A package declares that it is offered
for other people to depend on, and a git dependency on one that has not
declared it is refused. The default is the opposite of Cargo's, for the
opposite reason: publishing to a registry is an act somebody performs, so
opting out is right there, but publishing here is *passive* — pushing a
repository makes it fetchable — so the active choice is the one that should be
written down. This repository is the argument by itself: a compiler, `std`,
three examples, four benchmarks and one library. It is an intent marker and not
a permission, and the documentation says so; what it prevents is depending on
somebody's application by accident.

**`subdir`, which was a gap and not an enhancement.** A git URL names a
repository, and a repository is not a package. `packages/postgres` sits beside
the compiler, so the resolver read the wrong `khora.toml` and the package was
*unreachable* — no spelling of a dependency entry could have reached it. The
lockfile records the subdirectory in the existing `path` field, because two
packages from one repository at one revision differ only by it.

**`khora install <url>`.** A convenience over hand-editing, fetching before it
writes so a bad URL leaves the manifest alone. It exists because three things
are easy to get wrong by hand: the package's real name (guessing it from a URL
is right often enough to be a trap), whether it is offered at all, and whether
`subdir` is needed. With no URL it locks what is already declared. A bare name
is refused with a message about there being no registry, rather than resolved
through a table of well-known names — which would be a registry without any of
the parts that make one trustworthy.

What was deliberately left out here was **discovery**: there could be no
`khora search` until something held a list. It exists now (0.5): versions are
tags solved by minimal version selection, and the list is a curated git index,
`codyspate/khora-index`, which `khora search` and `khora install <name>` read
and no build does, so the bare-name refusal above is gone; `khora publish`
makes the tag behind an API diff against the previous release.

## Phase 14 — From usable to delightful

Phase 13 answers "can a stranger use it". This one answers "would they want
to", which is a different question and the one that decides whether anybody
stays after the first afternoon.

**Two halves that look unrelated and are not.** The editor experience and
workspace support are both downstream of the same thing: an index the compiler
already builds and does not publish. Salsa resolves every name, knows every
type, and knows which modules a package reaches — and none of it leaves the
process. Go-to-definition, completion, rename, "which members did this change
affect" and a sound build cache are all the same query asked five ways.

**Nothing here blocks a release.** 13.16 is the part that does — an extension
somebody can install — and it stays in Phase 13. This is what turns a language
that works into one people reach for, and it is deliberately listed *after* the
alpha, because an alpha is the cheapest way to learn which of these actually
matter.

**Decision A7 already committed to this and the commitment has not been kept.**
"Developer experience is a product requirement. Diagnostic quality, compile
speed and LSP latency are tested from Phase 2, not polished in Phase 6. The
thesis is *beats Rust's DX*." Two of those three have been held to honestly —
`khora-diagnostics` snapshots every message, and 12.7 measured the compile-time
budget. The third has not been tested at all, because there has never been a
client to measure a response to. A7's stated comparison is rust-analyzer, and
the gap between rust-analyzer and hover-only is this phase.

### 14.3's index, which did not need building

The row above asked for "a position → resolution map and a declaration site per
resolution", and called it the index the rest of the list needs. Building it was
the first thing tried and it was the wrong thing.

**Both halves already existed.** `khora_hir::resolve_path` answers a path, and
it has since name resolution landed. And rowan keeps every byte of the source,
so "what is under this offset" is `token_at_offset` and a walk up to the nearest
`PATH` — a tree lookup rather than something recorded during lowering. The whole
feature is eighty lines that join two things nothing had asked to be joined.

That matters for what comes next. 14.4 and 14.8 were sized on the assumption
that an index had to be built first; they need the same two calls, plus a way to
walk every file for 14.8's find-all-references. What is genuinely missing is
narrower than the list implies:

  - **Locals.** `x` in `let x = 1; x + 1` resolves in a body, not a module, so
    `resolve_path` does not see it. `Body` records what is needed. Skipped on
    purpose: it is the case where the answer is already on the screen, and 14.8
    wants the same information for rename — so it is a gap to fill once.
  - **Impl members.** `Show::show` lands on `trait Show`, because
    `khora_hir::collect_decl` returns early on `Decl::Impl` and no method has a
    range. This is the same absence that made `khora-doc` read the syntax tree
    instead of the HIR, and it is now two features asking for the same fix.

### Where the editor actually stands, which is behind where the list said

The 13.16 row claimed the language server "does diagnostics, formatting,
completion, hover and navigation". Two of those are true. The server handles
`textDocument/didOpen`, `didChange`, `didClose`, `hover` and
`publishDiagnostics`, and nothing else — no formatting, no completion, no
definitions, no references, no symbols, no semantic tokens.

**And the extension has never connected to it.** `editors/vscode/package.json`
contributes `languages` and `grammars` and has no `main`, no
`activationEvents` and no client. So `khora lsp` starts a server that no editor
has ever spoken to: the diagnostics and hover that do exist are unreachable
from the only editor the repository ships support for. That is the first thing
to fix and it is an afternoon.

| # | Item | Why it is here |
| --- | --- | --- |
| 14.1 | ✅ **The extension speaks to the server** | Done. A hundred lines of JavaScript, and `khora-cli/tests/lsp.rs` now covers the path an editor actually takes — `khora lsp` as a subprocess over framed pipes, which no test reached before |
| 14.2 | ✅ **Format on save** | Done, `textDocument/formatting` only — range formatting has no caller and `khora-fmt` formats whole files. One edit over the document rather than a fake minimal diff, and a file that does not parse comes back untouched |
| 14.3 | ✅ **Go to definition** | Done, paths and locals. **The index this row asked for turned out not to be needed** — see below |
| 14.4 | ✅ **Completion** | All four, and the workspace besides: after `.` the receiver's methods, after `Type::` that type's own and its constructors, inside an import list the module's exports, inside a `with { .. }` a whole handler for an effect — every operation, each with a closure of the right arity, labeled the way the outstanding requirement asked — and otherwise what is in scope plus every public name in the workspace, with the `import` that brings it in. The lesson worth keeping is in the module: completion runs on code that does not parse, and the trigger character lands in an `ERROR` node rather than in the path it belongs to — so all of it reads the *token stream* backwards rather than the node tree. `with {` is the sharpest case of it, since the node that would say what the brace belongs to is exactly the node that does not exist yet |
| 14.5 | ✅ **Semantic tokens** | Done. Locals, parameters, fields, methods, constructors, and every path segment classified by what it resolves to — the things a regex cannot decide. Deliberately *not* keywords or literals: the TextMate grammar already gets those right and a second opinion is only a chance to disagree. Whole-document only; range and delta are optimizations nothing has measured a need for |
| 14.6 | ✅ **Inlay hints for rows** | Done, and it did pay twice over. `BodyTypes::call_rows` publishes what each call site asked for — the fact the checker computed for row subtraction and then dropped. The hints read it; 14.27's sharper `unused-capability` and capability-aware completion can now read the same thing rather than deriving it again |
| 14.7 | ✅ **Quick fixes** | Done for four whose message names one exact edit: `export` → `pub`, a module-level `let` → `const`, a discarded `Result` → `let _ =`, and a missing `with`/`raises` entry → the clause on the enclosing signature. **Deliberately not** `Add the bound, as `T: Ord`` or `unused-capability`: an action is applied by somebody who read four words of the message, so one that guesses is worse than none. The fourth is the only one that edits somewhere other than the squiggle — see below for why it is allowed to |
| 14.8 | ✅ **References, rename, symbols** | References, document outline and `Ctrl+T` are done. **Rename covers locals and refuses a declaration with a reason** — two specific things are missing and both are named in `khora-lsp/src/references.rs`: an item's *name* has no range (`Item::range` is the whole declaration), and `import m::{foo as bar}` needs the `foo` renamed and the `bar` left alone. A rename that misses one occurrence breaks a build silently in a file nobody was looking at, so it waits for those two rather than guessing |
| 14.9 | ✅ **Signature help and run lenses** | Done. Signature help finds the *unmatched* paren, so a nested call reports the outer one, and shows parameter **names** — `Signature` carries only types, so the names come from the callee's lowered body. The lens carries the test name and directory; running it is the extension's job, because a language server cannot run anything and should not |
| 14.10 | **Cancellation and debounce** | The server is one thread, one message at a time, with no cancellation — fine for hover on a small file and not for completion on a keystroke. Decision A3 chose Salsa for `docs/project.md` §6.5's sub-15 ms responses and said the incrementality "is not a bolt-on"; the measurement it was chosen for has still never been taken, because nothing has ever sent the server a request in anger |
| 14.11 | **Beyond VS Code** | **Mostly done, and mostly not code.** `editors/README.md` covers Helix, Neovim, Emacs and Sublime; Helix and Neovim have real config files. Only the VS Code one has been run. Zed is the exception and needs an extension compiled to WebAssembly, which is code with a build |
| 14.12 | **Published, not built by hand** | **Half done: there is a release, and it is not the marketplace.** `.github/workflows/extension.yml` packages the `.vsix` on a `vscode-v*` tag and publishes it on a release of its own, so installation is a download and one `code --install-extension` rather than a checkout and a build. Separate from `release.yml` deliberately: the extension has no compiler in it, versions in its own `package.json`, and changes for its own reasons — rustup and rust-analyzer split the same way. Still open: the marketplace and OpenVSX, which need publisher credentials, and an extension that finds or fetches a *matching* server rather than trusting whatever `khora` is on `PATH`. Along the way, `install.ps1` — the hand-rolled packager this row was written about — was found to omit `src/extension.js` and `node_modules` entirely, so every `.vsix` it ever produced installed cleanly and had no language client in it. It now shells out to `vsce` and verifies the archive; the workflow verifies the same two things, because the failure is invisible from the outside |

#### Inlay hints for rows, which is the one worth building for its own sake

Every other language's inlay hints show inferred *types*, because that is the
only thing their checker infers that the source does not say. Khora infers two
more things and they are the ones a reader actually wants:

```khora
let answer = charge(account, amount);      // with { db: Db, clock: Clock }  raises DbError
```

The `with` and `raises` rows of a call are computed at every call site — the
checker has to, to do the row subtraction — and then dropped. `khora-lint`'s
`unused_capabilities` note already says the same fact is wanted for a second
consumer and describes where to publish it: `BodyTypes` needs a per-call-site
record of the labels the callee required, and `lambda_captures` is the shape to
copy.

That single change pays three times: a sharper `unused-capability` lint, inlay
hints, and capability-aware completion. **It is the highest-leverage item in
this phase** and it is a day's work in one crate.

#### Completion that knows what a row wants

```khora
with { db: <cursor> } { .. }
```

There is exactly one correct answer set here — the handlers in scope whose type
satisfies `Db` — and the checker can compute it. No other language's completion
has this shape because no other language's dependencies are in the type. The
same applies to `handler for <cursor>` and to the `raises` clause.

Worth saying plainly: this is the feature that would make somebody who tried
Khora for an afternoon tell somebody else about it.

#### Quick fixes, because the messages were already written for them

The diagnostics in this repository name the fix rather than the fault, and that
was a deliberate choice long before anybody thought about code actions:

- ``a binding at module level is a `const`, not a `let` ``
- ``` `export` is spelled `pub` ```
- ``` `Map::rehash` is not exported … Write `export fn rehash` there ```
- ``this call can leave the function, but the function has no `raises` clause``
- ``this produces a `Result` and nothing looks at it … write `let _ =` ``

Each of those is one edit away from being a lightbulb. The rename one is the
clearest: it already recovers and reports one error per declaration, so
"fix all in file" is well defined.

The fourth one landed later and is worth separating out, because it breaks the
shape the other three share: the edit is not where the diagnostic is.

``` `load` needs `db: Db`, which this function does not require ``` is reported
on the call, and the change belongs on the signature above it — appended to a
`with` row that may or may not exist yet, in a function the message does not
name. That is more than a text substitution, so the rule it has to pass is the
same one that keeps `T: Ord` out: is there anything to choose? There is not.
The label and the type are printed in full, exactly one function encloses the
call, and a row is a set, so where in it the entry lands changes nothing.

The half that is a judgment is what is *not* offered beside it. Propagating a
requirement outwards is one of two answers — the other is to satisfy it here
with a `with { db: .. }` block — and only the first is the one the message
spells out. Offering both would be the lightbulb guessing, which is the thing
`khora-lsp/src/fixes.rs` opens by refusing to do.

The `raises` half comes free: the same sentence with a different verb, and a
union takes another term the way a row takes another field.

### Where workspaces stand, which is nowhere

There is no workspace concept at all. A `khora.toml` describes one package,
`path` dependencies point at siblings, and every command takes one package.
The evidence is in `scripts/baseline.sh`, which loops:

```sh
# One at a time, because each example is its own package: `ledger_service`
# depends on `packages/postgres`, and a check over the whole directory would
# resolve one manifest for four programs and find neither the dependency nor
# the reason it was missing.
for app in examples/*/; do
    "$khora" check "$app"
done
```

That comment is a workaround for a missing feature, written by somebody who
had already noticed. This repository *is* a monorepo — `std`, four examples, a
package, a benchmark suite, all interdependent — and the tooling does not know
it.

| # | Item | Why it is here |
| --- | --- | --- |
| 14.13 | ✅ **`[workspace]`** | Done. The root `khora.toml` is virtual — no `[package]`, because the root is not one — and `khora check .` and `khora fmt .` fan out over its eight members, each as its own package. Every member runs even after one fails, because the shell loop this replaced stopped at the first. Patterns are a trailing `*` and nothing more: `**` and brace expansion are syntax to document and edge cases to get wrong, for a feature whose whole job is "which directories". Finding the root also exposed a real bug — `khora check <file>` took the *nearest* manifest as the file's package, so once a virtual one existed at the repository root, checking one file compiled the whole monorepo |
| 14.14 | ✅ **Inherited fields** | Done. `version.workspace = true` for `version`, `authors` and `publish` (and for `edition`, until 0.2.0 removed it), and `workspace = true` for `[lints]`, `[fmt]` and `[permissions]` whole. **Nothing is implicit**: a root value that applied unless overridden would mean a member's manifest tells you what it *adds*, and knowing what it *is* would take two files. Resolved before a `Manifest` exists, so `version` stays a `String` and no reader has to cope with one that has not arrived -- the cost is that `Manifest::parse`, which has text and no path, refuses `workspace = true` and says why. Everything reading a manifest off disk now goes through `Manifest::load`. `name` is not inheritable, and a grant written beside `workspace = true` is an error rather than a silent loss. The three examples had the same `[fmt]` block copied verbatim; there is now one |
| 14.15 | ✅ **One lock, one version** | Done. One `khora.lock` at the root, and every member seeds the resolution — so building *one* member finds out that *another* wants a different revision of a shared package, which is the whole policy. What comes back is still only what the asking member reaches: the lock covers the workspace, the compilation does not. The cost is stated rather than hidden — resolving any member resolves all of them, so a member with no dependencies pays for a sibling's fetches, and a member whose manifest does not parse breaks the others. A lockfile left in a member is reported, not deleted. Two latent bugs fell out: the upward walk for a workspace used relative paths and so stopped at the working directory (the same member was in a workspace from the repository root and out of one from `examples/`), and a `path` dependency was written into the lock as the walk that found it — `packages/alpha/../../vendor/shared`, which depends on who asked and from where |
| 14.16 | ✅ **Affected-only** | Done. `khora check . --since main` and the same for `khora fmt`. Exact, and for the reason the section below gives: the resolver already knows which directories each member compiles, so a change inside a *dependency* selects the members that reach it and not the ones that do not. The rule that makes it safe to trust is the fallback — a changed file inside no member and inside nothing a member depends on selects **everything**, and names the file, because a tool that answers "nothing was affected" over a file it did not recognize is worse than no tool. Untracked files count: the change most likely to be the one being tested is the one nobody has `git add`ed. Stops at file granularity rather than module granularity, which is a refinement with the same shape |
| 14.17 | ✅ **A build cache with a sound key** | Done. `khora build` over inputs it has already built reuses the artifact — 12.1s to 0.4s on `core_demo`. The key holds the source *and the toolchain that turns it into bytes*: the compiler binary hashed rather than its version string (a version is constant across every dev build out of `target/debug`), the linker binary, the runtime archive, the target, the profile, and whether debug information is on — `KHORA_DEBUG` overrides the profile in both directions, so the profile’s name does not determine it. Source paths join the key only when debug information is on, because that is the only thing that puts them in the output. **The reproducibility claim is under test**: a release hit and a `--no-cache` build of the same inputs are compared byte for byte. `khora cache` and `khora cache --clear`; no eviction policy, because a wrong rule evicts the entry somebody was about to hit. `docs/design/cache.md` |
| 14.18 | ✅ **`[tasks]` gets a runner** | Done. `khora task <name>`, and `khora task` to list — it was `khora run` for a day, until 14.34 wanted that name for the thing every other toolchain calls `run`. `Task` gained a `run` line, which is the field that was missing — the table could only ever have grouped built-ins without it. **Not `build.rs` coming back**: a task runs when somebody types its name in a manifest they are standing in, and a dependency’s `[tasks]` table is never read at all. At a root, a task the root declares runs once there (`ci` means “run the pipeline”); otherwise it runs in every member that has it, in dependency order taken from the resolver rather than guessed. `lint` runs `khora check` and says so, because the lints live there and there is no `khora lint`. `--since` narrows the members the same way 14.16 does. `docs/design/tasks.md` |
| 14.19 | ✅ **Workspace permissions as policy** | Done, as `[workspace.policy]` — a *different* table from `[workspace.permissions]`, which 14.14 made the inheritable **default**; this is the **cap** a member cannot opt out of. This repository now says only the three examples that answer on a port may reach the network, and `extern = []`: nothing here may declare an `extern fn` or hand that permission to a dependency. Caps *which member may ask*, not what it may ask for — capping values needs a checkable definition of “narrower” for a glob, and getting that subtly wrong gives a cap that looks enforced and is not. Package names rather than paths, and a name matching no member is refused: a typo in a cap fails open, so it has to be loud. Enforced in `Manifest::parse_at`, so it holds for every command rather than the one it was written for |
| 14.34 | ✅ **`khora run`, and paths you do not have to type** | Asked for directly. `khora run` compiles and starts the program the way `cargo run` does, forwarding the program’s exit status and passing anything after `--` to it; the build goes through 14.17’s cache, so a second run of an unchanged program starts in about a third of a second. The task runner moved to `khora task` — `run` is the first command a newcomer types and every other toolchain means one thing by it. Every path argument is optional. Two bugs fell out: `khora check` and `khora check .` were **different commands** (an empty list reached `collect_sources`, which substitutes `.` there and nowhere else, so the bare form walked the whole tree as one compilation while the explicit form fanned out over eight members), and `khora build` at a workspace root silently built whichever member’s source contained `fn main(` first |
| 14.33 | ✅ **The runtime archive changes under a parallel test run** | Fixed. `khora-codegen-llvm`’s harness ran `cargo build -p khora-rt` unconditionally from inside a test, and that build is **not the same build** the enclosing run did — measured at 98,725,916 bytes against 98,490,170, because the two resolve their dependencies’ features differently. So it replaced the archive while fifty other test binaries linked against it, and two `khora build` invocations seconds apart got different runtimes. The staleness question the harness was really asking is "is the archive older than the runtime’s sources", which needs no build to answer: it now skips entirely when the enclosing build already wrote a current one, which is every workspace run. Verified both ways — current archive, 1.0 s and untouched; touch a runtime source, 8.0 s and rebuilt. Found by 14.17’s cache, which was correctly missing the whole time. Errata 51 |
| 14.20a | ✅ **The formatter reads `[fmt]`** | Done for the half that is a real choice. `khora_fmt::Options` carries the indent; `format_with` takes it; the CLI and the language server both read it from the manifest, because a formatter that answers one way on save and another on the command line is the worst kind. Wiring it exposed a bug that was invisible while nothing could differ: `khora fmt <package>` used `collect_sources`, the *compiler’s* question, so it walked the standard library too and would have rewritten `std` in a member’s style. Formatting needs no dependencies — a file is formatted by itself. **`explicit-semicolons` is still read by nobody, and cannot be anything else**: semicolons are mandatory in the grammar, so the only valid value is `true`. It is a statement of a language rule wearing the clothes of a setting, and the honest fix is to delete the key — a manifest-surface removal, so it is 14.20b rather than done quietly here |
| 14.20b | ✅ **Delete `[fmt] explicit-semicolons`** | Done. It could not do anything and could not be made to: §14 says every statement must end in a semicolon and the parser agrees, so `false` was never a value a project could choose. Gone from the model, from §4.1 and from this repository’s root manifest. The key stays in the audit schema as `Schema::Removed`, with a sentence — a manifest that still has the line gets “removed key … semicolons are required by the grammar, so this was never a choice. Delete the line” rather than “unrecognized key”, which reads as “your toolchain is too old” and is the opposite of the truth |
| 14.20 | ✅ **Release tooling** | Done, as `khora release --since <rev>`. It reports which members changed and which did not, and **never tags and never pushes** — there is a test asserting no tag exists afterwards, because `release.yml` puts a person between "built" and "visible" on purpose. `--major`/`--minor`/`--patch` rewrites `[workspace.package] version` textually, refusing unless exactly one match exists, so a manifest full of comments written to be read survives a release. **It does not choose the level**: `docs/design/compatibility.md` says a bug fix is not automatically a patch, which is a judgment about observable behavior and the one thing a tool cannot see. `--notes` drafts from commit subjects with the required behavior-changes section left empty and labeled as meaning *not ready*. Change detection is 14.16’s selection unchanged, including that a file no member owns selects everything. Lockstep versions, with per-member deferred until a registry exists to make the distinction observable. `docs/design/releasing.md` |
| 14.21 | ✅ **`khora new`, `khora why`, `khora graph`** | Done. `new` writes a manifest that fits where it lands — inside a workspace that shares a version it writes `version.workspace = true`, because a scaffold that hard-codes one creates the drift 14.14 exists to prevent — and says so when the root’s `members` will not pick the directory up. `why` prints **every** chain, shortest first: printing one of three reasons is how somebody removes a dependency and finds the package still there. `graph` draws a tree, or Graphviz with `--dot`. Writing `why` found a bug worth the whole item: two members reaching one directory two ways — `../../vendor/shared` and `../shared` — compared as different sources, so a diamond, the most ordinary shape in a monorepo, was an “asked for twice and differently” error |

#### Affected-only is exact here, and that is unusual

Nx and Turborepo infer the dependency graph from imports and are approximately
right; Bazel is exactly right and makes you declare everything by hand. Khora
gets the exact answer for free, because **compilation is whole-program**: the
compiler already resolves which modules a package reaches in order to
monomorphize it. `TypeMap::reachable` exists for the sharing check and holds
part of the answer already.

So "which members does this diff affect" is a query against something the
compiler computes anyway, not a heuristic bolted on beside it. That is worth
saying out loud because it is the rare case where a language decision taken for
an unrelated reason — no separate compilation, decided in
`docs/design/compatibility.md` — hands a tooling feature over for nothing.

#### A cache key that is actually sound

Every monorepo cache is a bet that the key captures everything that could
change the output. Turborepo hashes inputs and hopes; the usual failure is a
toolchain difference nobody hashed.

Khora can do better, because 12.9 made builds **bit-for-bit reproducible** —
measured, not assumed, and `KHORA_PROFILE=release` is reproducible including
the executable as of 13.10. When the same inputs provably produce the same
bytes, a content-addressed cache is a *proof* rather than an optimization: key
on the tree content, the toolchain version and the profile, and a hit is the
artifact the build would have produced.

`scripts/tree-id.sh` already computes the content half of that key for the
baseline's receipt, which is the same idea one scale down.

The remote half — a shared cache between a team and CI — is the same key over a
network, and is worth building only once somebody has a team.

**Built, and one thing this section did not anticipate.** Memoizing the
toolchain binaries' digests against their size and modification time is the
obvious way to keep the key cheap, and it is wrong: two writes inside one
filesystem timestamp tick are indistinguishable, so the memo can describe
contents that are no longer there. Git calls those entries *racily clean*. The
memo is now believed only when it was recorded strictly after the file it
describes was last written. The unit test that says so was written to check the
claim and failed on its first run, which is the argument for writing the test
that tries to break your own soundness paragraph.

#### Permissions are the monorepo feature nobody else has

`docs/design/permissions.md` already makes a package declare what it may reach:
network hosts, filesystem paths, environment variables, `extern` symbols. In a
single package that is a good idea. In a monorepo it is a **policy surface**:

```toml
[workspace.policy]
# No member may reach the network except through the two that are meant to.
network = ["gateway", "postgres"]
```

(`[workspace.policy]`, not `[workspace.permissions]` as this sketch first
said: 14.14 took the latter for the inheritable *default*, and a default and a
cap are different enough to want different names. Names rather than paths, for
the reason `docs/design/permissions.md` gives.)

A workspace root that caps what any member may request turns "we have a rule
about which services talk to the internet" from a code-review convention into a
build failure. No other monorepo tool can do this because no other language has
the grants in the manifest and enforced by the compiler.

This is the item most likely to be the reason somebody chooses Khora for a
platform team, and it is nearly free given what 10.2 already built — the
grants, the enforcement and `khora-cli/tests/permissions.rs` are all there; what
is missing is a root that can speak for the members.

### The lints that are not there

Four exist: `dangling-expression`, `discarded-result`, `reference-cycle` and
`unused-capability`. This compiles clean:

```khora
module main;
import std::core::{List, Option, Show, print};

fn main() -> Int {
  let unused = 41;
  let answer = 42;
  answer
}
```

Three imports nothing uses and a binding nothing reads, and not a word. Those
are the two most common lints in any language and the two that keep a codebase
tidy without anybody deciding to tidy it.

| # | Lint | Why it is here |
| --- | --- | --- |
| 14.22 | ✅ **`unused-import`** | Done, and it removed 11 dead names from the corpus. A name counts as used if it is *written* anywhere outside the imports, **or if anything in the file has that type** — the second half cost a corpus-wide revert to find: `import postgres::conn::{Answer}` appears nowhere else and deleting it breaks `answer.rows`, because the field access needs the type in scope and the type is inferred. Both halves are wrong in the quiet direction, which is the only acceptable direction for the lint people meet first. A statement whose names are *all* unused is left alone, because `import_inherent` runs per imported origin rather than per name, so the statement is load-bearing for `value.method()` even when nothing it names is mentioned — that case waits on keying inherent methods to the type, which `import_inherent`’s own comment says is the intent |
| 14.23 | ✅ **`unused-binding`** | Done, and it found **47 real sites** — 32 in `std/core.kh` alone, nearly all `Option::Some(v) => true` binding a name it ignores. Two escapes: `_` binds nothing, and a *leading* underscore silences it, which is a convention this lint introduces because a parameter often cannot be used and still wants a name for the reader. Assigning counts as using, so “assigned and never read” stays a different lint rather than being caught here by accident. One false-positive class had to go first: a `with { clock: Clock::real() }` block lowers to `let`s, and a capability is used by calling something that requires it rather than by naming it |
| 14.24 | ✅ **`unreachable-code`** | Done. Statements after a `return`, `raise`, `break` or `continue`. **One finding per block, not one per dead line** — three lines after a `return` are one mistake. Quiet about an `if` whose branches all return, which needs a reachability analysis rather than a look at one node and is worth having as its own thing; a lint that misses a case annoys nobody, and one that reports live code gets switched off. Found nothing in the corpus, which is the answer a cheap lint should give on code that was already reviewed |
| 14.25 | ✅ **`inconsistent-constructor`** | Done, in two halves, because the doc this cites said the rule “belongs in a style note rather than in the compiler”. **The note is written** — `docs/design/naming.md`, read off the existing surface rather than invented. **And the checkable part is a lint**: an `of` with nothing to convert, and a `new`/`empty`/`root` that takes arguments. Whether a thing *grows* decides `new` against `empty` and no compiler sees that, which is why the note is the primary artifact. Naming a function `make` or `create` reports nothing — the lint only speaks about names that claim the convention, which is what lets it default to `warn`. It found exactly one violation in all of `std`: `Array::new(length, fill)`, where `new` means “an empty one” and an array neither grows nor is empty. Not renamed — that is a compatibility decision about a published signature |
| 14.26 | ✅ **`undocumented-export`** | Done. A `pub` function, type, trait, effect or constant with no `///` above it. **Off by default**, for the reason Rust’s `missing_docs` is: forty warnings on a young package’s first build is not a prompt to write forty doc comments. `std` keeps its Rust test, because `std` is found beside the compiler and has no manifest to switch anything on in. Read from the CST, since the HIR drops `///` and `khora_doc::Item` has the text but no range. `main` is exempt — its `pub` is what the language requires of an entry point, not a promise to anybody. Building it also fixed a scoping bug every lint had: `collect_sources` hands a compilation the package, its dependencies **and all of `std`**, so a package’s `[lints]` were being applied to the standard library. Lints now only run on files the command was pointed at |
| 14.27 | ✅ **Sharpen `unused-capability`** | Done, and it cost nothing: `BodyTypes::call_rows` was already there, added for 14.6 and inlay hints. “Used” is now **read outright, or required by something this body calls**, so a body containing a call is no longer beyond reach — which was almost every real function. It still gives up on a call whose required row is *open*, since a generic row could require anything and a wrong report here costs a caller a signature change. The test that asserted the old restriction is inverted; its own comment had said “proving that needs the callee’s row”, and the row is recorded now |

#### Where a trivial build's two seconds go (✅ done in 0.5, see the end)

`crates/khora-codegen-llvm/tests/phases.rs` measures it, and the answer is not
where 14.28 assumed. For a four-line `main` plus the fifteen `std` modules this
host selects:

| | |
| --- | --- |
| parse and type check | 0.29 s |
| monomorphize, emit IR, verify | ~0.90 s |
| write the object and link | 0.89 s |
| **object produced** | **470,570 bytes** |
| the same program with no `std` in the root | 1,685 bytes |

**The program uses nothing from `std` and gets all of it anyway.**
`khora_types::mono` is explicit that instances are found by reachability
"starting from the functions already concrete" — and that is the whole of it:
the root set is every non-generic function in every module.

```rust
// Roots: every function that is already concrete, in every module.
for (index, unit) in units.iter().enumerate() {
    for (name, _) in &unit.checked.bodies {
```

Generic functions are already demand-driven and correct. Concrete ones are
enumerated. So `main` reaching nothing still emits `std::json`, `std::db`,
`std::ai` and the rest, and then links them.

**Why this is not a one-line change**, and why it is filed rather than done:

- **The root set depends on the entry kind, which `mono` does not know.** An
  executable's roots are `main`; a `--lib` build's are the `pub extern fn`s;
  `compile_tests` and `compile_benches` have their own. `Entry` lives in the
  backend, so the root set has to come from there.
- **Correctness rests on `instantiations()` covering every way a function can
  be named**, not only call sites — a function bound to a value, stored in a
  capability record, or reached through a trait object. A miss is an undefined
  symbol at link, which is loud rather than silent, but it is a miss in
  somebody else's program rather than in this suite.
- **It changes what the compiler emits**, so a green suite is weaker evidence
  than usual: the untested combination is exactly the one that breaks.

The payoff is large and user-facing — a 250x smaller object for a trivial
program, most of a second of IR emission, and a shorter link on every build.

**✅ Done (0.5, item 21).** `khora_types::mono::Roots` seeds the walk from the
build's entry point — `main`, the `test` blocks or the `bench` blocks — plus
every `pub extern fn`; `verify_for_target` and `link_everything` still walk
every concrete function. Each objection above has its answer in a test:
the root set comes from `Entry` in `backend/driver.rs`; a function named only
as a value (a handler's operation, a `List::map` argument, a finalizer) is
emitted (`emission::a_function_named_only_as_a_value_is_emitted`); and all of
`std` is still linked against the runtime by
`emission::every_std_function_links_against_the_runtime`, so a `std` symbol
the runtime lacks fails the suite rather than only its first caller. A hello
world emits 2 functions instead of 1178, and builds in 0.63 s instead of
8.69 s (release compiler, debug build); the CHANGELOG has the table.

#### The escape hatch has to come before the lints do

`[lints]` sets a level per lint per package and that is the only dial. There is
no way to say "I meant this one" at the line — `discarded-result` has `let _ =`
by luck rather than by design, and `reference-cycle` has nothing at all.

Add six more lints to that and the predictable outcome is a `khora.toml` that
turns half of them off, which is worse than not having them: a lint people
switch off wholesale stops being evidence about anything.

So an expression- or item-level allow comes first. It is a **language-surface
decision** — attributes do not exist, and inventing them for this is a large
answer to a small question, where a comment-directed pragma is a small answer
with a long tail. Not decided here; decided before 14.22.

**Decided, and built: `// @klint allow <lint>`.** `docs/design/lint-hatch.md`
keeps the argument. The short version is that the long tail a comment pragma is
usually accused of is silent failure, and a pragma *checked* against
`khora_lint::LINTS` does not have it — a name that is not a lint is reported,
and so is a pragma that suppressed nothing. Attributes were the alternative and
were declined on the grounds that a general extension point should be designed
as one rather than arrive as the thing that had to happen before
`unused-import` could ship.

The spelling is loud on purpose. `@klint` is greppable and cannot be read as an
aside, which a directive excusing the line it sits on must not be.

**14.22–14.27 are unblocked.**

### The inner loop is four and a half minutes

Measured rather than felt:

| | |
| --- | --- |
| `cargo test --workspace --features llvm` | **271 s**, 1507 tests, 133 test binaries |
| of which `khora-codegen-llvm` | **~247 s — 94%** |
| `sh scripts/baseline.sh` | **319 s** on a warm tree |
| the same suite under `cargo nextest` | **116 s** — 14.31, done |
| `sh scripts/baseline.sh` since | **~175 s** |

The baseline is the suite plus clippy, the corpus check, the formatter check,
the generated reference check, the package tests, four example builds, twelve
HTTP conformance checks against a real `curl`, and the runtime's Linux run
through WSL. 271 of its 319 seconds are the suite, so **everything below is
about the suite**; the rest of the baseline costs 48 seconds and earns them.

**Two causes, both structural rather than a slow function somewhere.**

*Every codegen test builds the whole world.* Each one constructs a fresh
`KhoraDatabase`, parses and checks all of `std`, monomorphizes, emits LLVM,
writes an object and shells out to `clang` to link an executable. There are
several hundred of them, so `std` is checked several hundred times per run.
Decision A3 chose Salsa *specifically* so that work would be done once — and
the test harness throws the database away between tests, which is the one place
in the repository that opts out of the incrementality the whole design rests on.

*Cargo runs test binaries one at a time.* 271 s of wall clock against 262 s of
reported in-binary time is the tell: the parallelism is inside each binary and
there is none between them. 51 binaries in `khora-codegen-llvm` alone, each a
process start and a link of the test harness.

| # | Item | Why it is here |
| --- | --- | --- |
| 14.28 | ~~**One database per test binary**~~ | **Dropped, measured.** The premise was that every codegen test re-checks `std`. It does not: those tests build a *single-file* `SourceRoot` that never includes `std` at all, and their whole front end — parse, check, monomorphize, LLVM IR, verify — is **1–2 ms** against a 385 ms object-and-link. There is nothing to save. It is also harder than it looks: `SourceRoot` is a Salsa singleton input, so one database per binary means *replacing* the root between tests, which invalidates everything downstream of it. `crates/khora-codegen-llvm/tests/phases.rs` is the measurement |
| 14.29 | ~~**Stop before the linker when nothing is run**~~ | **Dropped, measured.** The population it was for is empty. Across the codegen suite there are **406** call sites that compile, link and execute, and **11** that expect a compile error — and those eleven already never link, because `compile` returns `Err` before the object write. There is no meaningful set of tests that builds an executable it does not use |
| 14.30 | ~~**Fewer, larger test binaries**~~ | **Dropped by 14.31.** The rationale was that cargo starts binaries sequentially. Under nextest it does not, and merging binaries would only take work away from the scheduler |
| 14.31 | ✅ **`cargo nextest`** | **271 s → 116 s.** See below |
| 14.35 | **A trivial `khora build` emits the whole standard library** | Measured, and the cause is found. A four-line `main` that uses nothing from `std` produces a **470,570-byte** object; the same program compiled without `std` in the source root produces **1,685**. Every concrete `std` function is emitted whether or not anything reaches it. The 2.1 s a newcomer waits is 0.29 s of parse and check, ~0.90 s of monomorphization and IR emission, and 0.89 s of object write and link — and the middle second, plus most of the last, is code for functions the program never calls. See below |
| 14.36 | ✅ **`std::schema` is the one path for untrusted data** | Done, under #170. `derive(Decode)` writes a type's schema from its declaration, carrying each field's `///` as its description, and `struct({ .. })` is a compiler-known call the checker types by the record literal's own rules, so `struct2`..`struct5` and the argument that the literal "cannot be typed" are gone. `std::json`'s `FromJson`/`ToJson`, `std::config`'s four readers and `std::ai::Extract` are deleted; a JSON body, the environment, the command line, a query string, a database row and a model's answer each hand a `Raw` to the same schema, which reports every problem with a path. `Shape::to_json_schema` is what a model is prompted with and what an API is documented by. `docs/design/schema.md` is the library as it stands; `docs/design/schema-derive.md` is the decision record. Errata 76 |
| 14.32 | ✅ **Split the baseline** | Done. Two named gates with a receipt each: `sh scripts/gate.sh fast` asks about `check.sh native` (the whole test suite, front end and back end) and `sh scripts/gate.sh` asks about `baseline.sh`. **Passing the full gate satisfies the fast one**, which is the only sensible reading of a superset. The front-end-only run of `check.sh` deliberately leaves no receipt: it does not compile a single program, so there is no honest question it can be the answer to. Three distinct failures, each with its own message — no receipt at all, a receipt for another tree, and a receipt for *this* tree from the lesser gate, which is not a stale receipt and must not be reported as one |

**Measured, and it argued against both.** The instrumentation came first, as
this said it should, and 14.28 and 14.29 are struck out above on the strength
of it. `scripts/test-timing.py` reads a nextest run and reports in-binary time
by crate; `crates/khora-codegen-llvm/tests/phases.rs` reports the per-phase
split and is `#[ignore]`d because it is a report rather than an assertion.

What the numbers say, on this machine:

| | |
| --- | --- |
| codegen test, front end | 1–2 ms |
| codegen test, object and link | 385 ms |
| `khora check` on a trivial program, all of `std` | 0.29 s |
| `khora build --no-cache` on the same | 2.1 s |
| `khora build` from the cache | 0.23 s |

**The back end is the whole cost and always was.** The front end that A3's
incrementality was supposed to save is already too small to measure against a
`clang` invocation. So the lever for suite time is not doing less front-end
work; it is doing fewer *links*, and 14.29 established there are no spare ones.

Which leaves two honest options, neither of them a test-harness change: make
the back end faster, or run less of the suite in the loop. 14.32 is the second
one, and it is the cheap one.

One number worth keeping for its own sake: **a `khora build` of a four-line
program takes 2.1 seconds**, of which 0.29 s is everything up to code
generation. That is what a newcomer feels, it has nothing to do with tests, and
nothing on this roadmap is currently about it.

#### 14.31, done: 271 s → 116 s

The cheapest item was the cheapest item. `.config/nextest.toml` and two lines
in each of `scripts/baseline.sh`, `scripts/check.sh` and `.github/workflows/ci.yml`
— no product code — for 1527 tests in **116 s against 271 s**, stable over three
runs (110, 112, 116). The sequential-binaries reading was right: nextest gives
each test a process rather than each *binary* one, so the 262 s of in-binary
time now overlaps.

Three things came out of it that are worth keeping:

**It found a real bug.** `crates/khora-codegen-llvm/tests/targets.rs` guarded a
shared `program.exe.o` with a `Mutex` — which holds only while the contenders
are threads in one process. Given a process each, the aarch64 test read the
object the x86_64 test had just written, and failed saying "ELF x86-64" where
it wanted aarch64: a filesystem race wearing a codegen bug's clothes. An
in-process lock cannot guard a path, and it is now a directory per triple.

**A test that must have the machine to itself has to say so.**
`a_server_under_more_load_than_it_can_serve_answers_everybody` correctly failed
under the new scheduler — its own guard reported `peaks: [1,1,1,…]`, "the load
never actually overlapped", because it was sharing cores with 20 other test
processes. `threads-required = 'num-test-threads'` is how that is declared, and
the networked binaries are capped at four at a time in the same file.

**Doctests are not in the run and never will be.** nextest drives libtest
binaries; rustdoc compiles each example into a program of its own and produces
no such binary. There are four, in `khora-db`, `khora-manifest` and
`khora-syntax`. Every place that switched now runs `cargo test --workspace
--doc` beside it — eleven seconds — because a speed-up that silently stops
compiling the examples in the documentation is not a speed-up.

### What this phase deliberately does not include

**A build system.** Bazel and Buck exist because C++ and Java need per-file
incremental compilation across a huge graph. Khora is whole-program: the unit
is the package, the compiler is fast enough that 12.7 called the compile-time
budget "not a crisis", and adding a second build system on top of a compiler
that already knows the whole graph would be building the problem in order to
solve it.

**A registry.** 13.13 decided git URLs are enough until somebody needs
discovery, and nothing about workspaces changes that.

**Editor-specific plugins beyond a thin client.** Every feature above is LSP,
which is one implementation and every editor. The one exception argued for
elsewhere is a tree-sitter grammar, and `editors/vscode/README.md` explains why
it is a second parser and therefore a cost, not a feature.

## The `std` surface audit, which found five holes and one hole-shaped absence

Read after the Effect survey, and looking for a different thing: not *what
another language has that we do not*, but **what a developer reaches for in the
first hour and does not find**. Those are different lists, and this one is more
embarrassing, because every item is something the module already half does.

Ordered by when somebody hits it.

### 1. `Router` mounts `get` and `post` and nothing else

`Method` is `Get | Post | Put | Patch | Delete`. `Router` has two of the five.
There is no `put`, no `patch`, no `delete`, and no general
`Router::on(method, path, handler)`.

**So a REST API is unwritable**, which is not a missing convenience in a corner
— it is a hole in a shipped, documented, tested feature. `answer_on` already
dispatches on the method; only the mounting surface stops short. Whoever wrote
`get` and `post` wrote exactly enough to make the example in the guide work.

That is the pattern worth naming, because the rest of this list is the same
shape: **an API finished to the depth of its first caller.**

### 2. `String` is missing its everyday half

Present: `byte`, `byte_length`, `bytes`, `find`, `from_bytes`, `index_of`,
`is_space`, `lower`, `matches_at`, `slice`, `split_once`, `starts_with`,
`trim`.

Absent: `split`, `replace`, `ends_with`, `upper`, `is_empty`, `contains`,
`repeat`, `trim_start`, `trim_end`, `join`.

The asymmetries are the diagnosis. `starts_with` without `ends_with` and
`lower` without `upper` are not judgment calls about scope — they are what a
surface looks like when each function was added by the one caller that needed
it. `split` and `replace` are minutes into writing anything.

### 3. A time can be printed and not read

`std::time` implements `Show` for `Date`, `Time`, `DateTime` and `Offset`, and
has no parse of any kind. A timestamp goes out and cannot come back: not from
JSON, not from a config value, not from a `text` column, not from a header.

One-way, in the direction that matters least. `positioning.md` opens on
financial reconciliation, which is mostly reading timestamps somebody else
wrote.

**One call before building it**: strict ISO-8601 only, or lenient about
separators and precision. Strict is the house style — `Method::of` is
case-sensitive on the same argument — but a reconciliation tool reads what it
is given rather than what it would like.

### 4. `List` has `map`, `filter`, `fold`, and then stops

`map` and `traverse` arrive from the `Functor` and `Traversable` instances, so
those are fine. Missing: `any`, `all`, `contains`, `find`, `zip`, `take`,
`drop`, `flat_map`, `last`, `nth`, `sum`.

Every one is a `fold`. That is exactly why their absence is felt — nobody is
blocked, everybody writes the same six lines.

### 5. `Process` takes a shell string

`status(String)` and `capture(String)`, each given a whole command as one
string. No argument *list*, so quoting is the caller's problem — and that is a
command-injection footgun in the one `std` module where the stakes are that
shape. Also no stdin, no working directory, no child environment, no kill and
no timeout.

**This one needs a design decision**, not just functions: an argument list
changes what the capability *is*, and it is the security-relevant fix in the
set.

### 6. `Dict` has `entries`, `Map` has `entries`, `keys` and `values`

Cheap, and listed because a reader who finds one and not the other has to go
and check whether the difference means something.

### What is deliberately absent, and stays that way

`std::net::http`'s own header names multipart bodies, compression, content
negotiation and redirect-following as out of scope, and gives a reason for each.
That is the opposite failure from the five above and needs no fixing: somebody
decided, wrote it down, and stopped.

Streaming bodies are the one to revisit — `Request.body` is a `String` — and
that is `docs/design/effect-survey.md` §3.4 rather than this list.

### What this audit did not do

It read the surfaces. It did not build anything against them, and "what is
missing from an API" and "what is painful to use" are not the same list. The
second one needs somebody writing a real program, which is what 13.24 was for.

## Four programs, written by people who had not seen Khora before

The list the surface audit said it could not produce. Four programs, each by
somebody meeting the language for the first time, each told to build something
real and write down every place the language got in the way:

- a **log analyzer** — a CLI over two log files, filters, histograms,
  percentiles, 647 lines
- a **financial reconciler** — two CSVs matched by identifier, `Decimal` end to
  end, 1,275 lines across six modules
- a **concurrent web service** — ten routes, a nursery holding three background
  fibers, retries, 867 lines
- a **newcomer** following the website from `khora new` to a working program

All four finished. That is the first result and it is worth saying before the
rest: the programs work, the tests pass, and three of the four type-checked
after one round of fixing imports. The complaints below are longer than the
praise because a list of defects is what was asked for.

Ordered by what it costs somebody, which is not the order they were found in.

### Tier 1 — wrong answers, and programs that never return

Four findings. Each one produces a result a person would act on, or no result
at all, with nothing to say something went wrong.

**1. `Decimal::divide` saturates instead of trapping.** Ten divided by one is
not ten:

    Decimal::divide(10d, 1d, 18, Rounding::HalfEven)   -> 9.223372036854775807
    Decimal::divide(100d, 4d, 18, Rounding::HalfEven)  -> 9.223372036854775807

That is `i64::MAX`. The i128 intermediate comes back through a saturating cast.
Nothing raises, nothing traps, nothing answers `None` — the result is in range,
prints with the right number of places, and a total built on it balances
against itself. `add`, `sub` and `mul` all trap correctly; only division, and
`rounded`, which is division by one.

`khora_decimal_divide`'s own doc comment argues for saturating, on the grounds
that "a total that quietly became a different total is the failure this type
exists to prevent" — which is a description of what saturating does. Both
`std/decimal.kh` and `numbers.md` promise the opposite in as many words.

This is the worst defect the domain has and it was found eight minutes in.
Related, same root: `Decimal::of_string` traps on a long numeral rather than
answering the `None` its type already offers, `==` on two legal decimals traps
when their scales are far apart (comparison goes through `align`, which scales
*up*, and needs no such thing), and any scale at 19 or more shows as a trap.

**2. Two files of the same module may define the same function, and one
silently wins.** Verified:

    src/main.kh    module main; fn shared_name() -> Int { 1 }  ... prints it
    src/second.kh  module main; fn shared_name() -> Int { 2 }

`khora check` — `checked 22 file(s): no errors`. `khora run` — `2`. Duplicates
*within* one file are rejected; across two files of one module they are not,
and the call resolves to whichever file was read later. The same holds for `fn
main` itself. Adding a helper whose name already exists in a sibling file
changes what the program does, with no diagnostic anywhere.

In the same family: a nested package with its own `khora.toml` is absorbed by
its parent rather than skipped, and its errors are reported against the parent.
And `khora check` compiles every `.kh` under the package directory, `src/` or
not, so a scratch file beside the manifest is a build error —
`first-project.md` says source lives under `src/`.

**3. `Clock.sleep` is not a cancellation point.** Verified: `sandbox/repro_sleep_cancel`
never returns.

    fn ticker() with { clock: Clock } raises Stop { loop { clock.sleep(200); } }

`loop { sleep; work }` is the shape every periodic job in every language is
written in. In Khora that fiber cannot be canceled and a nursery that must
unwind past one waits forever. Narrowed: a straight-line `sleep(5000)`
canceled at 500ms runs the whole five seconds *and its post-sleep work*; a
loop with any `!` in its body cancels correctly; a fiber blocked on
`Channel::receive` cancels instantly. So cancellation is observed at `!` sites
and at a tagged return, and a loop back-edge is not one — which is exactly what
`std/clock_native.kh` says it is: "every loop back-edge already has one."

The service agent left it in its program deliberately, and it shows what an
operator sees. Start a second copy on a bound port: `Router::listen` raises
`BindFailed`, the nursery tries to cancel its children, and the process prints
stats lines forever and never reports the error.

**4. Any list past about eight thousand elements kills the process, silently.**
`List` is the default collection, every traversal in `std` is recursive, and
there is no tail-call optimization — `List::fold` is written tail-recursively
and still overflows. Exit 253, nothing on stdout, nothing on stderr. Debug dies
past ~8,000, release past ~12,000, `List::sort` first because it stacks
deepest.

This killed the log analyzer on its first realistic input: 122,000 lines read
fine, and the *report* died sorting 27,000 durations. The workaround was a
counting histogram, which is a better design, chosen to route around a crash
rather than on the merits. And `Vector::to_list` then `List::sort` is the only
sort in `std` — `Vector` has none, `Array` has none — so the trap is also the
signposted path.

Compounding it: a documented trap says `khora: index 9 is outside an array of
3` and exits 134, exactly as `traps.md` promises. Stack exhaustion is not in
that list and says nothing at all.

**And the one already fixed.** `khora check` passed and `khora build` failed
for `cell.get()` where `Shared::get(cell)` worked — the intrinsic ladder was
reachable only from the namespaced spelling. Found by the newcomer on its
fourth program; fixed the day it was reported.

### Tier 2 — `check` says yes and `build` says no

The class the fixed one belonged to, which is the worst thing a toolchain can
do, because `check` is the fast loop and the LSP shares it.

- **`break` with a value.** `checked 21 file(s): no errors`, then `error:
  `break` with a value is not supported yet: a `loop`'s type is not inferred in
  phase 2`. Documented with a worked example in `control-flow.md`.
- **A tuple pattern is accepted against any type.** `let (a, b) = 5;` checks
  clean with two unused-binding warnings, and touching either binding produces
  the compiler's own confession — "the type of this expression was never worked
  out ... this is a gap in the compiler worth reporting". `match` rejects it
  properly; `let` and `for` do not. `for (key, value) in entries` is documented
  verbatim in `control-flow.md` and fails exactly this way. Khora has no tuple
  *expressions*, so the pattern should not parse.
- **A trait bound is checked against whether the trait's name was imported.**
  Both directions. False positive: `derive(Ord)` on an imported type makes ``
  `String` does not implement `Ord` `` appear in the importing module. False
  negative: without `Ord` imported, `Dict::insert` on a key with no `Ord` impl
  type-checks and then fails in lowering with `` `Ord::cmp` has no body ``,
  pointing past the end of the file.

And the lint walks you in: `unused-import` counts neither "needed to satisfy a
bound" nor "called with a dot" as a use, so following the compiler's advice
breaks the build. Two agents independently ended up with warnings they could
not silence and a comment beside each explaining why.

### Tier 3 — diagnostics that say something untrue

Khora's error messages were the single most praised thing in all four reports.
That is what makes these worth listing separately: the ones that lie are
believed.

- ``derive(Eq) needs every field to implement `Eq`, and the field `x` has type
  `Int`, which does not``. `Int` does implement `Eq`; the import is missing.
  Importing *any other* name from `std::core` is what turns the correct message
  (`` `Eq` is not a trait in scope ``) into this one. Two agents lost their
  first thirty seconds looking for a field that genuinely lacked it.
- ``error: `Int` does not implement `Show`, which `Show#List::show` requires``
  — the service agent went and read `core.kh` to check whether the impl had
  been deleted.
- **`khora test` renders diagnostics against the wrong file.** Identical
  package: `khora check` points at `src/main.kh:8:29`, correct; `khora test`
  prints the same byte offsets against a *different module*. In the real
  package it pointed at line 155 of a 154-line file, at doc comments in a
  module the error was not in.
- **`derive(Ord)` without `Ordering` imported** complains about
  `Ordering::Less`, a constructor the programmer never wrote, at the `derive`
  line. The `for` loop gets this exactly right — `` `for` needs `Step` and
  `Iterator` in scope; import them from `std::core` `` — and `derive` should
  say the same thing.
- **`#Dict::insert`** leaks an internal `#`-prefixed name into user-facing text.
- **A failure that escapes `main` prints nothing.** Exit 1, both streams empty,
  and the payload is right there. The log analyzer's first version had `main()
  raises IoError`; run on a missing file it produced no output whatsoever, and
  the author went looking at the `print` calls.
- **A failing `assert` gives no location and no values.** `test a well formed
  line becomes an entry ... FAILED`, and which of six asserts failed is found
  by deleting them one at a time.

### Tier 4 — where the language stops short

Not bugs. The things that made the programs longer or uglier than they should
be, in the order of how much they cost.

**No record update syntax.** All three program-writing agents hit it, and it
was the most expensive single item in two of the three reports. `{ ..tally,
lines: tally.lines + 1 }` produces twenty parse errors starting with `expected
a statement or expression`, none of which says the form does not exist. One
agent's "add one to whichever counter this event names" is **forty lines** of
five near-identical five-field literals; with the form it is five. Another
restructured its whole fold accumulator around `mut` fields after two failed
attempts.

**String interpolation does not go through `Show`.** `"n = ${n}"` where `n: Int`
is `error: string concatenation: expected String, found Int`. Every number
needs `Int::to_string`, and a table row becomes unreadable. The docs' own
examples — `"${key}: ${value}"` in `pattern-matching.md`, `"value: ${value}"`
in `control-flow.md` — read as though it does, and do not compile. For a
language whose pitch includes printing tables this was called the single
biggest tax.

**A nursery or scope body cannot be an inline lambda.** `bounded_nursery(16, fn
() => { nursery.adopt(..) })` cannot name `nursery`, so every group of children
and every region body needs its own named top-level function. One program has
three that exist for no other reason. And if the free `nursery` helper *is*
imported, the error becomes a type mismatch on a function type — `` `(() -> _
with { nursery: Nursery, | _ } ...)` has no method `adopt` `` — which is
genuinely hard to read. `fibers-and-nurseries.md` says `nursery(children)` and
`nursery(fn () => children())` "are the same thing", which invites exactly the
generalization that fails.

**A record literal is not resolved by its expected type.** `Shared::modify`'s
closure returns `Changed<A, B>`; writing the record gives `no record type has
exactly the fields `state`, `result``, and the fix is importing a name the
source never mentions. Field *access* has the same tax: `row.txn.id` needs
`Txn` imported. One `main.kh` imports four types purely so that dots work.

**A negative `Decimal` literal does not typecheck.** `-99.95d` gives
`negation: expected `Int`, found `Decimal``, and then calls a `Decimal` literal
an `Int`. `-99.95` and `-5` compile in the same program; `Decimal::negate` and
`of_string("-99.95")` both work. Only the money type cannot be written
negative, so every refund in the test data is `neg(99.95d)`.

**`type X = Int` is nominal, and documented as an alias.** Nothing converts in
or out: no literal, no constructor, no pattern. `data-types.md` says aliases
"do not create a new runtime representation by themselves". An agent reached
for `type Books = Dict<Currency, Bucket>;`, got nine errors, and wrote the
two-parameter type out longhand at eight sites. Either it is a newtype and
needs a way in, or it is an alias and should be transparent — it is currently
neither.

**Operators are inconsistent on `Decimal`.** `a == b` and `a < b` work; `a + b`
is `arithmetic: expected Int, found Decimal`. Money compares with operators and
adds with function calls.

**A background fiber must invent an error type to be cancelable.** A fiber
with no error row has no channel to be interrupted on, so three fibers that
cannot fail were given `raises NotifyError` — an error none of them raises —
purely to be stoppable. `raises Never` is not spelled anywhere.

**Inference gives up on an inferred closure parameter bound by a tuple
pattern.** `apply((1, 2), fn p => match p { (x, y) => x + y })` where `A` is
unambiguously `(Int, Int)`. Annotated parameters, `let`-bound tuples and
variant patterns in the same position all work.

**`Fiber<(), E>` is a type you can declare and never construct.** The row needs
braces in type-argument position — `Fiber<(), { Oops }>` — which appears
nowhere in `std` or the docs, both of which only ever show a row *variable*,
which needs none. The declaration `Shared<Option<Fiber<(), NotifyError>>>`
type-checked fine; a field type nothing can inhabit was accepted silently, and
the error came at the assignment reading as though the two sides were the same.

### Tier 5 — what `std` still does not have — **done**

The surface audit closed five holes. These are the ones only writing a program
finds. Every one below is now built, except where a line says otherwise.

**Two of them were already there.** `derive(ToJson)` and `derive(FromJson)`
have been in `DERIVABLE` all along and expand correctly; the report was
written against a program that hand-wrote `as_json` without trying the derive.
And `Map::entries` existed, which `std::json` had a comment asking for.

**Two things came out of the work rather than the reports**, both recorded as
tasks rather than fixed here:

- **A trait method cannot be called type-qualified on a builtin.**
  `Int::show(x)` and `Bool::show(x)` do not resolve, while `Decimal::show(x)`
  does and is used fifty-three times across the tree. The diagnostic says
  `Int` "is not a trait", which is not what the caller claimed.
  `Ord::cmp(a, b)` also fails from a module that imports `Ord`, though
  `std::core` uses that form internally. Every call site here writes
  `x.show()` instead, which works everywhere.
- **`List::map` recurses once per element**, so it dies on a long list — every
  other walk in `std::core` is an explicit loop with an accumulator for that
  reason, and `#107` made `khora_drop` iterative on the same grounds.
  `Traversable`'s `traverse` has the same shape. `std::json` was rewritten to
  fold rather than map because of it.

The original list:

- **Formatting**: `String::pad_left` / `pad_right` — every one of the three
  programs wrote its own, and `std::time` has a private `padded` already. A
  float to a fixed number of decimals; two agents wrote the same `percent(part,
  whole)` helper and `examples/risk_analyzer` has a third copy.
- **`Dict::update(key, (Option<V>) -> V)`** — "count things into a map" is the
  most common operation in a log analyzer and is currently
  `insert(t, k, unwrap_or(get(t, k), 0) + 1)` every time.
- **`Option::and_then` / `filter`, `Result::map` / `and_then`.** `map_err`
  exists, which makes `map`'s absence odd. Without `and_then`, parsing a record
  out of positional fields is a five-deep `match` pyramid — `examples/link_shortener`
  nests six levels. An `Option::or_raise(e)` would make the `!` route the
  obvious one rather than a discovery.
- **`List`**: `min`, `max`, `sort_by` (the doc comment on `sort` already admits
  it), `partition`, `impl Ord`, and a sort that survives real data.
- **`Show` for `Dict` and `Map`** — blocks `derive(Show)` on any record holding
  one. **`Show`/`Eq` on `std`'s own error types** — `CallError`, `HttpError`,
  `EnvError`; logging why an HTTP call failed took a hand-written seven-arm
  match. **`Show` for `Ordering`**. **`Bool::to_string`**, and `Bool::show(x)`
  does not resolve though `x.show()` does.
- **`Decimal`**: `abs`, `zero_at(scale)` (`zero()` is scale 0 and prints `0`
  under a column of `1250.00`s), `min`, `max`, a `List<Decimal>` sum, and a
  `std::config` reader — this is the language for money and `config` types
  `Int`, `Bool` and `String`.
- **`Validated::map3`..`map5`.** It stops at `map2` and a CSV row has five
  columns. `List::traverse` exists and would do the whole job, but `Validated`
  is deliberately not an `Applicative`, so the one type in `std` built for
  accumulating errors cannot use it. Hand-rolled twice.
- **`derive(ToJson)`.** `std::json` has the traits and no derive, so every
  response type gets a hand-written `as_json` — 60 of one program's 867 lines.
  And **`Json::Object` is a hash `Map`**, so field order is neither insertion
  nor sorted; golden tests and readable API output both want one of the two.
- **An attempt count out of `retry` / `retry_while`** — worked around with a
  `Shared<Int>` and a lock per attempt.
- **`Response::reason` has no phrase for 503**, the status a service under
  backpressure returns, nor 202, 402, 406, 410, 415, 428, 431, 501, 502, 504.
  Its own doc comment is the story of fixing this for 302.
- **`String::split_whitespace`** — `split` keeps empty pieces, which is right
  for CSV and wrong for a column-aligned log.
- **Something to wait on several fibers for their answers.** `Fibers::wait`
  discards them.

**What was decided rather than merely added**, in the order it came up:

- **`Parts { kept, rest }` for `partition`**, rather than reusing `Halves`,
  whose `left`/`right` say where a piece came from and not what is true of it.
- **A `Dict` prints in key order and a `Map` does not.** A `Dict` is a search
  tree, so two holding the same entries print the same way and a golden test
  over one is worth writing. A `Map`'s order is bucket order. Sorting a `Map`
  instead would need `K: Ord`, which would stop a map whose keys hash but do
  not order from printing at all — and the reason `Show for Map` exists is that
  a record holding one could not `derive(Show)`.
- **`Json::Object` encodes sorted by key.** Bucket order is not merely
  arbitrary but *unstable*: it moves when the map grows, so two runs over one
  document could print differently. Sorted rather than insertion order, because
  insertion order is the one thing a hash genuinely cannot recover — keeping it
  would mean `Object` carrying a `List<Field>` beside the map and paying for
  the order on every document whether or not anybody looks.
- **`retry_counting` does not raise.** It answers
  `Tried { outcome, attempts }`, and `retry`/`retry_while` became wrappers over
  it. A counted variant that still raised would report the count only when it
  was least interesting: "it failed after six goes over ninety seconds" is
  exactly the line somebody wants.
- **`join_all` is a free function, not a nursery operation.** `Fibers::wait`
  discards answers because a nursery holds `Fiber<(), 'er>` — an *operation*
  cannot be generic in a type, only in a row. A plain function can be, which is
  the whole reason this can exist. The first failure raises and the rest are
  still waited for, because letting a handle go waits.
- **`Float::to_fixed` is bound rather than written.** The obvious Khora version
  multiplies by `10^places`, rounds and divides back — doing the rounding in
  binary floating point, which is the exact error `std::decimal` exists to
  avoid, reintroduced by the formatter. `0.125` at two places is `0.12` and
  `-2.675` is `-2.67`; every other language agrees and an arithmetic version
  would not.
- **`Validated` still stops at five, and is still not an `Applicative`.**
  `map3`, `map4` and `map5` are written out. `List::traverse` would do the
  unbounded version, and the reason it cannot is the one the type already
  records.
- **413 stays "Payload Too Large"** although RFC 9110 renames it "Content Too
  Large". That is a wire string somebody may be matching on, and changing it is
  a decision of its own.
- **No `percent(part, whole)` in `std`.** Three programs wrote one, but what to
  do at `whole == 0` and how many places are presentation choices, and
  `to_fixed` makes it one line. `ecosystem.md`'s rule is what a package would
  otherwise re-derive *subtly wrong*, and this is not that.

### Tier 6 — what the docs promise and the compiler does not — **done**

Every agent was told to use the website as its only reference. Where they
looked first, and what happened.

**Half of this list was already fixed**, in passing, by tiers 1 to 5 — and it
was checked by running each one rather than by reading the page. `break value`
out of a `loop`, `for (k, v)` over a real tuple, record update syntax, a
concrete row in type-argument position, the stack limit in `traps.md`, what
happens when a raise escapes `main` (`failures.md` has it down to the exit
status and the message text), `data-types.md`'s type aliases, the stdlib
index's unlinked prose, the trait-import rule (both the guide and the
reference state it), and the "Exact decimals" section, which had been rewritten
into something substantial. `first-project.md` does not exist; the page is
`getting-started/first-project.md` and does not make the claim.

**Four were real bugs**, and are the reason this tier was worth doing rather
than proofreading:

- **`testing.md`'s idiom did not compile.** Exhaustiveness ran before the error
  row was solved, so `Err(NotFound(id))` covered part of an unsolved variable's
  space and `Err(_)` was reported missing — for a type with one variant.
  Coverage is collected during inference and checked after the unifier settles
  now, beside `settle_projections`. It also names the *right* missing pattern.
- **`read = ["./data/**"]` did not grant `data/foo.txt`.** The `./` was
  significant on both sides. A `.` segment is dropped now; `..` is still not
  resolved, because guessing would *widen* a grant.
- **`khora doc` dropped every impl on a primitive**, so `String` had no page.
  An impl belongs to a module when the module declares one of the two things it
  names, plus a primitive clause for inherent ones. That surfaced 59
  undocumented public items, which are now written. Effects were fine: they
  render already, and there is no `impl` for one to drop.
- **`khora fmt --check` was permanently red on Windows**, and `khora build
  --out hello` wrote a file with no `.exe`. Both fixed, both tested.

**And the paper cuts a newcomer meets first**: `khora new`'s workspace line
read as an error about a problem that did not exist; Getting Started built the
package by hand with a name `khora new` refuses, and documented neither `khora
new`, `khora run` nor `[dependencies]`; the four shipped examples used four
module conventions between them; `examples/risk_analyzer` said Khora had no
`derive` above twenty lines of what the derive writes; the retrying cookbook
used `assert` without importing it; `control-flow.md` said Khora has no tuple
literal, which it has; and a trap told the reader to set `RUST_BACKTRACE`,
named after the language the compiler happens to be written in. That is
`KHORA_BACKTRACE` now, with the Rust one still honored.

**Left undone, and deliberately**: there is still no guide page for dates,
`khora doc`'s defaults still point at this repository's paths, build artifacts
still land beside the sources, and there are no "did you mean" suggestions.
Each is a feature rather than a correction, and none of them makes the
documentation say something untrue — which is what this tier was about.

The original list:

- **`control-flow.md` documents `break <value>` and `for (k, v) in entries`.**
  Neither works. Both have worked examples.
- **`testing.md` teaches the idiom for testing a typed failure**, and it does
  not compile: `attempt` with a nested error pattern is reported non-exhaustive
  (`pattern Err(_) not covered` for a type with one variant) unless the result
  is bound to an explicitly annotated `let` first — the error row is still
  unsolved when exhaustiveness runs.
- **`data-types.md`'s "Type aliases" is wrong**, per Tier 4.
- **`capabilities.md`'s permission example is a trap.** `read = ["./data/**"]`
  does not grant a path the program spells `data/foo.txt`: grants are matched
  as literal strings after only `\` → `/` normalization, so the `./` is
  significant. Two agents hit this independently. Worse, grants resolve against
  the *process* working directory rather than the package, so the same grant
  that works from the repo root fails after `cd`. For a CLI that takes paths
  from its user, no correct grant short of `**` exists.
- **`first-project.md` says a package compiles `src/`**; it compiles everything.
- **Nothing says a trait must be imported to satisfy a bound or to be called
  with a dot.** Given Tier 2, this was called the single highest-value missing
  sentence in the documentation.
- **Nothing says `Clock.sleep` cannot be interrupted** — and `clock_native.kh`
  and `concurrency.md` both say the opposite.
- **Nothing documents the stack limit**, so Tier 1 item 4 arrives as a silent
  death. `collections-and-strings.md` warns that `length` walks the list and
  that repeated `concat` is quadratic — cost, but not "past ten thousand your
  process dies".
- **Nothing documents what happens when a program fails.** `traps.md` is
  precise and correct about traps and says nothing about an unhandled `raise`
  escaping `main`.
- **Nothing shows a concrete row in type-argument position**, per Tier 4.
- **Nothing says record update syntax does not exist**, and the parse errors do
  not either — they say the brace is never closed.
- **Tuple projection is undocumented**; one agent never found out whether `p.0`
  exists and used `match` throughout.
- **The stdlib index writes "civil dates and offsets" and "exact `Decimal`
  arithmetic" as unlinked prose**, so `time` and `decimal` have to be guessed
  at by URL. There is no guide page for dates at all, and the guide's "Exact
  decimals" is eight lines showing only literals — no `add`, no `divide`, no
  `rounded`, no word about scale, for the type the positioning doc opens on.
- **The retrying cookbook's test snippet uses `assert`**, which is not in the
  page's import list. One word.
- **`examples/risk_analyzer` says "Khora has no `derive`"** in a doc comment.
  It does.

And the toolchain, from the newcomer:

- **`khora doc` drops impls on primitives and on effects**, so `String` — the
  type with the most methods anybody will look up — has no API page at all.
- **`khora fmt --check` is permanently red on Windows.** A correctly formatted
  file with CRLF endings reports `would reformat`, and `khora fmt` rewrites
  every line to LF. `--check` prints only the filename, so finding out why took
  a manual `diff` and an `od -c`. `testing.md` recommends it for CI.
- **`khora build . --out hello` on Windows writes a file with no `.exe`.**
- **`khora doc`'s defaults are hard-coded to this repository's paths**, `khora
  new` and `khora run` are absent from the docs, `[dependencies]` is
  undocumented, build artifacts land in `src/`, `RUST_BACKTRACE` is suggested
  to Khora users, and there are no "did you mean" suggestions.
- **`khora new` warns that the workspace does not list the new directory**,
  which is a warning about an edit the user was told not to make, for a problem
  that does not exist — everything works without it.
- **Module naming is inconsistent across the shipped examples**: `module main;`,
  `module app::main;`, and `khora new`'s `module scratch_new::main;`. A reader
  cannot tell which is idiomatic.

### What held up, unprompted

Recorded because it is evidence about the design, and because three of these
were called the best thing the writer had seen in any language.

- **Effects and capabilities disappeared into the background.** Every agent
  said some version of it. One `with { env, clock, reads }` block at the top of
  `main`, a `with { reads: FsRead }` on the two functions that need it, and
  nothing threaded and nothing global. Rows were inferred everywhere; not one
  agent wrote `'ef` or `'er` except in the one place it becomes a type
  argument. `unused-capability` caught a stale requirement left behind by a
  refactor, and was described as "a warning I did not know I wanted".
- **The fake-handler claim is true and it is four lines.** A `Clock` whose
  `sleep` is `fn _ => ()` turned a five-attempt exponential-backoff test into a
  sub-millisecond one; a `Clock` over a `Shared<Int>` drove a TTL sweeper by
  hand; `Random::seeded` pinned the jitter. No test runtime, no mode flag.
- **Shared state is correct under load.** 32 fibers × 500 `Shared::update` =
  exactly 16,000, five runs of five. 200 concurrent POSTs, 201 tasks, no
  duplicate or missing id. 400 concurrent GETs at 200-way parallelism, all 200
  OK.
- **The self-deadlock trap** — "this fiber is inside `Shared::update` on this
  cell, so it cannot also read it" — was called the best runtime error message
  the writer had seen.
- **Exhaustiveness checking helped every time and nagged never.** It names
  missing constructors including nested ones, and one agent never wrote a `_`
  catch-all in 1,275 lines.
- **The good diagnostics are very good.** `` `[a, b, c]` builds a `List`;
  import it from `std::core` `` infers intent from a literal. `` nothing in
  this expression raises `EnvError` `` corrected a wrong mental model in six
  words. `` `Pair` is not in scope here, so nothing is known about its fields ``
  explains why the consequence follows from the cause.
- **`derive(Ord)` uses declaration order**, so `Debug < Info < Warn < Error`
  fell out free and worked as a `Dict` key and as a `--level` floor with no
  code. The agent had written a `rank()` shim assuming it would not, and
  deleted it.
- **`fold_lines` is the right primitive.** 122,000 lines in 592 ms, constant
  memory, `\r\n` handled, and buffering never thought about once.
- **Cancellation works everywhere except `Clock.sleep`** — channel receives,
  nursery unwinding, `detach`. That is most of the hard part working.
- **`std`'s doc comments were called the best-argued library prose the reader
  had met**, each one naming the bug it exists to prevent. Which is the whole
  argument of phase 15, tested by somebody who did not know that was the claim.

### The order this gets worked in

Tier 1 first and in full — a wrong number and a hung process are the two things
a systems language may not do. Then tier 2, because `check` disagreeing with
`build` undermines every other tool. Then tier 3, because Khora's diagnostics
are its best feature and a lying one spends that credit. Tiers 4 and 5 are
ordinary work. Tier 6 is cheap and should be done alongside whatever it
documents, not batched.

### Where that got to

**Tiers 1, 2 and 3 are done**, in that order, each on a green baseline. The
test count went from 1,898 to 1,943.

Several of them were worse than reported once opened. `Decimal::divide`'s
saturation had four siblings — comparison, reading, printing and `truncated` —
and two more in `Int`'s own text conversions, found by testing the first. The
wrong-file attribution was reported against `khora test` and `khora build` had
it too. The duplicate-module check *existed*, with a passing test asserting it
produced an error, and nothing had ever read the field it produced it into.
Making the loop back-edge a cancellation point fixed two shapes the report had
listed as separate problems and one it had not found.

Three things came out of the work rather than the reports. Two are settled and
one is open:

- **`khora_drop` recursed per node**, so *releasing* a long list was
  depth-proportional even after walking one had stopped being — which is what
  capped `List::sort` in the tens of thousands, since a sort releases its
  intermediates rather than walking them. Now a per-thread worklist: the
  outermost free drains it and a nested one queues rather than descending.
  `List::sort` sorts a million.

  It was written down as a decision because it puts a check on the free path
  and that is the hottest path in the runtime. Measured rather than argued —
  building and freeing a million cons cells, three runs each, 40/41/43 ms
  before and 35/35/34 ms after. Faster: deep recursion has a cost of its own
  and a queue does not pay it. The check also never reaches the common case, a
  decrement that does not hit zero.
- **`Fiber::wait` returning early does not reproduce**, and on inspection was
  never happening. Both lines of the report's own reproducer are correct
  behavior, which is worth writing down because the reading that made them
  look wrong is a natural one.

  `cancel after 0ms: wait returned in 0ms, child finished=0` — the child's
  thunk is `fn () => sleeper(done)!`, and a `!` is a cancellation point
  *before* the call it marks. A cancel that lands before the child gets going
  stops it there, so the child really has finished, and `finished=0` means
  "stopped before doing the work" rather than "still running". `wait` returning
  at once is then right.

  `cancel after 200ms: wait returned in 3001ms, child finished=1` — by then the
  child is inside a straight-line `clock.sleep(3000)`, which is not a
  cancellation point, so it runs to its end and `wait` correctly waits for it.

  The one piece of evidence that would have settled it either way was the claim
  that the process takes another three seconds to exit after `main` is done.
  Timed: 3,060 ms total against 3,001 ms accounted for, three runs. Nothing
  outlives the wait. Checked separately by reading the child's state three
  seconds *after* `wait` returned, where it does not move.
- **An intermittent `khora-rt` failure** in the Linux repeat loop — the section
  that exists to catch races — at roughly one baseline in three.

**Tier 4 is done as well**, and needed four decisions rather than repairs.

- **Record update.** `{ ..old, field: value }`, which three people reached for
  unprompted before it existed. A new `..` token, a base on `Expr::Record`, and
  the four reference-counting passes taught to see it — every field the literal
  does not name is loaded out of the base and retained.
- **Interpolation shows.** `${n}` calls `Show` unless the hole already holds a
  `String`, through a compiler-written node rather than a method call, so
  interpolating something does not require importing the trait that prints it.
- **`type X = Y` is a wrapper you can build.** It was already distinct and had
  no constructor, no pattern and no field, so nothing could convert in either
  direction — a type nothing could inhabit. Rust's tuple struct now: `UserId(1)`
  in, `UserId(v)` out, `derive` working, `Show` printing `UserId(1)`.
  The cost is that Khora has **no transparent alias**, and `std::ai`'s
  `Embedding` — the tree's only use of the form — was one. Its doc comment said
  so and now says the truth; the wrapper is the better shape there anyway.
- **`Decimal` arithmetic stays by method**, with comparison by operator, and the
  guide now says so instead of showing eight lines of literals. Checked against
  Effect's `BigDecimal`, which does *everything* by function including
  comparison, because TypeScript has no operator overloading: Khora is ahead
  here rather than behind, and the inconsistency is it having more than the
  reference.

Also fixed: negative decimal literals (`-99.95d` was `negation: expected Int,
found Decimal`), the row-in-type-argument message (`Fiber<(), Oops>` now says
to write `{ Oops }`), and closure-parameter tuple inference, which the tier 2
work had already repaired.

Two tier 4 items each needed a decision rather than a repair, and both are
now built. The decision was the same one twice: **let the expected type reach
inside the lambda.**

- **A nursery or scope body can be an inline lambda.** Narrower than the report
  read — a capability from an *enclosing* function did reach inside a lambda.
  What failed was a lambda that must *introduce* one, because only its expected
  type says it should: nothing bound `nursery` in the lambda's scope, and names
  are resolved before types. An unresolved bare name inside a lambda now
  declares a local and records the evidence, which the checker binds from the
  hint's `requires` row.
- **A record literal takes its type from what expects it.**
  `Shared::modify(cell, fn n => { state: n * 2, result: n })` needed `Changed`
  imported although the source never names it. Two things were in the way: what
  travels with an import is walked through a type's *fields*, and `Shared` is
  opaque, so the walk reached nothing — it now also walks the signatures of the
  type's methods. And the walker declined to descend into a function type, on a
  reason that is right for "what does this value contain" and wrong for "what
  must a caller be able to produce". Two walkers now, one per question.

  A literal with nothing expecting it is still found by its labels alone, which
  `TypeMap::reachable`'s own note requires: a record literal must not *infer* as
  a type the file cannot name. Taking the type from an expectation is not
  inferring — the expected type already decided which record it is.

Tier 5 is done as well — `std`'s gaps, in five commits. Tier 6 is untouched:
what the docs promise. Several tier 6 entries were fixed in passing, because
the code they described changed underneath them.

**And the method should be kept.** Four agents, four days of nothing, four
programs that work and eleven defects nobody on this side had found — including
one that has been silently corrupting money since `std::decimal` was written.
Reading a surface finds what is missing. Only writing a program finds what is
wrong.

## Unboxed records, and the throughput goal behind them

Came out of asking how wide `Decimal` should be. The width turned out to be the
wrong question, and the right one is worth writing down.

### What was decided about `Decimal`

**One `Decimal`, with a 128-bit significand.** Not a family of sized suffixes —
`d32`, `d64`, `d128` — for four reasons. The conversion rules between members
are where the cost lands and every rule is a place a program surprises
somebody. `d64` would be a footgun rather than a choice, since nobody wants it
once `d128` exists and picking it for "efficiency" walks into the `align` trap
below. It buys one word per value behind a pointer that costs more than that.
And each member needs literal syntax, `Show`, `Eq`, `Ord`, arithmetic,
conversions and documentation.

Sixty-four bits fails **inside** the documented use case, which is what settled
it. `add` goes through `align`, which raises both operands to the larger scale:

    notional = 100000000.00d   // units 10_000_000_000, scale 2
    rate     = 0.000000000001d // scale 12

Adding them needs the notional at scale 12 — `1e10 × 10^10 = 1e20`, against a
ceiling of `9.22e18`. It traps. A hundred million dollars plus a twelve-decimal
rate is unremarkable finance and does not fit. "Eighteen significant digits is
every currency amount anybody transacts" is true about *amounts* and false
about arithmetic on them, because `mul` adds scales and `add` aligns them.

The significand becomes two `Int` fields with the arithmetic in the runtime,
the way `khora_decimal_divide` already does its intermediate in `i128`. No new
language type, so `numbers.md`'s objection — Khora has no 128-bit integer —
stops applying. `Float32` and `I128`/`U128` remain separate, narrower questions:
the latter on the *existing* rationale for fixed widths, which is representation
at a boundary rather than choice of precision.

**Built.** `Decimal` is `{ hi, lo, scale }` and every operation on the
significand is a runtime call. Three things came out of doing it:

- **A 128-bit answer cannot come back whole.** `ffi.md` allows only scalars and
  pointers across the boundary, because how a sixteen-byte aggregate returns is
  a decision LLVM makes for a struct type and rustc makes for a `repr(C)` one,
  and on x86-64 Windows they disagree silently — errata 35, which cost a day.
  So each operation **returns the low half and leaves the high one in a
  thread-local that `khora_decimal_high()` reads on the next line**: the shape
  `khora_spawn_capture` and `khora_spawn_take` already use, and safe for the
  same reason, since a fiber moves between threads only at a suspension point
  and a foreign call is not one.
- **Division needs two hundred and fifty-six bits.** A 128-bit significand
  times up to `10^38` is wider than any integer Rust has, so the runtime does a
  widening multiply into a pair of `u128`s and a shift-and-subtract division
  back out.
- **A clamp is not a limit.** Clamping a requested scale to thirty-eight made
  `divide(x, y, 100, HalfEven)` compute to thirty-eight places and label the
  answer as having a hundred — a wrong number wearing the right hat, which is
  the precise failure this type exists to prevent. It traps, and there is a
  test at both layers.

`0.01d` now desugars to `Decimal::of_parts(high, low, scale)` rather than
`Decimal::scaled`, because a literal significand can be wider than an `Int`.

### The question the width was standing in front of

**Trading-grade throughput is a goal**, and none of these widths is where the
performance is. A record in Khora is a heap object: sixteen bytes of header,
fields after it, passed as a pointer, reference counted. So

- a `Decimal` costs 32 bytes today and 40 at 128 bits, plus the pointer;
- an `Array<Decimal>` is an array of *pointers* to separate objects, so a price
  book is a pointer chase per element and a refcount touch per access;
- 32 → 40 bytes is noise beside that.

For comparison, Effect's `BigDecimal` is worse than it looks — a JS object
holding a `bigint` that is itself a heap object with a digit array, so roughly
80–120 bytes across two allocations, and every arithmetic result allocates a
fresh one. There is no path there to a flat array at all. That is not the bar
worth clearing.

**The optimization that matters is unboxing, not narrowing.** A small record of
scalars passed in registers and stored inline would make a price book
contiguous and refcount-free, and it would help `Decimal`, `Pair` and every
small record at once rather than one type.

What makes it plausible here: **a Khora record has no identity.** It is an
immutable value compared structurally, so whether it lives behind a pointer is
a representation choice the compiler may make without any program being able to
tell. That is the property most languages lack and the reason this is worth
attempting rather than merely wanting.

What it needs, in the order the questions arrive:

1. **A criterion.** All-scalar fields under some width, transitively; or an
   annotation. The transitive part matters — a record holding a `String` holds
   a pointer that still needs counting.
2. **`mut` fields are the exception.** A record with one has observable
   mutation, and passing it by value would lose the write. Either they stay
   boxed or the criterion excludes them.
3. **Code generation**: passed as an LLVM aggregate or exploded into fields,
   stored inline, no header, no `dup` or `drop` at all.
4. **`Array` is nearly ready.** `khora_array_new(len, fill, stride, boxed,
   glue)` takes a stride and a boxed flag, so the runtime can already hold
   elements inline. This is the largest piece and it exists — with two
   one-line assumptions that had to go, which `docs/errata.md` 81 records: the
   stride was refused unless it was 1, 2, 4 or 8, and the fill arrives as one
   word, which cannot carry a three-word element.
5. **The foreign boundary.** `docs/design/ffi.md` says an aggregate must not
   cross. An unboxed record is an aggregate, so either the rule is revisited
   deliberately or unboxed records are boxed again at the boundary.

### And `for` is waiting on it, which was not obvious until it was measured

The strongest argument for unboxing turned out not to be `Decimal` at all. It is
`for`, which is the most idiomatic construct in the language and 3.6× slower
than writing the same loop out. Measured over three million elements, release
build, `bench/iteration`:

| | |
| --- | --- |
| `for x in xs { total = total + x }` | 178 ms |
| the same as a `while` over `Cons`/`Nil` | 46 ms |
| `List::fold(xs, 0, fn (acc, x) => acc + x)` | 47 ms |

`for` desugars to a `loop` over `Step`, and `Step` is an ordinary ADT — so every
element of every `for` loop allocates a heap object, counts a reference up and
counts it back down.

**The third row is the one that settles what to do about it.** `fold` builds a
closure too and matches the hand-written loop exactly, so one closure per *call*
is free and it is the `Step` per *element* that is not. That rules out the fix
that looks obvious — desugaring `for` to internal iteration over a closure —
twice over:

- it would not help, because the closure was never the cost; and
- it cannot be written anyway. A closure captures by value and the checker
  refuses assignment to a capture, so `for_each(fn x => { total = total + x })`
  is rejected, and with it every loop body that keeps a running total. A
  desugaring that applied only to bodies which happen not to assign would make
  the cost of a loop depend on something invisible, which is worse than the
  3.6×.

The remaining routes are a type-directed `for` expansion after inference — which
takes `for` out of the front end and puts it in the middle of the pipeline — or
capture-by-reference for non-escaping closures, or unboxing `Step`. Unboxing is
the one that fixes everything shaped this way rather than `for` alone, and a
two-field variant returned in registers is exactly the case above.

Not scheduled. Written down because the throughput goal is new information and
it changes which of the numeric questions is worth answering first — the answer
is neither `d64` nor `d128` but the box around both.

### Where it got to — both halves built, still behind the flag

On by default, with `KHORA_UNBOXED=0` to turn it off, and the whole codegen
suite passes both ways: 703 of 703 either way. The five things the list above asks for are there,
and the two departures from it are recorded in `docs/errata.md` 81 and 82.

**The staging control has done its work.** `Fields::Scalars` existed so that
laying values out flat could be proved before ownership moved with them, and
the flag now decides with `Fields::Any`: a value held inline may hold counted
pointers, and
what it holds is counted by generated `kh$retain$T` and `kh$release$T` routines
rather than by a header it does not have. `docs/errata.md` 83 is the list of
places that had to learn the difference between *being* a reference and
*owning* one, and the shape of each mistake.

### The number the section was waiting on

`bench/iteration`, three million elements, release, the same four-core Linux
machine every measurement above was taken on:

| | boxed | held inline |
| --- | --- | --- |
| `for x in xs { total = total + x }` | 79 ms | **33 ms** |
| the same loop written out as a `while` | 18 ms | 19 ms |
| `List::fold(xs, 0, fn (acc, x) => acc + x)` | 19 ms | 20 ms |

**4.2x to 1.8x**, on the construct this section says is the most idiomatic in
the language. The `Step` is gone: no header, no pair of runtime calls, no store
and load per element. What is left of the gap is the `List` itself, which is a
pointer chase per element and stays one -- a recursive type cannot be held
inline, and nothing here proposes it should be.

Note that `for i in Range::Of(0, n)` went to *nothing* (errata's table in
`fa2850f`) while this goes to 33 ms, and the difference is the whole reason
`Fields::Any` had to exist: over a `Range` there is no pointer left in the loop
at all, and LLVM sees through it. Over a `List` there is one per element, and a
pointer per element is what a linked list is.

### What is left is two decisions, and neither is a defect

**One: does the flag become the default, and then go?** Half answered — it is
the default now, and the switch stays until the second half is.

Nothing found argues against the flip. The suite is green both ways, twice
over. Cold-building `examples/ledger_service` costs 14.3 s with values held
inline against 14.6 s without, and the executable is 10,383,640 bytes against
10,419,616 — so the change is not paid for in compile time or in size, it is
36 KB and a third of a second cheaper in both. There is no ABI to break
between Khora artifacts, because a package resolves to *sources* and the
criterion is decided once over the whole program's declarations; a library's
outward surface is the C ABI, where an aggregate is boxed to cross, which the
32 tests in `foreign` and `exporting` exercise with the flag on.

**What kept the switch is that all of this is one machine.** The baseline is
green on three platforms and this has been run on one, and layout is exactly
the kind of question that differs between them — `docs/errata.md` 35 is a
Windows x86-64 disagreement about how a sixteen-byte aggregate returns, which
cost a day. The widths here come from LLVM's own data layout rather than from
arithmetic, which is the right defense, but it is a defense that has not been
tested anywhere else.

So the default moved and the escape hatch did not: **`KHORA_UNBOXED=0` stays
until the baseline is green with values held inline on macOS and Windows**, at
which point there is nothing left for it to do and it goes. Until then it is
also what a bisect wants, since a miscompile can be put to the representation
or to the change that exposed it in one run.

**Two: how wide should the criterion be?** It is deliberately narrow, and every
part of it except the last is a number to raise with a benchmark:

- ~~**One variant may carry a payload.**~~ **Done, and half of what it promised.**
  Variants share their slots now, so `HttpError`, `DbError`, `IoError`,
  `ProcessError`, `CallError`, `Rule` and `Validated<A, Rejection>` are held
  inline — sixteen shapes in one ordinary program, and they are the types every
  fallible call carries.

  Slot `i` is that variant's field `i`: the field's own type where the variants
  agree about it, and a machine word where they disagree, since a slot cannot
  be three words under one tag and one under the next. **So
  `Result<Json, JsonError>` is still boxed, and `docs/errata.md` 86 is why it
  is worth knowing:** `JsonError` is a two-word record held inline, and that is
  precisely what stops the `Result` around it sharing slot zero. The two rules
  pull against each other, and removing the tension means laying a union out in
  *words* rather than in fields — a recursive layout rather than a comparison,
  and the next thing to do here if `Result` is judged worth it.
- **Three fields, four words**, counted transitively. Raising either widens
  what fits; both were chosen so that `Step` fits and a nest of records does
  not quietly become a memcpy.
- **Nothing recursive.** A pointer breaks a cycle, so `Node = { next:
  Option<Node> }` could in principle be laid out — but deciding that needs a
  fixed point over "which types are boxed", and the two questions define each
  other.
- **Nothing `mut`**, which is not a number and should not move. A record with a
  mutable field has observable identity, and that is about meaning rather than
  layout.

`Array<Decimal>` is contiguous now; `docs/design/ffi.md`'s boundary boxes an
aggregate to cross it, which is what the list above anticipated.

## Phase 15 — The Torvalds test

**A named standard the codebase has to pass**, after which it should be
something to point at rather than something to explain. Torvalds is shorthand
here for a specific set of instincts: strict about quality, consistency,
performance, organization and safety; hostile to cleverness with no reason
recorded; and hostile to noise.

This is not a rewrite. Every phase up to here made the language work, and the
work is sound — 13.6 audited it, ThreadSanitizer is clean, the baseline is
green on three platforms. What has not happened is anybody reading it as a
stranger would and asking whether it is *good*, as opposed to correct.

### What was measured afterwards, which narrows it further

The paragraph above says a `for` loop "allocates a heap object, counts a
reference up and counts it back down". **The first third is no longer true and
it changed nothing**, which is the most useful thing this argument has
acquired.

A loop hands its cursor over now, so the `Cons` reaches `List::next` unshared
and the `Step` is built in the cell it matched. Counted with
`khora_alloc_count` over a thousand-element walk: zero, where it was one an
element. On a four-core Linux machine, `bench/iteration`:

| | with the allocation | without it |
| --- | --- | --- |
| `for x in xs { total = total + x }` | 114 ms | 114 ms |

Removing a hundred per cent of the allocations bought none of the time. The
cost was never the allocation; it is the object *existing*. Per element the
reuse path still calls `khora_drop_reuse` and `khora_alloc_reuse`, writes a
header, stores two fields and loads them back, where the hand-written loop
loads a tag and two fields and adds.

Two things follow, and the second is the point.

**The allocation counters were a quarter of it.** Two atomic
read-modify-writes per allocation, which the reuse path pays as well -- so a
`for` loop that allocates nothing was still paying them twice an element.
Switched off unless a program asks, `for` goes 114 ms to 83 ms and
`std::net::http` from 53,907 requests a second to 59,058. That is a real
saving and it is *not* this section: it made the object cheaper to have, not
unnecessary.

**What is left is 83 ms against 18 ms**, and every remaining millisecond is
the `Step`. The gap has closed from 6.3x to 4.6x without touching it, which
is as far as making allocation cheaper can go: there is no allocation left to
make cheaper. Everything from here is the two runtime calls and the header,
and the only thing that removes those is not building the object.

### The finding that starts it, because it is not a matter of taste

**26% of the non-blank lines in `crates/` are comments.** 19,647 lines of
comment against 55,742 of code. Eight files over 200 lines have more comment
than code, and the worst is not close:

```
 70%   299 comment /  129 code   khora-perceus/src/lib.rs
 65%   208 comment /  111 code   khora-rt/src/lib.rs
 60%   229 comment /  150 code   khora-rt/src/heap.rs
 53%   291 comment /  257 code   khora-codegen-llvm/src/backend.rs
```

That is not a house style. A reader opening `khora-perceus` meets two and a
half lines of prose for every line of code, and the effect is the opposite of
the one intended: when everything is explained at length, nothing stands out,
and the comment that is actually load-bearing reads like all the others.

#### The rule that removes most of it, and it costs nothing

**History belongs in `docs/errata.md` and in the commit message. A code comment
says what a reader needs now.**

This repository already keeps `errata.md` for exactly the record of "what was
believed and turned out to be false", and it is one of the most useful files
here. A great many code comments re-tell that story at the site of the fix —
how the bug was found, what the first attempt was, what the symptom looked
like. All of it is worth keeping and almost none of it is worth keeping *there*.
Move it, leave a line naming the invariant and pointing at the entry, delete
the retelling.

Two more, in descending order of how much they cut:

- **A comment that restates the code is worse than none**, because it is a
  second thing that has to be kept true and the first thing to rot.
- **Length should be proportionate to surprise.** A paragraph above a
  three-line function that does what its name says is noise. The same paragraph
  above a line whose deletion silently reintroduces a heisenbug is the most
  valuable thing on the screen.

#### What must survive the edit

The naive version of this pass deletes everything and loses what is genuinely
good here, which is real. Explicitly kept:

- **`# Safety` contracts on every `unsafe`.** 13.6 is the reason and it is not
  finished — `khora-rt` alone has 180 `unsafe` blocks.
- **The argument for a decision a reader would otherwise "tidy away".**
  `#[inline(never)]` on `current::running` is the example: deleting the
  attribute compiles, passes, and reintroduces a fiber reading another fiber's
  cancellation flag. That comment is load-bearing and should be longer than the
  function.
- **Invariants that are not local** — the drop-glue key including its module,
  the reserved `which` values, the cancellation shield, why `Live` is a
  `BTreeSet`. A reader cannot derive these from the file they are in.

The test for each comment is one question: **would deleting this cause somebody
to make a change that compiles and is wrong?** If yes it stays and may grow. If
no it goes to the commit message.

#### 15.1, done

Every crate rewritten, code untouched, `cargo clippy --workspace --features
llvm --all-targets -D warnings` clean throughout. `crates/` went from 19,876
comment lines to 19,630 — which is a much smaller number than the framing above
implies, and the framing was wrong about where the problem was.

**The ratio was measuring the wrong thing.** A file that is mostly `pub`
declarations is *supposed* to be mostly comment, and `khora-perceus/src/lib.rs`
at 70% was not the worst offender but one of the better-documented files in the
tree. What actually needed cutting was concentrated and measurable:

  - 117 comment blocks of 15 lines or more that were **not** module
    documentation, totaling 2,254 lines — 11% of the comment lines, not all of
    them.
  - 473 paragraphs across 142 files opening with a bolded lede. Individually
    fine; at that density a tic, and the single most recognizable
    machine-written signature in the tree. Thinned where a paragraph was doing
    ordinary work, kept where it is a genuine warning.

The rule that removed the most was the one written above: narration goes to the
commit message. Retelling how a bug was found, what a comment used to say, and
restating a design document one line below the link to it.

**Six stale claims, which is the part worth the exercise on its own.** The
scheduler's module documentation said there was no work stealing, two hundred
lines above `steal`. `khora-rt`'s crate documentation said there was no
scheduler in it. `unify.rs` opened by describing a transition from phase 2 that
had finished. `khora-types/src/lib.rs` said row unification "arrives in phase
4", ninety lines above `Type::Row`. `khora-doc` and `khora-types/src/exports.rs`
still called the visibility keyword `export`, which 13.11 renamed. And
`parser/decls.rs` refused a bad `pub` with a diagnostic naming `export` — a
keyword the language does not have, at a reader looking straight at `pub`.

#### The defect underneath it, and the guard now in place

**Eighteen doc comments were attached to the wrong item.** Rust joins a
contiguous run of `///` lines into one comment for whatever follows, so a
summary written above an existing one — with no item between — merges the two
and leaves the *earlier* item documented nowhere. `khora-types/src/map.rs` had
four in a row: `is_shareable` and `is_opaque` had no documentation at all, and
`declares` carried three paragraphs about sharing.

It has no reliable syntactic signature — a stacked summary and ordinary wrapped
prose are the same two lines — so a detector for it is a one-off script that
needs a person to read the hits. What *does* catch it is `missing_docs`, which
fires the moment an item loses its comment.

**`#![deny(missing_docs)]` is now on twelve of the sixteen crates**:
`khora-codegen-llvm`, `khora-diagnostics`, `khora-doc`, `khora-fmt`,
`khora-lint`, `khora-lsp`, `khora-manifest`, `khora-mcp`, `khora-perceus`,
`khora-pkg`, `khora-rt`, `khora-toolchain`. Four are left, and the counts are
what the work would be:

| crate | undocumented public items | why it is not done |
| --- | --- | --- |
| `khora-db` | 5 | Not fixable. `salsa::input` generates `new`, a getter and a setter per field into an impl block of its own, and an `#[allow]` on the struct does not reach them |
| `khora-types` | 73 | Ordinary work |
| `khora-hir` | 170 | Ordinary work, mostly `ItemMap` and `Body` accessors |
| `khora-syntax` | 381 | Largely the generated AST layer, where a summary per accessor is close to worthless. Worth an `#[allow]` on that module and the lint on the rest |

### The rest of the review

| # | Dimension | What it means here |
| --- | --- | --- |
| 15.1 | ✅ **Comments** | Done — see above. Six stale claims and eighteen misattached doc comments fell out of it, and `#![deny(missing_docs)]` is now on twelve of sixteen crates |
| 15.2 | **Consistency** | One way to do each thing. Error construction, naming, module layout, how a crate exposes its queries. `std-surface.md` Finding 3 is the same problem one level up |
| 15.3 | **Organization** | Seventeen crates. Does each have one job, and could a newcomer predict which one a change belongs in? The answer for `khora-db`, `khora-syntax` and `khora-rt` is obviously yes; for others it has never been asked |
| 15.4 | **Function and file size** | `khora-types/src/check/calls.rs` and `khora-codegen-llvm/src/backend/driver.rs` are where the work is; both have grown by accretion. Long functions are where the reviewer's attention runs out |
| 15.5 | **Performance of the compiler itself** | Not the generated code — 12.7 measured that. Cloning in hot paths, `TypeMap` copied per file, quadratic scans in name resolution. Nothing here has ever been profiled |
| 15.6 | **Safety** | 13.6 closed the audit and left 28 `unsafe` blocks without notes and the scheduler unsanitized. This is the same list, finished |
| 15.7 | **Dead code and speculative generality** | Things built for a future that has not arrived. `[tasks]` is parsed and never run; `Halves` and `Chain` are public types that exist for one caller each |
| 15.8 | **Tests** | Whether they assert behavior or implementation. A test that pins the current output of a function nobody promised anything about is a brake, not a check |

### How it is run, and what "passes" means

**Crate by crate, in the order a stranger reads them.** `khora-syntax`, then
`khora-types`, then `khora-rt` — the first because it is where anybody starts,
the second because it is where the language actually lives, the third because
it is the one with the `unsafe`.

**Findings recorded, not fixed in place.** The review produces a list and the
list is worked; a review that edits as it reads produces neither a clean
codebase nor an honest account of what was wrong with it.

**Three mechanical aids, each an afternoon**, because a standard nobody can
measure drifts back within a month:

- the comment-ratio report above, run over the tree and printed per file;
- a check that every `unsafe` block carries a `# Safety` note;
- a function-length and nesting-depth report.

None of them is a gate. They are for finding the places worth a person's
attention, which is the only thing a metric is good for here.

**Done means**: an experienced reviewer who has never seen Khora can open any
crate, and every comment they meet earns its space, every file is where they
would have guessed, and nothing makes them ask "why is it done that way" and
find no answer. That is a judgment and it should stay one — a rubric that
could be automated would be a rubric that could be gamed.

### Why this is a phase and not a chore

Non-negotiable 6 says a language with no libraries loses, and A6's answer is
that libraries get written in Khora by people who are not us. The first thing
any of those people will do is read this repository — to see whether the
compiler is something they can trust, and whether a bug they hit is something
they could fix themselves.

A codebase that is 26% comment, where the comments are a diary, answers that
question badly no matter how good the language is.

## Phase 16 — The 1.0 audit, and the four things it found that were not on the list

`docs/design/compatibility.md` § "What 1.0 requires that does not exist yet"
names three open items: a stability tier for `std`, package identity, and
editions-if-needed. That list was written by asking *what has this project
decided not to decide*. This phase is what came back from asking the other
question — **what is already shipped, frozen by the tag, and wrong** — in two
passes that were not looking for each other's findings: a direct audit of the
freeze surfaces, and five agents given only the public documentation and told to
write real programs.

The list was good. It was also answering the wrong question, and the difference
is worth stating because it decides how the remaining time is spent: **nothing
below is a feature that is missing. Everything below is a promise that is
already made and is not true.** A stability tier can be designed after 1.0 slips;
a security control that is documented, tested and wired to nothing cannot be.

### The one that is a wrong answer

**16.6 A shared variant slot could hold a pointer under one tag and an integer
under the other, and the release plan had one answer for both.** Seventeen
lines, `khora check` clean, `khora build` clean, and the program dies with
`SIGILL` -- on the **success** path:

```khora
pub type Currency = | USD | EUR;

pub type Bad =
  | Currencies(left: Currency)
  | NoLines(id: Int);

fn work() -> Int raises Bad { 5 }

pub fn main() -> Int {
  match attempt(fn () => work()!) {
    Result::Ok(v) => { print("ok ${v}"); 0 },
    Result::Err(_) => { print("err"); 1 },
  }
}
```

`KHORA_UNBOXED=0` prints `ok 5`. So this is a regression in the two commits
that flipped values-held-inline to the default and taught variants to share
their slots, and the escape hatch that "has nothing left to do" once macOS and
Windows are green is currently the only thing standing between this shape and a
crash.

**The rule that admits a disagreeing slot is right about reading and wrong
about releasing.** `slot_words` lets two variants share a word when neither
side is an aggregate laid out flat, because a pointer goes in as its address
and an integer as its bits and both come back out at one width. The
reference-counting plan does not get to consult the tag: it plans a slot from
its static type. So `Result<Int, Bad>` with `Bad` boxed is one slot that is an
`Int` under `Ok` and a counted pointer under `Err`, released the same way for
both -- and the release ran a decrement through the integer `5`.

A boxed ADT reaches that slot *precisely because it is boxed*: one word, and it
fails the "is this laid out flat" test on the grounds that it is a pointer.
Every guard in front of the slot was about inline aggregates, and nothing asked
the question the plan actually needs answered. One line, and the shape now
refuses to share:

```rust
let counted = self.counted(first);
if here.iter().any(|t| self.counted(t) != counted) {
    return None;
}
```

The bisect is worth keeping, because three of its four legs look like the
fourth: a direct `match` on the same type is fine, an `Int` field in place of
the enum is fine, and a *single*-case `Bad` is fine. Only two carrying cases
with a boxed error reach it. `Result<Json, JsonError>` was already boxed for a
different reason -- errata 86 -- which is why nothing in `std` tripped over it.

**It costs the benchmark nothing**, which was the open question: the fix boxes
strictly more, so `bench/iteration` was re-run both ways. 38 ms held inline
against 82 ms boxed, where the numbers above this section were 33 and 79 on a
quieter machine -- the same 2.2x, and the shapes the section is about are
untouched, because `Step` has one carrying variant and a slot no variant
disagrees about. What loses its inline layout is exactly `Result<scalar,
boxed>`, which was being laid out wrongly.

**What this says about 16.4 and about the flag.** The roadmap's own argument
for keeping `KHORA_UNBOXED` was that layout is the kind of question that
differs between platforms and this had been run on one. That was the right
instinct and the wrong reason: the defect is not a platform disagreement, it is
plain wrong on the machine the work was done on, for a shape no test in the
tree has. `Result<Int, E>` over a user-declared error enum is not exotic --
it is what `attempt` produces every time somebody calls it -- and the first
person to write one outside this repository found it in an afternoon.

### The one that changes the release date

**16.1 `[permissions] default = "deny"` grants everything.** A manifest whose
entire permissions table is that one line reads `/etc/hostname` and prints it.
`reference/manifest.md` calls it "the strict posture: one line, set once, and
every capability after it is a deliberate edit."

`granted_source` (`khora-cli/src/main.rs:2133`) reads `permissions.fs`, `.env`
and `.network` and **never reads `permissions.default`**. When all three are
absent it returns `None`, which leaves the permissive checked-in
`std/grants.kh` in place; a category that *is* absent while others are present
falls back to `**` and `*`. So the strict posture is inert in both directions.

**What makes this the entry worth reading twice** is not the bug, which is four
lines. `Permissions::grants(category)` in `khora-manifest/src/model.rs:614`
implements the rule *correctly* — an unlisted category falls back to `default` —
and its only callers are ten assertions in `tests/permissions.rs` and
`tests/inherit.rs`, including `assert!(!strict.grants(Category::Fs))` and
``assert!(!permissions.grants(Category::Fs), "`default = \"deny\"` came too")``.
The tests pass. The logic is right. Nothing in a build calls the function.

That is the failure mode 13.x already caught once and wrote a gate step for —
"a cited test that could pass having proved nothing" — recurring on the security
boundary and failing open. `scripts/check-cited-tests.sh` checks that a named
test exists. It cannot check that anything calls the code the test covers, and
this is what that gap looks like when it lands somewhere that matters.

Two things ride along, found while confirming it:

- **`std::process` bypasses every `fs` grant.** ✅ In one program, with
  `read = ["./data/**"]`: `read_text("/etc/hostname")` was refused and
  `checked_output("cat", ["/etc/hostname"])` returned the file. There was no
  `process` permission category, so holding `Process` was unbounded authority.

  Fixed by adding one: `[permissions] process = ["git"]`, a list like `env` and
  `network` because there is one kind of access and nothing to split, matched
  by name with `granted_name` because a name is what the caller writes.
  `Process::real()` consults it and raises `ProcessError::Denied`, a fourth case
  for the reason `IoError::Denied` is a third one -- `NotStarted` sends the
  reader to their `PATH` and `Denied` to a line in a file they own. A refused
  `cat` is now refused; `default = "deny"` covers it with no key written.
- **The audit does not descend into a permission category.**
  `audit.rs:99-106` maps `fs`, `network`, `env` and `extern` to `Schema::Open`.
  `[permissions.fs]` with `read`, then `env` and `extern` written under it,
  puts two grants in a table where they mean nothing and `khora check` reports
  `no errors`. The unknown-key audit that catches `[packge]` — with a message
  that says "this program is running unsandboxed" — stops one level above the
  place that sentence is about.

### The two soundness holes

**16.2 A capability escapes its handler's scope.** ~~Eighteen lines:~~

```khora
fn leak() -> (() -> String) with { store: Store } {
  fn () => store.get("k")
}
```

The returned closure is typed with an **empty** capability row, is called in
`main` outside any `with`, and invokes the handler.

**Investigated and withdrawn: the compiler is right and the documentation
overclaims.** A closure that reads a capability captures it, because a `with`
block is a block of `let`s and a capability is an ordinary binding -- which is
what `effects::a_captured_capability_is_the_one_in_scope_where_the_closure_was_written`
has always asserted, deliberately, with the reasoning written next to it. The
captured binding is reference-counted, so the closure keeps its handler alive
and the empty row is *honest*: a closure that owns what it needs needs nothing
from its caller. Typing it `with { store: Store }` instead would force every
combinator that takes a callback to be row-polymorphic, which is the cost
lexical resolution exists to avoid.

The use-after-free the entry projected does not exist either. A `Scope` carried
out of `scoped` was run against its region:

```khora
fn leak() -> (() -> ()) with { scope: Scope } {
  fn () => scope.defer(fn () => print("finalizer"))
}
pub fn main() -> () {
  let escaped = scoped(fn () => leak());
  print("the scope has ended");
  escaped();
}
```

It printed in the order `the scope has ended`, `finalizer` -- the region was
still alive, because the closure held a reference to it, and its finalizers ran
when that last reference went. `khora_region_defer` fatals on a released
region and did not fire. The control with no capture runs its finalizer at the
end of the block, as documented.

So what is actually wrong is two sentences that describe a stricter language
than this one:

- `reference/capabilities.md:164` -- "the operation runs when the call is
  evaluated, inside the block, and not later through a deferred effect value
  that outlived its handler". The direct-style argument is right; the second
  clause promises an escape analysis that does not exist and should not.
- `reference/memory-and-resources.md:46` -- "a region is released **when the
  block its binding is in ends** -- on every way out of that block". It is
  released when the last reference to it goes, which is the end of the block
  *unless something captured it*. That exception is the whole of this entry and
  is worth stating, because it is also how a fiber holds a scope that outlives
  the call that spawned it.

Both are documentation fixes. Nothing in the compiler changes.

**16.3 Coherence is per-file, not per-program.** ✅ Two `impl Label for Int` in
one file are correctly rejected. In two modules of the *same package* both were
accepted, `check` said `no errors`, and the program silently took one.

Fixed by `queries::impl_homes`, a query over the `SourceRoot` that maps each
`(trait, type, home)` to the one file that keeps it -- the file whose path sorts
first, so which of the two is reported does not depend on the order the files
were read in -- and `queries::coherence_errors`, which reports the others. It
runs per file so the error renders against the module it is in, and it is in
`diagnostics`, so `khora check` and `khora build` both refuse it rather than
one of them.

D6 says "Rust's coherence rules", and `associated-items.md` rests `Schema::Spec`
resolution on **one impl per (trait, head)**. That rule holds within a file.
Package identity (10.2) is already named as what the orphan rule waits for, and
it is worth being exact that **10.2 would not fix this**: the two impls here are
in one package, and the check that is missing is a global one over the program's
own modules rather than anything about package boundaries.

### The gate cannot see the thing it is protecting

**16.4 `khora-rt`'s tests do not compile in release.** `coro::resuming_now()` is
`#[cfg(debug_assertions)]`; `soak.rs` calls it unconditionally at 423, 520, 524,
827 and 830. It is not instrumentation — it backs the closing assertion of both
adversarial tests:

```rust
assert_eq!(crate::coro::resuming_now(), 0, "a worker is still inside a fiber\n{context}");
```

So `cargo test -p khora-rt --release` fails with five `E0425`s, and `khora-rt`
is the only crate in the workspace that does. `scripts/baseline.sh` runs
`cargo nextest run --workspace` in debug, and clippy is `--all-targets` in debug
too, which is why five years of green said nothing about it.

The consequence is the finding rather than the compile error, which is one
`cfg`: **the adversarial scheduler tests have never run optimized**, and an
optimizer reordering the accesses they are about is the reason to run them.
`a_long_soak_over_many_seeds` and `fibers_at_scale` are `#[ignore]`d and appear
in no workflow or script, so they run only by hand, and only in debug.

### What the freeze covers that nobody has audited

`compatibility.md`'s breaking table freezes six surfaces. The `std` audit
(13.11) covered one of them. The others:

| Surface | State |
| --- | --- |
| `std` signatures and behavior | Audited for *coverage* in 13.11 — every item documented. Never audited for *truth*: `print`'s own comment says it should be an effect and is not; `http_native.kh:1485` tells a reader to design around per-fiber trap containment that `traps.md` says does not exist and forbids; `core.kh:5452` states siblings are canceled on first failure where the limitations page measures that as arbitrarily late. 695 public items, 6,343 lines of `///`, 50 never-compiled code blocks, four falsehoods found by accident. |
| Manifest keys | `[build] target` and `plugin` are documented as working and read by nothing — `target` silently produces a host binary, and `plugin` is `project.md` §4.1's sandbox boundary. This is `edition = "1999"` a second and third time, except documented as functional. `fs` means a `{read, write}` table under `[permissions]` and a list under `[workspace.policy]`, and the reference shows the list form for both. |
| Language syntax | `docs/grammar.ebnf` — 210 lines, served to MCP clients and mirrored into the public reference — is missing `derive`, `\|\|>`, record update, backtick strings and `extern`. Nothing checks it against the parser. |
| CLI flags | `khora lex` and `khora parse` are unhidden top-level commands that print `SOURCE_FILE@0..51` / `MODULE_DECL` / `NAME_REF`. The same table freezes CLI meanings and declares compiler internals unstable. |
| Lockfile format | Versioned, forward-refusing, with a clear message. **The one surface that is ready.** |
| Environment variables | Not in the table at all. 34 are read. `KHORA_FIBERS` changes observable behavior by 180x under cancellation and `KHORA_UNBOXED` changes value representation, so two of them are semantics rather than configuration. |

And the freeze has no escape hatch in either direction: there is no
`unstable`/`preview`/`experimental` marker at any level — keyword, attribute or
manifest — and no reserved-for-future keywords, so with no editions mechanism
every future keyword is a breaking change. Reserving a handful costs nothing
today and is impossible afterwards.

### What structured concurrency actually does, measured

**16.8 Canceling the fiber inside `Router::listen` aborts the process, and
that is the only shutdown the documentation leaves you.** Found by an agent
building a job service against the public pages, and reproduced here.

There is no `std::process::exit` and no signal API -- `deployment/linux.md`
says so -- so a service that stops itself has to run `listen` on a fiber and
detach or cancel that fiber when a route sets a flag. With connections in
flight that aborts: 200 jobs at 32-way concurrency, `/shutdown` at 400 ms, one
process and a fresh port per round, **5 rounds out of 5, exit 134**, on

```
khora runtime: a cancellation reached a fiber's root, which cannot absorb one
yet; see docs/design/fibers.md
```

The agent measured 10 of 11 and also got one hang out of three from
`cancel` then `wait`. Moving the detach *after* the drain -- close the channel,
wait the workers, then detach -- is clean 3 of 3 here and 10 of 10 there.

**The hole is narrower than the message reads.** A plain fiber in a `loop`, a
fiber running a `bounded_nursery` with two live children, and a fiber whose
body catches every case in its row are all detached cleanly while running. It
takes the serving path to reproduce, which is where the bisect has to start.

**Two documents disagree about whether this is built.** `design/fibers.md` §2
says "a fiber root that absorbs a cancellation -- *built*", and "a cancellation
stops *that fiber* rather than the program". `khora-rt/src/cancel.rs:86` says
the opposite in its own comment: "On a spawned fiber it is a *hole* ... which
needs the spawned thunk to return a tagged value ... `docs/design/fibers.md`
calls this out as the piece 5.3 has not built yet." The three experiments above
say the design doc is right in general, so `cancel.rs`'s comment is describing
a case that no longer covers what it says it covers -- and one of the two has
to be rewritten with the boundary in it.

Reported in `reference/concurrency.md` and `cookbook/http-service.md` in the
meantime, because a reader following those pages today writes the aborting
shape.

**16.7 The nursery's promises are order-dependent, and two of them are not
kept.** Written by an agent building a job runner against the public
documentation, and every number below is over 20-25 runs on both backends.

> **Investigated 2026-09-09; not started.** The diagnosis, so the next session
> does not redo it. Cancellation in this runtime is two halves: a flag, and a
> `!` that reads it and unwinds. `Channel::receive` is the worked example --
> `khora_channel_receive` returns `false` when `stopping()`, the Khora side
> answers `None`, and the `!` on its `raises 'er` row does the unwinding. The
> park itself is `park_until_moved`, which enrolls a condition variable with the
> fiber *and* takes a 250 ms `LOOK_AGAIN` timeout to close the race.
>
> `Completion::wait` (`fiber.rs:102`, and `Done::wait` at `:308`) does none of
> that: it blocks on a `JoinHandle` or a latch with no flag check and no
> timeout, which is the whole bug. Both `khora_fiber_join` and
> `khora_fiber_wait` go through it.
>
> The two halves are not equally hard. **`Fiber::join` needs no API change** --
> it is already `raises 'er`, so it already has a `!` to unwind at, and the fix
> is entirely in `Completion::wait`. What has to be decided is what `join`
> returns on the canceled path: `khora_fiber_join` hands back a `which` tag
> and a word, and a benign word for a boxed `A` is a null the caller holds
> until the `!` unwinds -- which needs checking against `khora_drop` rather
> than assuming.
>
> **`Fiber::wait` needs the row.** `pub fn wait(self) -> ()` has no `!`, so
> there is nowhere to observe the flag; it wants `Channel::receive`'s shape,
> `pub fn wait<'er>(self) -> () raises 'er`. That is a breaking change and
> costs almost nothing: the only caller in the tree is
> `packages/postgres/src/pool.kh:178`, and that one is `Fibers::wait`, a
> different function.

- **A fiber parked in `Fiber::wait` or `Fiber::join` cannot be canceled, and
  then runs its body to completion anyway.** Cancel at 100 ms against a 2000 ms
  child: the cancel lands after 1952 ms on threads and 1984 ms on the
  scheduler, with the child's body completed, in 20 runs out of 20 on both. The
  control with no child stops in 0-2 ms. `reference/concurrency.md` says
  `Channel::send` and `receive` "are the only two operations in `std::core`
  with no bound on how long they may wait"; `wait` and `join` are equally
  unbounded, are not cancellation points, and carry no row that would say so.
  Any overall-deadline pattern is built on this, and does not work.
- **"The first failure cancels the siblings" holds only when the doomed child
  was adopted first.** Twelve children, failure at 10 ms: adopted first, 11 of
  11 siblings canceled in 2-8 ms; adopted in the middle, 52% of runs cancel
  nothing at all; adopted last, **0 of 11 canceled in 25 runs out of 25** --
  everyone completes and the nursery returns its count 421 ms later. A nursery
  reaps handles oldest-first, so a failure behind a slow sibling is invisible
  until that sibling finishes. The limitations page says "The group does
  collapse"; it does, eventually, and `std`'s own comment said so without the
  qualifier until this entry.
- **A bounded nursery starts children after a sibling has already failed** --
  a median of 6.5 of the 10 remaining, with work continuing 406 ms past the
  failure.
- ~~**`bounded_nursery(0, ..)` is silently unbounded.**~~ Reported as a bug and
  it is not one: `nursery()` *is* `bounded_nursery(0, body)`, so zero meaning
  "no limit" is the design. What is true is smaller and still worth fixing --
  nothing says so where a caller computing a limit would look, and
  `Channel::bounded(0)` documents its clamp to one in the same library, so the
  two spellings of "0" mean opposite things. A negative limit behaves as zero,
  which is also undocumented.

  Worth keeping as an entry because it is the one finding in this phase that
  did not survive being checked, and the check was one `grep` into `std`.

**And one the documentation is wrong about in the safe direction.** The
channel fan-in serialization the reference cites as the reason it cannot offer
`race` or `timeout` -- "two 2000 ms fibers take 4.8 seconds that way against
2.8" -- **does not reproduce**: 2072 ms by channel, 2105 ms by handles, 2122 ms
by `join_all`. So the combinators are being refused on evidence that has
expired, which is worth as much as the other direction: a promise nobody can
rely on and a feature nobody needs to withhold are the same kind of mistake.

### `std::json` accepts documents no other parser will

**16.8** Leading zeros -- `01`, `007`, `-01` -- parse, and re-emit verbatim, so
`encode(parse(x))` can produce output every other JSON implementation rejects
and `{"price": 007}` decodes as a price. Unescaped control characters inside
strings are accepted too. The rest of the number grammar is conformant, which
is what makes these look like oversights rather than a position.

**`Decimal` came out of the same session unmarked**, and that is worth
recording because it is where the effort went: every rounding mode at every
exact half in both signs, `1/3` and `1/7` to 38 places, comparison across a
2^127 significand against 1e-38, all eight overflow trap sites, and
`Int::of_string` at the boundaries, all checked against Python's `decimal` and
all exact. The saturation bug the docs confess to is fixed. Money is the thing
this language most needs to be right about and it is right.

### The diagnostics regression, which is small and reads badly

**16.5 Every entry-point check is invisible to `khora check` and blames a
standard-library file.** All six live in
`khora-codegen-llvm/src/backend/entry.rs` (196, 203, 210, 217, 241, 372) and
report with `TextRange::empty(0.into())` — offset zero of whatever file sorts
first, which is `std/clock_native.kh`. Three lines is enough:

```khora
module minrepro::main;

fn main(x: Int) -> () {}
```

`khora check .` says `no errors, 1 warning(s)`. `khora build .` says

```
error: `main` cannot take parameters yet; command-line arguments arrive with the standard library
 --> /general/khoralang/std/clock_native.kh:1:1
  |
1 | module std::clock;
```

A package with no `main` at all is `no errors` to `check`, and its build
failure additionally carries seventeen spaces of Rust source indentation into
the terminal. Tier 2 (`check` disagreeing with `build`) and wrong-file
attribution are both recorded in Phase 14 as found and fixed; both are live
here, on the first program a newcomer writes wrongly.

`report_manifest_warnings` has the same shape: one call site,
`khora-cli/src/main.rs:701`, inside `check_one`. `build`, `run`, `test`, `bench`
and `doc` never print a manifest warning.

### 16.9 `khora run scratch.kh` built into the toolchain's own directory

Errata 56 fixed this shape once, for `khora build --lib` inside a package: the
entry point was "the first input containing `fn main(`", `inputs` carries the
standard library as well as the program, and which file sorts first depends on
where the package happens to live. The fix compared each candidate against the
package root.

**Outside a package that comparison was `true` for everything**, because there
was no root to compare against -- so a bare file went back to searching `std`,
matched `/// pub fn main() -> Int {` in a *doc comment* in
`std/config_native.kh`, and built and ran `/…/std/config_native`, leaving an
executable and an object file in the toolchain's own directory and naming them
in every later diagnostic. `khora test` had the same shape one function over,
still on the unguarded `inputs.first()`.

With no package, the file the user named is the only thing that is theirs.
Three details came out of fixing it: the comparison has to canonicalize both
sides, or `scratch.kh` and `/home/me/scratch.kh` are one file that compares
unequal; the output directory has to be `.` rather than the empty path, or the
artifact is a bare name that `Command::new` looks up on `PATH` instead of the
directory it was just written to; and the `fn main(` search is a text match
that a doc comment satisfies, which is what made `std` a candidate at all.


### 16.10 The allocator was the platform's, and the platform was carrying the design

`khora_alloc` is one allocation per Perceus object, so libc's `malloc` *was*
the hot path -- and Rust's default global allocator is the system one. glibc
gives each thread an arena; musl's `mallocng` does not. Measured on
`bench/service`, medians of three, `failed 0` throughout, four cores with the
load generator competing, so the ratios are the result and the absolutes are
not:

| threads | glibc | musl |
| --- | --- | --- |
| 8 connections, before | 37,886 | 17,126 |
| 8 connections, after | **41,088** | **33,279** |
| 64 connections, before | 70,740 | 19,567 |
| 64 connections, after | **74,005** | **65,144** |

One `#[global_allocator]` in `khora-rt`, which is linked into every generated
program and -- through `khora-codegen-llvm` -- into the compiler as well. The
libc gap closes from **3.6x to 1.14x**, glibc *gains* 4.6% rather than paying
for it, and `examples/core_demo --release --no-cache` compiles in 5,940 ms
against 8,946. 2,524 tests pass, the leak and allocation-count assertions
included.

**It is not a musl fix.** musl removed a cushion glibc was providing, and
underneath was a language allocating once per object through whatever the
distribution happened to install. A language whose throughput depends on which
Linux the user chose has two numbers and publishes one.

**And the scheduler is untouched by it**, which is the useful negative result:
35,678 against threads' 74,005 on glibc, 27,843 against 65,144 on musl, still
falling from 8 connections to 64 on both. Whatever is wrong there is its own.

### 16.11 Three wrong measurements from one stale file

`cargo build -p khora-cli` compiles `khora-rt` as an *rlib*. `libkhora_rt.a` --
the archive every generated program links -- is produced only by
`cargo build -p khora-rt`, and nothing rebuilds it when the toolchain is built.

It was fourteen hours stale, and that one fact produced three separate wrong
answers in a single session: a program declaring a counter failed to link
against it; the allocator benchmark above was first run with a glibc runtime
that did not contain the change, which read as an 11% regression and was
reported as one; and a fix was written for the diagnosis that followed --
`lto = true` deleting the symbol -- which was false, as removing the keep-alive
and rebuilding from scratch shows.

`scripts/check-runtime-symbols.sh` compares the 33 symbols
`khora-codegen-llvm`'s `runtime.rs` declares against what the release archive
defines, and rebuilds it when absent. That catches a missing symbol. It does
**not** catch a present-but-stale archive -- the one that produces a believable
number rather than an error -- and the real answer there is packaging: the
staticlib should be built by whatever builds the compiler, so it cannot lag.


### 16.12 `HEAD` and `OPTIONS` were answered with 400 Bad Request

`Method::of` knew five verbs; `parse_request_line` returns `None` for a verb it
does not know; `Connection::understood` answers `None` with
`400 malformed request` and closes. So every `std::net::http` server ever
started answered `HEAD` -- what a cache, a health checker and `curl -I` send --
by calling the client malformed. `OPTIONS` got the same, which means no Khora
service could be called from a browser on another origin *at all*: the CORS
preflight is an `OPTIONS`, and a 400 to the preflight fails the request before
the real one is sent. Nothing in the library or the docs said either.

Both are now answered without being mounted, because a router that requires
every path to be mounted twice is a router that is wrong for everyone who
forgets.

- **`HEAD` runs the `GET` handler and sends the headers alone.**
  `Response::head_keeping` is a separate function rather than
  `rendered_keeping` with the body cleared, because `Content-Length` here is
  the length of the body a `GET` *would* have sent -- clearing the body first
  computes it as zero, and a client believes it. A route mounted `HEAD`
  explicitly still wins.
- **`OPTIONS` answers 204 with `Allow`**: the mounted methods, plus `OPTIONS`
  and -- wherever `GET` is mounted -- `HEAD`, since the router answers those
  whether or not anybody mounted them, and an `Allow` that omits them is a lie
  a client acts on. A path nothing mounts is 404 rather than a 204 with an
  empty `Allow`: "this path allows nothing" and "there is no such path" are
  different answers.

`Router::head` and `Router::options` mount each one explicitly, for the two
cases the defaults cannot serve: a resource whose validators are cheap and
whose body is not, where the fallback's cost *is* the request; and a preflight
that has to carry `Access-Control-Allow-Origin`, which the default cannot send
because the library has no way to know which origins a service trusts, and
"none" and "any" are both wrong. An explicit mount replaces the default rather
than adding to it -- so a mounted `OPTIONS` also owns the `Allow` header.

Asserted end to end against a real socket in
`crates/khora-codegen-llvm/tests/http.rs`. `HEAD` matches the `GET` answer
header for header, and a second request down the same connection is what shows
the body was never written rather than merely unread -- the failure mode a
`HEAD` with a body produces is the *next* answer being garbage.

**And the request limit was unreachable through the router.**
`Connection::holding` has taken a size since it was written, but every path
from `Router::listen` went through `Connection::over` and its 8 KB, so a
service accepting a JSON document or a form larger than that had to abandon the
router and write its own accept loop -- and nothing said so. `Router::holding`
and `Router::answer_on_holding` make 8 KB a default a caller can disagree with
rather than a limit of the router.


**And three more, found by auditing the documentation rather than the code.**
The `Method` comment still read "the five verbs this server routes on", and
went on to say that `HEAD` and `OPTIONS` "are answered by the server rather
than routed to a handler, and a method nobody can mount a route for is not
worth a case here" -- sitting directly above the two variants it denies, in the
commit that added `Router::head` and `Router::options`. Four more counts of
five, one of them in `Router::on`'s own doc.

Two of the three were code:

- **`Router::answer_on` passed `default_limit()` rather than `router.limit`.**
  It is the public entry point for embedding the router in somebody else's
  accept loop -- which is to say it is the entry point `Router::holding` was
  written for -- and it was the one path on which `holding` did nothing.
  `Router::listen` and the TLS forms were always correct, so nothing failed;
  the caller simply got 8 KB back and no indication of it.
- **The 405's `Allow` and the `OPTIONS` answer's `Allow` disagreed.** One was
  built from the mounted methods, the other from the mounted methods plus the
  two the router answers unmounted, so `/tagged` replied `Allow: GET` to a
  `POST` and `Allow: GET, HEAD, OPTIONS` to an `OPTIONS`. One router, one path,
  two answers, and the argument for adding them to the second -- an `Allow`
  that omits a method the router answers is a lie a client acts on -- is
  verbatim the argument for the first. `Router::answerable` is the one list
  both read now, and the test asserts the two headers are the same string
  rather than that each contains what it should.

Neither is the kind of defect a test written alongside the fix catches: the fix
and its test agree about what to check, and what disagreed here was a sentence.
Both were found by reading prose against code, which is the argument for doing
that as a pass of its own rather than trusting a commit to have been internally
consistent.

### 16.13 A server cannot restart on its own port for a minute

`listen_on` calls `socket`, `bind` and `listen`, and never `setsockopt`. There
is no `SO_REUSEADDR`, so the kernel refuses to bind a port that still has a
connection in `TIME_WAIT` -- and `TIME_WAIT` lands on whichever side closed
first, which for this server is every `Connection: close`, every 413, and every
client that stopped talking and hit the ten-second deadline.

Measured on `examples/link_shortener`, which is the difference between the two
cases rather than an assertion about one:

| the last connection was closed by | restart on the same port |
| --- | --- |
| the client (an ordinary keep-alive `GET`) | binds |
| **the server** (`Connection: close`) | **fails to bind for ~60s** |

So an ordinary deployment -- stop the process, start the new one -- fails
whenever the old one served a client that asked to close, which is any browser
navigating away and anything sending `Connection: close` at all. It is the one
defect on this page that every user hits and none of the tests did, because a
test suite starts a server on a fresh port and a deployment does not.

What comes back is not a diagnosis either:

```
khora: `HttpError` reached the entry point and nothing handled it
```

`SO_REUSEADDR` before `bind` is the fix on Linux and macOS. **Windows is not
the same call**: `SO_REUSEADDR` there lets an unrelated process bind a port
this one is already listening on, which is a hijack rather than a convenience,
and the option that means what Unix means is `SO_EXCLUSIVEADDRUSE` plus not
setting `SO_REUSEADDR` at all. Three files, two behaviors, and a note in
`socket_windows.kh` saying why it differs -- which is the shape of decision
this page exists to record rather than to have taken quietly.


### The order this gets worked in

16.6 first, because it is the only wrong answer on this page and a systems
language may not have one. Then 16.1 in full, including the `process` category
and the nested-key audit, because a security control that is documented and
inert is the only remaining item worse than not having the feature. Then 16.4, because it is one
`cfg` and it is what has to be true before any evidence about the scheduler
means anything. Then 16.5 and the manifest keys, which are cheap and are what a
newcomer meets first. Then 16.2 and 16.3, which are real compiler work and the
two items on this page that could move the date on their own.

The documentation defects are not batched at the end. Each one gets fixed with
the code it describes, because every one of them was written *correctly
somewhere* — the limitations page knows the fiber backends are distinguishable,
`traps.md` knows a trap ends the server, `capabilities.md` knows the right
`[permissions.fs]` shape — and filed on a different page from the claim it
refutes. That is the actual failure and batching would repeat it.

### The gate was red on `main`, in three unrelated ways

Not found by looking. Each one surfaced because running `scripts/baseline.sh`
end to end is what verifying this phase's fixes required, and nothing else in
the session had reason to.

- **`cargo test --workspace --doc`**, a gate step, failed on a Khora sample
  indented four spaces inside a Rust `///` in `lower.rs`. Rustdoc treats an
  indented block as Rust and compiled it: `expected one of ->, where, or {,
  found with`. Fenced as `text` now.
- **`cargo test -p khora-rt --release` did not compile at all**, which is 16.4
  and is the one with consequences.
- **`scripts/check-backend-rules.sh` failed**: the commit that let variants
  share their slots added two refusal messages and classified neither, so the
  step whose whole purpose is to ask "can a program that passes `khora check`
  reach this?" had not been asked about the newest code in the compiler. Both
  are the second kind and now say why.

**The common shape is worth more than the three fixes.** Every one of them is a
step that exists to catch a class of mistake, failing quietly, for long enough
that the failure became the normal output. A gate nobody runs to completion is
a gate that has stopped being one -- and `docs/design/testing.md`'s argument
for the whole apparatus is that the alternative is believing things. Two of the
three were introduced by the two most recent commits on the branch.

There is a fourth, smaller: the no-backend build -- the configuration that step
exists for -- has been warning about dead code in `khora-cli`'s tests and in
`khora-codegen-llvm/src/timings.rs`. The first is fixed; the second is left,
named here rather than silently tidied, because it is not this phase's.

### Where this got to

Everything below is on a green `scripts/baseline.sh`, and each fix was checked
by putting the defect back and watching the new test fail -- which is the only
thing that separates a regression test from a test.

**Closed.**

- **16.6**, the miscompile. Four lines in `unboxed.rs`, and `bench/iteration`
  re-run both ways to prove the layout work it constrains still pays: 38 ms
  held inline against 82 ms boxed.
- **16.1**, in the half that was a security control: `default` is read,
  `[permissions.fs]` no longer swallows misplaced keys, and five tests drive
  the built binary rather than the manifest parser -- because the reason this
  went unnoticed is that the only tests were on a function nothing called.
- **16.4**, `fiber-audit`, and the adversarial tests plus a three-minute soak
  run optimized for the first time. Both pass. `baseline.sh` runs them.
- **16.5**, both halves. `khora check` catches a bad `main` at the span the
  author wrote, so the language server is no longer green on a program that
  cannot build; and an error with no location says so instead of borrowing
  `inputs[0]`'s. Manifest warnings now reach `build`, `run`, `test` and
  `bench`.
- **16.8** and **16.9**.
- The grammar, with `scripts/check-grammar.sh` in the gate; the manifest
  reference, with a test that parses every `toml` block on the page; and the
  documentation contradictions, each fixed next to the claim it refuted.
- A doctest in `lower.rs` that had been failing on `main` -- a Khora sample
  indented four spaces in a Rust `///`, which rustdoc compiles as Rust. So
  `cargo test --workspace --doc`, a gate step, was red before any of this
  started.

**Open, and the two that could move the date are the two soundness holes.**

- **16.2** (a capability outliving its handler) and **16.3** (coherence
  per-file rather than per-program). Both are compiler work rather than
  repairs, and both are wrong answers of the kind 16.6 was.
- **16.7**, all of it. `Fiber::wait` not being a cancellation point is the
  sharpest: it is measured, it is 20 runs out of 20 on both backends, and every
  deadline pattern is built on it. `std`'s own comment now says what is
  actually true about sibling cancellation, which is a smaller fix than making
  it true.
- The stability tier, the reserved keywords, and the audit of 6,343 lines of
  `///` prose for truth rather than coverage -- which is what found three of
  the four documentation defects on this page, by accident, while looking for
  something else.

### What the audit did not find, which is worth as much

No wrong numeric answers. No compiler crash, no ICE, no internal error across
roughly forty programs. `[permissions.fs]` enforcement is exact once the table
is written in the shape the compiler wants. The lockfile is right. The
compiler-known-name collision, the `reference-cycle` lint, the `derive(Eq)`
field explanation and the `for`-needs-`Step` message are as good as diagnostics
get, which is what makes 16.5 jarring rather than characteristic. Four agents
who had never seen the language shipped four working programs against the public
documentation alone, and one of them reported that the generics, effects, traits
and failures pages were sufficient to write an effect-polymorphic library
without reading the compiler.

---

## Phase 17 — One cancellation rule, and the three places there is not one

Phase 16 closed the shape where a cancellation reached a frame with nowhere to
send it: a *total* `catch` inside a function whose `raises` row is empty has no
tagged return to travel on, so it called `khora_cancel_stop` and, on a spawned
fiber, aborted the process. That frame now absorbs it, releases what it owns
and returns a zero of its own type.

What that closed was a *frame* problem. What is left is the same question asked
of a *fiber*, and of a *nursery*, and the answers do not agree with each other
or with `docs/design/fibers.md`. An outside audit called this the highest-risk
technical area in the project and a release blocker, and the reason is not the
individual bugs below — it is that `Fiber::cancel`, a nursery, and a fiber's
root are three mechanisms with three different ideas of what canceling means.

**The test for this phase is one sentence: a user cannot turn ordinary
structured cancellation into a hang or an abort by composing two supported
calls.** Three things stand between here and that.

### 17.1 Canceling a fiber does not reach the children it is waiting on

`khora_fibers_wait` joins its children with `wait_for`, and the only thing that
cancels them is a sibling's failure. Nothing asks whether the *waiting* fiber
was told to stop. So:

```khora
let parent = Fiber::spawn(fn () => {
  let kids = Fibers::open();
  kids.adopt(Fiber::spawn(fn () => forever()!));
  kids.adopt(Fiber::spawn(fn () => forever()!));
  kids.wait();
  ()
});
clock.sleep(200);
Fiber::cancel(parent);
Fiber::wait(parent);      // never returns
```

Two supported calls, and the program waits for ever. `docs/design/fibers.md`
promises that canceling a nursery cancels its children transitively;
`nursery.rs` does not implement it. `khora_fibers_release` — the *drop* path —
already does exactly the right thing, canceling every child and then waiting
in rounds, so the shape of the answer is written down twice and reached once.

A check was added at the top of each round and **it is not enough, which is the
finding worth keeping.** On the thread backend `Completion::Thread` is a
`JoinHandle::join()` and takes no deadline, so a parent already inside the join
does not notice a cancellation until the round completes — and if the children
are in `loop`s it never does. Checking where the cancellation is *noticed*
cannot work; it has to happen where it is *delivered*.

That means `khora_fiber_cancel` walking the target's open nurseries, which
means a `Fiber` knowing what nurseries it has open, which means a lock order
between the fiber and the crew that is right in both directions. It is a change
to what a `Fiber` owns. A deadlock here would be worse than the hang it
replaced, which is why this is a phase and not a patch.

### 17.2 `Fiber<A, {}>::join` cannot report that its fiber was canceled

**Partly closed.** `Fiber::canceled(self) -> Bool` ships: a supervisor can now
ask whether a fiber was stopped, including the boxed empty-row shape the
`announce` gate suppresses, because the flag it reads lives on the fiber rather
than in the tagged return. What is still open is the typed answer — asking
`join` for a value *and* learning it was canceled — which is the second step
and needs a reader allowed to see a stored `CANCELED_WHICH`.

The exit status is closed separately: a signaled program whose root absorbed
the cancellation now exits 130 rather than its own value, so a supervisor can
tell a shutdown from a clean finish.

The runtime records the cancellation. The code generator emits no branch on
`which` for an empty row, so the joiner reads the word regardless: a non-boxed
answer gets a zero, and a boxed one keeps the real answer rather than a null.

This is a type-level limit rather than a runtime one — `join`'s row *is* the
channel, and an empty row has nowhere to put "stopped". It is listed here
rather than separately because it is the same question as 17.1 asked at the
other end: 17.1 is a cancellation that cannot get *in*, this is one that cannot
get *out*, and any coherent rule has to answer both. Whether the answer is a
row on `join`, a distinguished `Fiber::outcome`, or a refusal to spawn an
infallible thunk that something may cancel, is what this phase decides.

### 17.3 A frame whose answer is a pointer still stops the process

Phase 16's rule needs a zero that is a value. `()` and the scalars have one; a
pointer does not, because a null is not a live object and an infallible caller
may read through it. So a total `catch` in a function returning a boxed value
still calls `khora_cancel_stop`. The message names that shape and says to give
the function a `raises` row or move the `catch` outward, which is honest and is
not a rule — it is the absence of one.

### What this is measured against

`crates/khora-codegen-llvm/tests/tls_cancel.rs`'s
`a_canceled_fiber_releases_the_tls_session` fails on Windows and passes on
Linux, and it is 17.1 wearing a different coat: it drives cancellation *through
a nursery*, relying on a first child's failure to cancel its siblings. The
Python client's handshake times out because the server never completes it.
Five of the six TLS tests pass on the same machine, so this is not TLS.

That test is the phase's acceptance test on Windows, and the nursery probe
above is its acceptance test everywhere. Neither is a new thing to build.

Two measurements already exist and should not be re-taken: sibling cancellation
cuts 0 of 11 siblings at the last adoption position, 25 runs out of 25, and the
documented cooperative workaround — the work polling a `Shared<Bool>` — cuts 11
of 11 at every position in about a twentieth of the time. `limitations/`
carries both, measured on two operating systems.

### The order this gets worked in

17.2 first, because it decides the vocabulary. Until there is an answer to
"how does a fiber say it was stopped", 17.1 has nowhere to report what it did
and 17.3 has no alternative to offer a boxed frame. It is also the cheapest of
the three to be wrong about, because it is a type-level decision that a test
can pin before any runtime changes.

Then 17.1, which is the hang and the release blocker, and where the deadlock
risk lives. Then 17.3, which by then is either a special case of 17.2's answer
or a documented refusal, and which is the only one of the three that can
honestly stay open.

**Done when** the nursery probe stops, `tls_cancel` passes on Windows, a
canceled fiber's `join` says so whatever its row, and the comment above
`khora_cancel_stop` describes every shape that reaches it. That comment has
been wrong twice — it claimed the gap was confined to the serving path, and it
claimed three shapes detached cleanly that did not — so the last of those is
not a formality.

---

## Phase 18 — The two an outside audit called architecture rather than repair

An audit read this repository asking what it should distrust in a compiler
written mostly by AI. Its answer was not a list of bugs — it found few, and
said the code does not look like generated code at the function level. What it
found was at the *boundaries*: "AI has been quite good at implementing each
local abstraction, and considerably worse at proving that two abstractions
agree on their shared contract."

That diagnosis is correct and this repository is the evidence. Seven such
divergences turned up in a single day, each two components individually right
and mutually inconsistent: the value layout against the reference-counting plan
(a SIGILL on the success path), `std`'s permission matcher against the
compiler's, a `std` signature against callers inside Rust test strings, a
security fix against the default it changed, documentation against
implementation, the reference against the compiler against the linter, and a
trait's definition against its own impls. None was found by a test.

`scripts/check-agreement.sh` now holds two such pairs together and is the
mechanism for the rest. What follows is the two the audit named that a gate
cannot reach, because they are not disagreements between components — they are
places where a single component's own invariant is unstated.

### 18.1 `Type::Unknown` is one word doing two jobs

The unifier treats either side being `Unknown` as success, which is the right
instinct: one error should not cascade into twenty. But `Unknown` is also what
a fallback path produces when the compiler has no answer, and those are
different things wearing one name.

**The history is the argument.** `docs/errata.md` records this mechanism
turning missing implementation into accepted programs more than once — tuple
shapes becoming `Unknown` and admitting invalid operations, unsupported union
syntax becoming `Unknown`, and a period where `khora check` passed programs it
was not type-checking. The compiler's own diagnostic says the quiet part:

    error: the type of this expression was never worked out, and nothing else
    was reported — so either it needs an annotation, or this is a gap in the
    compiler worth reporting

Two independent readers hit that message in one day, on a cross-module wrapper
constructor and on an imported `context` override. A message that cannot tell
the user's mistake from the compiler's gap is the type system saying it has
lost track of which it is.

The shape of the answer, from the audit: split the concept. `Type::Error`,
carrying the diagnostic that produced it, unifies with anything — that is what
stops cascades. An unresolved inference variable does not; it is a question,
not an answer. Then state the invariant that does not exist today: **a checked
program cannot contain an unresolved variable, an unsatisfied bound, or an
unresolved trait**, and give code generation a type that can only be built by
satisfying it. Codegen currently accepts the same representation the checker
manipulates while it is still working, which is why a gap in the checker can
reach the backend at all.

This is the largest item on this page and it is not a repair. It is also the
one with the best return: every defect in the errata that this mechanism
produced was invisible until a program did the wrong thing at run time.

### 18.2 The M:N runtime has an unenforced soundness invariant

`unsafe impl Send for Task` (`crates/khora-rt/src/coro.rs:162`) is what lets a
suspended fiber's stack move between worker threads. What is checked is the
*captured* state: `Task::new` requires a `Send` closure. What is not checked,
and what the source says plainly, is a local created inside the fiber body and
held across a suspension — that would be unsound if it were not `Send`, and
nothing stops it. `crates/khora-rt/src/blocking.rs:273` calls it "the residual
obligation `unsafe impl Send for Task` leaves on Rust".

**No reachable bug is claimed here and none should be**, which is exactly why
it is on this page rather than in the errata. The problem is that the property
is currently maintained by whoever remembers it, in the one subsystem where
being wrong is undefined behavior rather than a wrong answer — and where the
next change is as likely to be written by an agent as by a person.

The audit's remedy is cheap and right: make every raw suspension point an
`unsafe fn` whose safety contract states that no `!Send` state may survive it.
The soundness audit already inventories the Rust-side suspension sites and
there are only a handful, so the review burden is small and one-time. Then gate
it — this repository already counts 282 `unsafe` blocks and requires a safety
argument on each, so counting suspension sites is the same apparatus pointed at
a second thing.

**And the test that would catch a violation does not run on Windows.**
`migration::tests::a_thread_affine_handle_held_across_a_suspension_is_used_from_the_wrong_thread`
passes on Linux and fails on Windows -- not by observing a violation, but by
refusing to claim it observed anything:

    no fiber changed worker in 25 runs, so this proves nothing about a handle
    used from the wrong thread

Deterministic, three runs out of three, and identical at `main`, so it is not
new. Its own comment expects a migration on the first attempt -- "park-and-wake
makes migration the normal case" -- and the backstop was written for a
saturated machine, not an idle one. On an idle sixteen-core Windows box no
fiber moves at all.

That is the sharpest form of the problem above. The `unsafe impl Send` exists
so that a suspended stack may change worker; on one of the three supported
platforms, the only test that exercises that is inert, and it is inert in the
direction that reports success. Whether migration is genuinely absent on
Windows or merely unobservable by this test is the first thing 18.2 has to
find out, because the answer changes what the contract is for.

Found by running the gate to completion, which nothing had done: every earlier
run died at an earlier step.

**The related gap, and the reason this is hard to test into:** ThreadSanitizer
covers the ordinary runtime and cannot cover the scheduler, fibers, reactor or
blocking pool, because `corosensei`'s stack switch crashes TSan itself. So the
most concurrency-sensitive code in the project is validated by reasoning and
stress tests alone. Two ways out, either acceptable: annotate the switch
through TSan's fiber API with a small C shim, or build a model test of the
park/wake/cancel/ownership protocol that runs without the real stack switch.
The second is worth doing even if the first works, because it can run
everywhere and in every configuration.

### The order this gets worked in

18.2 first, and not because it is more urgent — it is not, since nothing here
is known to be reachable. It is first because it is *bounded*: a handful of
functions gain an `unsafe` and a contract, a gate counts them, and it is done.
18.1 is open-ended enough that starting it first means 18.2 waits behind
something with no natural end.

Take the model test with 18.2 rather than after it. The protocol it would
describe is the same one the contract is about, and writing the contract is
when it is clearest what the model has to say.

**Done when** a suspension point cannot be added without writing down what may
not survive it; a gate fails when one is; the park/wake/cancel protocol has a
test that does not need a real stack switch; `Type::Error` and an unresolved
variable are different things; and code generation takes a type that cannot be
built from an unchecked program.

None of that is a release blocker for `0.2`. All of it is what has to be true
before the answer to "can I trust this for production services" is yes.

---

## Where Khora can pass Effect, and what of it is tracked

`docs/design/beyond-effect.md` argues six places the language can go past the
thing it is aimed at rather than draw level with it, and ends with an order to
do them in. It was linked from `vision.md` and from nothing else -- not from
here, not from the release gate -- so four of the six were written down and
then tracked nowhere. That is worse than duplication: a design document is not
a tracker, and nobody reads one to find out what is left.

Where they now live:

| | where it is tracked |
| --- | --- |
| 1. `Stream`, built fusible | Half done and split. One trait rather than two is shipped -- `Iterator` carries `type Effects`, so an effectful source *is* a stream. The fusion half is § "Unboxed records" above: what remains per element is the `Step` existing. |
| 2. `Schema` transformation (`via`) | **Done.** `std::schema::via`. |
| 3. A stability tier | The **release gate**, §15. It is not a feature: it decides what the tag promises. |
| 4. Record every effect, and replay it | Below. |
| 5. Deterministic concurrency testing | Below. |
| 6. `khora audit`, generators, `--trace-effects` | Below. |

### Record and replay, deterministic scheduling, and the rest

Not started, and none of them is a release gate: a first public release that
cannot replay an effect log is a release, not a broken promise. They are here
so that "not started" is recorded somewhere a person looks, rather than
inferred from a design document's silence.

The order in `beyond-effect.md` still holds, with one correction: it put
`Schema` transformation first as a day's work that unblocks two others, and
that is done. The stability tier is next by its own argument -- it "makes
everything else cheaper to land", because a preview namespace is what lets a
combinator ship, be used, and be *fixed*.

**What makes these worth more than their size suggests** is that each one is
something the effect system already has the information for and other languages
do not. Recording every effect is a handler; replaying one is a different
handler; a deterministic scheduler is the same trick applied to the runtime.
That is the argument in `beyond-effect.md` and it is not repeated here.

## When can libraries be written?

The question A6 was really about, and the phases answer it in two steps.

**After 6 and 7 you can write one.** Mutable state, arrays, bytes, floats and
syscalls are the whole of what is missing; everything above them is library
code. Phase 8 *is* the first batch, and writing it is how we find out whether
the language is good for the job while it is still cheap to change.

**After 10 you can hand it to someone.** Packaging is last rather than first on
purpose. D12 asked what may not break; 8.5.3 answers it, and the answer names
package identity as one of the things 1.0 waits for. A minimal package manager could come earlier if
the goal changes to letting other people start.

**After 13 you can hand it to a stranger**, which is the step this question
originally stopped short of. "Hand it to someone" meant somebody who could be
told how; phase 13 is the difference between that and somebody who finds it,
installs it, and never asks. 13.24 is where that claim is tested, and it is a
test the project can fail.
