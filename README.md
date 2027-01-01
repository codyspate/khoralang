# Khora

A statically-typed application language that compiles to native static
executables — no VM, no tracing GC. You can look at a function and know what it
can do, what it can fail with, and what it depends on, and the code inside
still looks ordinary: `let`, `if`, `while`, `for`, assignment.

The compiler tracks the three things a signature usually leaves out —
capabilities, failures and effects — as rows in the type system. Memory is
managed by Perceus reference counting rather than by a garbage collector or by
lifetimes you write down.

**It is aimed at servers, CLIs, workers and data processing**, not at kernels,
drivers or firmware. Mutation, loops and early `return` are all here on purpose:
local mutation is ordinary, and what the type system cares about is the effects
that can be observed from outside. Khora is not an ownership language and does
not try to replace Rust where Rust is unarguable.

This repository is the compiler, written in Rust.

## Status

**Khora runs real programs.** `khora build` takes a package through parsing,
name resolution, Hindley-Milner inference with row unification, exhaustiveness
checking, whole-program monomorphization, reference-count planning and LLVM to a
linked native executable. The standard library is written in Khora, and one of
the reference applications is an HTTP service.

## Installing it

```sh
curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh | sh
```

```powershell
irm https://raw.githubusercontent.com/codyspate/khoralang/main/install.ps1 | iex
```

Downloads a toolchain into `~/.khora`, checks it against the published
checksum, and puts `bin` on your PATH. Run again, it replaces that `khora` and
keeps every other installed toolchain. `rm -rf ~/.khora` and deleting the PATH
line it marked undo it. Read either
script before running it; both are short, need no root, and install no
packages.

**One thing is not in the download and cannot be: a linker.** A Khora *program*
is a standalone native executable — 3.6 MB for the benchmark server, importing
nothing but the operating system's own libraries. The *compiler* carries LLVM
inside itself and finds `std/` and the runtime archive beside its own binary,
so nothing needs configuring. But turning an object file into an executable
needs the platform's C runtime and system libraries, and the driver that knows
where those live belongs to the platform. `rustc` has the same requirement for
the same reason.

| platform | what to install |
| --- | --- |
| Windows | the Visual Studio Build Tools with their "C++ Clang Compiler for Windows" component |
| macOS | `xcode-select --install` |
| Debian, Ubuntu | `sudo apt install gcc libc6-dev` |
| Alpine | `apk add clang lld` |
| other Linux | `gcc` or `clang` from your package manager |

Windows needs `clang` by name: it is what the compiler probes for, the "Desktop
development with C++" workload does not install one, and `cl.exe` is not a
substitute because the driver is what locates the C runtime.

When there is none, the installer ends with the one command that gets it on your
system, and `khora build` prints the same command.

**On Linux the glibc build needs glibc 2.39 or newer.** It is compiled on
Ubuntu 24.04, and a glibc program cannot run against a library older than the
one it was linked against — so Ubuntu 24.04 and Debian 13 run it, and Debian 12
(2.36), Ubuntu 22.04 (2.35) and RHEL 9 (2.34) do not. Those get the static musl
build, as Alpine does, which needs no C library and builds static programs; `khora
toolchain install` chooses the same way. It is published from 0.5.0's candidates
on, so 0.4.0 is refused there. `sh scripts/check-install.sh` checks that claim by
installing the published release inside each of those images, and `sh
scripts/time-first-run.sh` times the way from the installer to a program running.

### Release candidates

**To test a candidate before its release.** A candidate is
published as a GitHub pre-release, and the plain command above takes only the
newest release that is not one — so it cannot reach a candidate, and says so
rather than failing oddly.

```sh
curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh | sh -s -- --pre
```

```powershell
irm https://raw.githubusercontent.com/codyspate/khoralang/main/installrc.ps1 | iex
```

Two different shapes because `iex` cannot pass an argument to what it is piped,
where `sh -s --` can. `installrc.ps1` is `install.ps1` with `-Pre`, and nothing
else — it forwards rather than copying, so there is one implementation of
installing and no second file to keep true about checksums and layout.

`--pre` and `-Pre` mean "candidates as well", not "candidates only". The day
after a stable release they install that stable release, which is the right
answer for somebody who ran this once and left it in a script.

A particular one, by name:

```sh
curl -fsSL .../install.sh | sh -s -- --version 0.1.0-rc.2
```

`khora --version` reports what it was published as.

Candidates are versions of their own: `0.2.0-rc.1`, then `-rc.2`, then `0.2.0`
cut from the same commit as the last candidate. Nothing is promoted in place. A
version number that changes meaning is worse than an extra tag, and "is your
0.2.0 the one from before or after the fix" is a question nobody should have to
ask.

### Cutting one

1. Create a release on GitHub with a new tag and **save it as a draft** — tick
   "pre-release" for a candidate.
2. Start `.github/workflows/release.yml` from the Actions tab with the tag as
   input (`gh workflow run release.yml -f tag=vX.Y.Z`). It builds a toolchain
   on each platform, **compiles a program with the packaged toolchain** to
   prove it works unpacked, and attaches the archives and their checksums to
   that draft.
3. Look at what is in it, and press Publish.

Only step 3 makes it visible to the installer, so a half-built release is never
something a `curl | sh` can reach. Saving a draft starts nothing (Actions
doesn't fire release events for drafts), which is why step 2 is by hand.

**A red Alpine job stops the release.** Nothing is attached until every
archive is built, the two built in Alpine included, because `install.sh` sends
every musl machine to the musl archive: a release without it is one that
cannot be installed on Alpine. Fix the job, or cut the next candidate; do not
publish around it. To try the Alpine jobs from a branch, without a tag and
without attaching anything, dispatch the workflow with `alpine-only`.

Two profiles: `khora build` is unoptimized with debug information, and
`khora build --release` runs LLVM's `default<O2>`, drops debug information, and
is bit-for-bit reproducible — object and executable both.
`docs/design/profiles.md`.

It is **pre-1.0.** There is no registry, no editions, and no source
compatibility promise across releases yet — `docs/design/compatibility.md`
says what a `0.x` release promises and names what 1.0 is still waiting on.

**Platforms.** Developed on Windows, and green on Windows, Linux and macOS —
the whole suite and the baseline, including a Khora HTTP server binding a real
socket and answering `curl`. `.github/workflows/ci.yml` runs on every push to
`main` and every pull request that touches more than `website/` or `editors/`,
on Linux (x86-64 and arm64), macOS and Windows; `docs.yml` checks the site.
`sh scripts/baseline.sh` is the local gate.

Two tests keep it that way from a laptop, and the reason they exist is worth a
sentence. `khora-types/tests/portability.rs` type-checks `std` for every target
from any host, and `khora-codegen-llvm/tests/portability.rs` *generates and
verifies a module* for every target. The second was added after a bug that only
existed in a combination of modules Windows never compiles together: `std/fs`
declares `close`, so do the Linux and macOS socket files, and
`socket_windows.kh` calls it `closesocket`. Every POSIX build was broken and no
Windows developer could see it.

### What the language has

Algebraic data types, records and tuples, generics with higher-kinded types and
const generics, traits with `derive(Eq, Ord, Show, Hash, Decode, Encode)`,
closures, string interpolation, pattern matching with exhaustiveness and
reachability, irrefutable destructuring in a `let`, `while`/`loop`/`for`,
direct-style algebraic effects (`with` and `raises` rows, handlers, `!` at
fallible call sites), structured concurrency with nurseries, and a sharing
discipline that decides what may cross into another fiber.

`std` covers collections, strings, JSON, files, processes, randomness, time,
HTTP and **TLS** — a server that serves HTTPS, and a client that connects by
name and verifies the certificate against the machine's own trust store.

`std::net::http` is deliberately layered, so its `Router` is replaceable rather
than merely optional: the codec (`parse`, `Response`, `matches`) and the
connection layer (`Connection`, which does the reading, `Content-Length` and
chunked framing and keep-alive) are public, and `Router` is written against them with
nothing reserved. Nothing below the accept loop spawns, so a framework can be
synchronous, pooled, or fiber-per-connection as it chooses.
`crates/khora-codegen-llvm/tests/http_layers.rs` is a second framework of a
different shape, kept in the suite so the layering stays true.

`Router` mounts seven verbs and answers two of them without being asked to:
`HEAD` runs the `GET` handler and sends its headers alone, and `OPTIONS`
answers 204 with an `Allow`. Mounting either replaces that answer, which is
what a preflight carrying CORS headers needs -- the library cannot invent
those, because it has no way to know which origins a service trusts.

### What it does not have yet

- **No streamed request bodies and no multipart bodies** in `std::net::http`
  (a chunked body is read whole, at both ends), and a body must be UTF-8 text. A
  response can be streamed (`Response::streamed`, and `Sse` for server-sent
  events). A request is capped at 8 KB by default, headers and
  body together; `Router::holding` and `Connection::holding` each take another,
  and the cap is a policy about what an unauthenticated client may make a
  server hold rather than a limit of the parser. TLS is there, both ends.
- **No HTTP/2 and no WebSockets**, so no upgrade path.
- **`[permissions]` is not a sandbox.** `[permissions] extern` decides which
  packages may declare a foreign function, a dependency cannot make a real
  capability, and `khora.lock` records what each dependency reaches and
  refuses growth until `khora approve`. The grants are checked by the program
  itself, at run time, where each access happens: a limit on a program you
  trust, not a jail for one you do not.
- **No registry.** A dependency names a git repository and a revision.
  `khora.lock` pins both the commit and the SHA-256 of what arrived, and the
  content-addressed store means two packages with identical contents are one
  directory — but there is nothing to `khora publish` to, and no version
  solving, because every source names one exact thing.
- **The language server is the compiler's own queries.** Diagnostics, hover,
  completion, go-to-definition, references, rename, document symbols, inlay
  hints, code actions, signature help, semantic tokens and formatting — each
  answered by the same query `khora check` uses, so the editor and the build
  cannot disagree. It reads a dependency's files the way the build does; a
  rename does not edit code outside the opened folder.
- **The linter has 23 lints**, each deliberately narrow and each
  declining the interesting cases rather than guessing: `dangling-expression`,
  `discarded-result`, `inconsistent-constructor`, `misplaced-main`,
  `nested-verdict`, `preview-api`, `reference-cycle`, `undocumented-export`,
  `unknown-allow`, `unreachable-code`, `unused-binding`, `unused-capability`,
  `unused-import`, `unused-mark`, `useless-allow`, and the eight of the
  `idiomatic` group, which flag a second way of writing something and are off
  unless the manifest switches the group on. `khora check --fix` applies their
  fixes; `unlabeled-flag` has none. One
  of the eight is `method-call`: a method is called as `Type::f(x)`, and
  `x.f()` is the second form.

### Pinning a compiler

A project says which Khora builds it, in the same file as everything else:

```toml
[toolchain]
version = "0.1.0"
```

`khora` hands the command to the version the project it names pins, so
`khora build app` and `cd app && khora build .` run the same compiler. Inside
the project, flags your build has never heard of still work: a line it cannot
parse goes to the working directory's version. A
version that is not installed **stops the build** rather than falling back —
quietly using a different compiler than the one the project asked for is worse
than no pin at all, because it looks like it worked.

```sh
khora toolchain list                      # what is installed, and what is running
khora toolchain link 0.2.0 ./target/debug/khora
khora toolchain which                     # what this directory would use, and why
```

`link` registers a build you already have, which is what two checkouts of this
repository need. The installer at the top of this file fetches a release
instead; `link` is for the build in your own `target/`.

### For an AI coding agent

No model has training data for Khora, so an agent writing it guesses from Rust
and is wrong in ways it cannot see. `khora mcp` is a Model Context Protocol
server that lets it ask the compiler instead:

```json
{
  "mcpServers": {
    "khora": { "command": "khora", "args": ["mcp"] }
  }
}
```

The tool that matters is `khora_check` — it compiles a snippet against the real
standard library and returns the real diagnostics, so an agent can find out
whether something works rather than guessing. `khora_std_search`,
`khora_grammar`, `khora_design_doc` and `khora_format` exist so its first guess
is worth checking. It runs through the toolchain shim, so a pinned project gets
that version's compiler answering.

### Two things worth knowing about the implementation

**A fiber is an OS thread by default.** `Fiber::spawn` starts a real thread;
nurseries bound how many run at once. Stackful coroutines on a worker pool are
built and opt-in with `KHORA_FIBERS=scheduler`, and `docs/design/fibers.md`
states the property that makes the two interchangeable — a program cannot tell
which it got, beyond scheduling order — but by default a fiber costs what a
thread costs.

**Compilation is whole-program.** Generics are monomorphized with no dictionary
passing, so a generic function does not exist as code until something calls it
at a type. One consequence is decided and permanent: **Khora has no stable
binary interface.** A package will ship source; the only stable ABI is C's, at
the `extern` boundary.

### Where the crates stand

| Crate | State |
| --- | --- |
| `khora-syntax` | Lexer, lossless CST parser, typed AST, error recovery. |
| `khora-db` | Salsa database, `SourceFile`/`SourceRoot` inputs, the `parse` query. |
| `khora-manifest` | `khora.toml` parsing; unknown keys warn rather than abort. |
| `khora-fmt` | Canonical formatter over the CST. |
| `khora-hir` | Module graph, item collection, name resolution, body lowering, `derive` expansion. |
| `khora-types` | HM inference, row unification, traits and HKT, exhaustiveness, monomorphization. |
| `khora-perceus` | `dup`/`drop` placement, last-use ownership, and reuse-token planning. |
| `khora-rt` | Reference-counted heap, fibers, sockets, TLS, intrinsics. Linked into every executable. |
| `khora-codegen-llvm` | LLVM backend behind the `llvm` feature. |
| `khora-pkg` | Resolution, `khora.lock`, the content-addressed store, the task DAG. |
| `khora-lint` | Lints that need types. |
| `khora-doc` | The API reference, read out of the syntax tree's `///` and `//!` comments. |
| `khora-lsp` | A language server over the same queries. |
| `khora-toolchain` | Several Khora versions on one machine, and which one a project wants. |
| `khora-mcp` | A Model Context Protocol server, so an agent can ask the compiler. |
| `khora-cli` | `new`, `check`, `fmt`, `doc`, `install`, `approve`, `tree`, `lex`, `parse`, `lsp`, `mcp`, `toolchain`, `test`, `bench`, and `build` and `run` with `--features llvm`; `khora --help` lists the rest. |

`cargo nextest run --workspace` is the count that matters and prints it; at the
time of writing it is a little over 2,600 Rust tests, alongside 72 `test` blocks
written in Khora across `std/`, `examples/`, `packages/` and `bench/`.
`clippy -D warnings` is clean, and
`khora check` and `khora fmt --check` pass over all of `std/`, `examples/`,
`bench/` and `packages/` — with no lint warnings anywhere in them.
`khora doc --check` holds the generated standard library reference to the
source it was generated from.
`sh scripts/baseline.sh` runs the lot, including eighteen HTTP conformance
checks against a real `curl`.

It leaves a receipt naming the tree it passed for, and `sh scripts/gate.sh`
asks whether one exists for the tree as it stands. `sh scripts/install-hooks.sh`
puts that question in a pre-push hook. An exit status can be dropped by the
shell chain around a script — a `| grep` taking grep's status has put three
commits on a red baseline — and a file on disk cannot be.

## Numbers

A `/health` route on `std::net::http`, on a 16-core Windows desktop, release
build, 32 connections, six-second runs, mean of five:

| | |
| --- | --- |
| throughput | 174,201 req/s |
| median latency | 161us |
| 99th percentile | 554us |
| peak resident memory | 8.4 MB |

On the same machine in the same sitting: Go's `net/http` answers 185,670 in
21.8 MB, ASP.NET Core on Kestrel 266,267 in 240 MB, the JDK's `HttpServer` more
than 114,200 in 699 MB, and Node's `node:http` 39,184 in 86.8 MB. **Mid-table
on rate, and between two and eighty times less memory than any of them** --
which is what "no VM, no tracing GC" is worth in the one column where it can be
checked.

The comparison worth more than the cross-language row is `service` against
`floor`: the whole of `std::net::http` — parse, header map, route match, render
— costs about a quarter of the throughput of a Khora socket loop that does none
of it, and both are the same language on the same runtime in the same sitting.

**Every throughput figure this project published before September 2026 was two
to twelve times too high**, including the ones that used to be in this section.
The load generator ran one process per connection, each timing itself, and
divided the total by the duration it was *asked* for rather than the one it
took; the report was one connection's rate multiplied by the number of
connections, which is why no ceiling was ever found. `docs/errata.md` 77 has the
account, and `bench/measure.py` now checks the four conditions on
`/docs/performance/` on every run and prints what failed instead of a number.

Phase 9's parser numbers are microbenchmarks with no socket in them and are
unaffected: an 80-byte HTTP request parse went from **2,440ns to 1,555ns**, and
a browser's fourteen-header request from 14,560ns to 7,345ns.

Anything quoting a number from this project should name its workload and its
machine, because that is the only part of a benchmark that travels.

## Quickstart

**The front end needs nothing but Rust.** Parsing, type checking, the effect
rows, the formatter and most of the test suite build with a plain `cargo test`.

```bash
cargo test --workspace
```

**Compiling to a binary needs LLVM 22.1.8**, which the pin in `inkwell` and
`llvm-sys` makes exact. One script gets it, on any of the three platforms — a
bottled `brew install llvm@22` on macOS and Linux, the official tarball plus two
workarounds on Windows. `docs/llvm-setup.md` has the why.

```bash
sh scripts/setup-llvm.sh
cargo test --workspace --features llvm
```

The script also writes `.cargo/config.toml` from the committed template. That
file is not in the repository because both settings in it — where LLVM lives,
and which Windows SDK to link against — differ per machine.

**Optional, and it halves the wait:** [`cargo nextest`](https://nexte.st) runs
the suite in 116 s where `cargo test` takes 271 s, because it gives each test a
process rather than each test *binary* one. `scripts/check.sh` and
`scripts/baseline.sh` use it when it is there and fall back when it is not, so
this is a convenience rather than a prerequisite.

```bash
cargo install cargo-nextest
cargo nextest run --workspace --features llvm
cargo test --workspace --doc   # nextest cannot run doctests; four of them exist
```

```bash
cargo build -p khora-rt && cargo run -p khora-cli --features llvm -- build examples/core_demo
```

```bash
cargo run -p khora-cli -- check std examples
cargo run -p khora-cli -- fmt std examples --check
cargo run -p khora-cli -- parse examples/risk_analyzer/src/main.kh --no-trivia
```

## Layout

```
crates/
  khora-syntax/        logos lexer, rowan CST parser, typed AST
  khora-db/            salsa database, source inputs, the parse query
  khora-manifest/      khora.toml parsing
  khora-fmt/           the canonical formatter
  khora-hir/           AST -> HIR lowering, name resolution, derive expansion
  khora-types/         HM inference, row unification, traits, monomorphization
  khora-perceus/       reference counting
  khora-codegen-llvm/  inkwell backend, lld linking
  khora-cli/           the `khora` driver
docs/
  vision.md            what Khora is for; breaks ties in the roadmap
  positioning.md       who it is for, and what it is not
  roadmap.md           decisions, open questions, phases
  design/              forty-seven decision records
  project.md           the original specification this was built against
  grammar.ebnf         the implemented grammar
  errata.md            where the specification was wrong, and what was done
std/                   the standard library, written in Khora
examples/              five reference applications
bench/                 five servers and a load generator; see bench/README.md
scripts/
  setup-llvm.sh        installs LLVM 22.1.8 and writes .cargo/config.toml
  check.sh             the fast loop: front end in ~30s, `native` for the rest
  baseline.sh          everything that must keep working, ~5m
  package.sh           assembles a toolchain into dist/
  gate.sh              whether the baseline passed for the tree as it stands
  tree-id.sh           one line naming that tree; the receipt's content
  install-hooks.sh     puts gate.sh in a pre-push hook, opt-in
  http_conformance.sh  what an ordinary client gets, checked with curl
  check-linux.sh       the runtime's tests on Linux, through WSL2
  check-install.sh     installs the published release in containers and
                       checks the binary runs; skips without Docker
  tsan.sh              the runtime under ThreadSanitizer; see soundness.md
.github/workflows/
  ci.yml               Linux (x86-64, arm64), macOS and Windows
```

`docs/errata.md` is the most useful file for understanding why the compiler is
shaped the way it is. It is not a changelog — it is the list of things that were
believed and turned out to be false, each with what the mistake cost and the
rule it produced.

## Reference applications

- **`core_demo`** — the language's own features, exercised.
- **`risk_analyzer`** — capabilities, handlers and typed failure, the shape the
  effect system was designed for.
- **`link_shortener`** — an HTTP service with shared mutable state, JSON,
  persistence and a clock.
- **`ledger_service`** — a service over a database, with transactions, decoded
  requests and typed failure across the whole of it.
- **`khq`** — a query language over JSON, with its own parser and evaluator.

Each is evidence that the pieces compose. **None is a claim of production
completeness**, and the list above of what the language does not have applies to
all five.

## Front-end design notes

**The parser never fails.** It always returns a tree spanning the entire input
plus a list of diagnostics. Whitespace and comments are tokens in that tree, so
`parse(src).syntax().text() == src` holds for any input — including binary
garbage. This is a hard requirement for a future language server and is
enforced by tests.

**Events, not direct tree building.** The parser emits a flat event stream that
is replayed into a `rowan` green tree afterwards. That indirection is what makes
`CompletedMarker::precede` possible: a finished node can be given a new parent
retroactively, which is how left-associative operators are parsed without
backtracking.

**Two syntactic ambiguities the specification leaves open** are resolved as
follows, and both are called out in `docs/errata.md`:

- `{` opens a record literal when followed by `}` or `Ident :`, and a block
  otherwise. In a `match` scrutinee it always opens the arm list.
- `a.b.c` in expression position stays an unresolved `FIELD_EXPR` chain — but
  only for `.`. The specification's "universal dot" gave a module path, an enum
  constructor and a record projection the same spelling; Khora splits them,
  using `::` for compile-time paths and `.` for runtime projection, so
  `a::b::c` is a `PATH` the parser builds outright and only `.` is left to name
  resolution. See `docs/errata.md` item 13 and
  `docs/design/associated-items.md`.

Operator precedence, loosest to tightest: `=` (right-associative, so
`x = a |> b` assigns the whole pipeline), `|>`, `||`, `&&`, comparisons,
`+ -`, `* / %`, prefix `- !`, then call and field access.

## What is next

Phase 9 is done — reuse analysis and FBIP, so `map` over a uniquely-owned list
allocates nothing, and an HTTP request parse went from 2,440ns to 1,555.

Phase 9.5 closed the gaps a stranger hits in their first afternoon: tuples and
irrefutable `let` destructuring, string interpolation, a one-command LLVM
install, and macOS, which CI builds and tests on every push.

Phase 10 is largely done: `khora.lock` and a content-addressed store, the
`extern` allow-list, each dependency's reach recorded and approved, the lints,
and a language server over the compiler's own queries. What is left of it is a
registry, cross-compilation beyond static musl executables, and the sandboxed
WASM build plugins.
Then phase 11, the scheduler. The M:N backend — stackful coroutines on a worker
pool — is built and opt-in with `KHORA_FIBERS=scheduler`; the default is still
one operating-system thread per fiber, because threads are faster at the
connection counts a service actually runs at. What is left is making the
scheduler the default, which `/docs/limitations/` gives three reasons against
today, one of them a gap rather than a preference.

`docs/roadmap.md` has the order, the reasons, and what each one costs.

## License

MIT or Apache-2.0, at your option — `LICENSE-MIT` and `LICENSE-APACHE`. The
Rust ecosystem's default pair, and what `Cargo.toml` has declared since the
first commit.

Unless you say otherwise, a contribution you deliberately submit for inclusion
is licensed the same way, with no additional terms.

## Security

`SECURITY.md`. Report through GitHub's private vulnerability reporting rather
than a public issue; there is no address to email.
