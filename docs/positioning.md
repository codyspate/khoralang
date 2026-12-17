# General-purpose positioning

Khora is a general-purpose language whose design is particularly well suited
to financial reconciliation and audit-heavy systems. It is not a
finance-specific language.

The distinction matters. Financial institutions hire engineers from every
part of the industry, and adopting a new language already carries an onboarding
cost. Requiring those engineers to learn a domain-specific programming model at
the same time would make that cost difficult to justify. An engineer who knows
Rust, Go or TypeScript should be able to learn Khora as an ordinary application
language and remain useful outside finance.

## The intended position

Khora should be a serious candidate wherever a team is considering Go,
backend TypeScript or application-level Rust: services, workers, event
consumers, data pipelines, command-line tools, infrastructure software,
workflow engines and other concurrent applications.

**Effect (TypeScript) belongs in that list even though it is a library rather
than a language**, because it is half of the thesis in `vision.md`: Rust has the
better developer experience, Effect has the better functional model, and nothing
has both. A team already using Effect has decided that typed effects,
capability-based injection and structured concurrency are what application code
wants — they are the audience least in need of persuading and most able to
judge the result. Khora's claim against them is direct style rather than
`Effect.gen`, one compilation rather than a runtime, and a native binary at the
end. Dropping Effect from the comparison because it is unfamiliar to the Go
audience would be dropping the half of the thesis that is harder to meet.

Its intended advantage is not that it knows financial terminology. It is that
it makes properties important to reliable software visible without requiring
Rust's ownership complexity:

- external authority is represented by capabilities;
- expected failures are part of a function's type;
- concurrent work has an owner and a defined lifetime;
- shared state crosses a fiber only through an explicit safe boundary;
- clocks, randomness, files and external services can be replaced in tests;
- programs compile to native executables without a tracing garbage collector.

Two of those are true today with a qualification worth stating wherever the
list is quoted. **A fiber is an OS thread by default**, so "concurrent work has
an owner and a defined lifetime" is about structure rather than cost — a server
holds thousands of connections and not hundreds of thousands. Stackful
coroutines are built and opt-in (`KHORA_FIBERS=scheduler`), and Phase 11 of
`docs/roadmap.md` states what making them the default costs rather than leaving
it here as an aside. And **the manifest is not a sandbox** — its grants are
checked in-process at run time, and `extern fn` goes around them. The `extern`
allow-list and the reach `khora.lock` records per dependency make that door
visible and reviewed, not closed. `docs/design/permissions.md`.

These properties are valuable in finance, but none belongs only to finance.
They apply equally to healthcare, logistics, security, infrastructure,
developer tooling and ordinary business services.

### Ownership, derived rather than proved

"Perceus reference counting instead of a garbage collector" undersells this, and
an outside review was right to say so. What the compiler actually does is derive
an ownership plan for code that never mentions ownership: which read is a
binding's last and may take its reference instead of copying it, which branch
consumes on every path, which argument a callee only borrows, which matched cell
is dead early enough that the arm's constructor can be built in it.

That is a third answer to a question with only two well-known ones:

| | |
| --- | --- |
| Rust | *You* prove ownership, and the compiler checks the proof. |
| Go | The collector works lifetime out later, at run time. |
| Khora | You write ordinary functional code, and the compiler derives a safe ownership plan at compile time. |

The property being traded away is control: a Khora programmer cannot hand-tune
what the planner decides, where a Rust programmer can. The property being bought
is that the ownership model imposes no syntax and no annotations on application
code, and `docs/design/reuse.md` is the evidence it is real work rather than a
slogan.

Worth stating carefully, though — it is a claim about *this* implementation and
not about reference counting in general, and it is bounded by what has actually
been measured. `docs/roadmap.md` phase 9 has the numbers, and twice records
where the prediction was wrong.

The concise product statement is:

> Khora is a general-purpose native language for reliable concurrent
> applications. It makes failures, external authority, resource lifetimes and
> shared state explicit without imposing Rust's ownership complexity.

## Finance is the proving ground

**This section is intent, not status.** There is no reconciliation reference
application in the repository today, and two things it names — durable
decisions and replay — do not exist; decimal arithmetic (`Decimal`) and
database access (`std::db` and the `postgres` package) do. What
follows is the argument for building it, and it should not be read as a
description of what has been built.

Financial reconciliation is a demanding validation workload for the language,
not its public boundary. A reconciliation system has to combine large data
sets, external providers, decimal correctness, concurrency, expected business
failures, retries, durable decisions, replay and operational investigation. It
repeatedly has to answer:

- What data was consulted?
- Which rule produced this decision?
- Why did two sources disagree?
- What failed, retried or was overridden?
- Can the result be reproduced later?
- Could this code access or change anything outside its mandate?

A language that answers those questions cleanly is likely to be good at many
other serious applications. Reconciliation should therefore be used as an
adversarial reference application: it should expose weaknesses in numeric
types, effects, concurrency, transactions, serialization, database access and
operational tooling that a simpler demonstration would hide.

Khora should also retain non-financial reference applications. Services, CLIs,
job runners and infrastructure tools keep the language honest about being
general purpose and make it approachable to engineers with no finance
background.

A reference application is **evidence that the pieces compose**, and nothing
more. The five in the repository show capabilities, handlers, typed failure,
shared state, JSON, HTTP and a database working together; none of them is a claim that the
language is production-complete, and the README's list of what is missing
applies to all of them.

## What belongs in libraries

Financial concepts should normally be packages rather than language syntax or
built-in types. Examples include `Money<USD>`, fixed-scale decimal policies,
reconciliation results, settlement calendars, ledgers and audit event schemas.

The core language should provide the general mechanisms those packages need:
precise numeric foundations, algebraic data types, generics, capabilities,
typed failures, structured concurrency, safe state transitions, stable
serialization and strong foreign-system interoperability.

Audit recording should likewise be an application capability rather than an
implicit language side effect. Logging is diagnostic and may be sampled;
durable audit recording is part of a business transaction. Khora should make
that distinction easy to express without forcing it on programs that do not
need it.

## The competitive scope

Khora does not need to replace every use of its comparison languages to be
general purpose.

- Rust will remain the stronger fit for kernels, drivers, constrained embedded
  systems, custom allocation and the most latency-sensitive low-level code.
- TypeScript will remain the natural fit for browser applications and projects
  whose primary advantage is the npm ecosystem.
- Go remains the operational benchmark for simple, highly concurrent network
  services, but Khora's networking and tooling should strive to be equally dependable.

The target is the large and useful area where those languages overlap:
reliable native application software. In that area Khora should combine more
static architectural information than Go or TypeScript with less application
complexity than Rust.

### Where the performance claim actually stands

The thesis above is only worth stating if the runtime can hold the position, so
here is what has been measured rather than what is hoped for. One 16-core
Windows desktop, release builds, 32 connections, load generator on the same
machine, six-second runs, mean of five — `bench/README.md` has the method and
the caveats, and the numbers do not travel without them.

- A Khora server doing **nothing but accept, read and write** measures above
  the Rust control: more than 234,322 requests a second against 202,182. The
  honest reading is not that Khora is faster — the generator was still gaining
  when given more of the machine, which is why that figure is a lower bound.
  What it rules out is the runtime being the reason for anything below it.
- A Khora server running the **whole of `std::net::http`** — routing, a parsed
  request, a rendered response — measures 174,201 against that floor. So the
  library costs about a quarter of the throughput of a socket loop that does
  none of it, and that quarter is where the work has been. It is mid-table on
  rate against other languages: a little under Go's `net/http`, a third under
  Kestrel, about four times Node.
- The column it leads among the managed runtimes is **memory**. 8.4 MB of peak resident memory serving
  that load, against Go's 21.8, Node's 86.8, Kestrel's 240 and the JDK's 699 —
  between two and eighty times less than any of them, which is what "no VM,
  no tracing garbage collector" is worth in the one place it can be checked.
  The Rust control holds 5.5 MB.
- Parsing one 80-byte HTTP request went from **2,440ns to 1,555ns** over phase
  9, and a browser's fourteen-header request from 14,560ns to 7,345ns.

A second machine, because one is not a measurement: four cores, Linux, same
method, `bench/measure.json`. The shape holds and one number does not.

| | req/s | p50 | peak RSS |
| --- | --- | --- | --- |
| Khora floor | 109,224 | 56us | 6.2 MB |
| Rust thread per conn | 92,533 | 253us | 3.4 MB |
| Khora `std::net::http` | 53,907 | 196us | 7.0 MB |
| Go `net/http` | 41,781 | 99us | 12.2 MB |
| Bun `Bun.serve` | 28,646 | 204us | 27.2 MB |
| Node `node:http` | 13,859 | 474us | 90.2 MB |

- The floor above the Rust control again, by about the same margin, which is
  the one reading that has now been taken twice on unlike machines.
- **The library costs half the floor here rather than a quarter.** Four cores
  against sixteen, and the parsing and routing are the part that does not
  parallelize into spare ones. The Windows figure is not wrong; it is the one
  that had more machine to spend.
- Above Go's `net/http` rather than a little under it. **That does not settle
  it either way.** Khora and the Rust control were still climbing when the
  ladder ran out, Go and Node were not, so the comparison flatters neither
  side cleanly -- and Bun and Node's spread was over 1.14x, which is noise
  worth more than the gap to Go on a bad day.
- Memory leads the managed runtimes again, and by more than rate does: about a
  thirteenth of Node's, a quarter of Bun's, a little over half of Go's. The
  Rust control holds 3.4 MB, half of Khora's.

`bench/peers/bun_health.ts` is new here and uses `Bun.serve` rather than the
`node:http` shim Bun also runs, on the same principle as the Go peer: the
comparison worth making is against what a team would actually write.

What that supports is a narrow claim, and it should be made narrowly: **Khora's
reference-counted, garbage-collector-free runtime is not the bottleneck in a
network service, and it holds a service in a fraction of the memory.** It does
not support a claim to lead on throughput, which it does not. It does not yet
support a claim against Rust on latency distribution, on behavior under
overload, or on anything with a real database in it, because none of those has
been measured. `docs/roadmap.md` phase 9 records what was measured and, twice,
where the prediction was wrong.

**Every throughput figure this project published before September 2026 was two
to twelve times too high**, this section's included — the load generator
reported one connection's rate multiplied by the number of connections.
`docs/errata.md` 77 has the account. `scripts/check-claims.sh` now fails when a
withdrawn figure reappears in a document that makes a live claim, because this
paragraph was corrected everywhere except here and nothing noticed for weeks.

## Adoption is more than language design

A financial institution will not adopt Khora because its effect system is
elegant. Adoption requires an engineer to become productive quickly and an
operations team to trust what that engineer deploys.

The list below is ordered by **what it would cost to be wrong about**, not by
effort. The first group are claims the project already makes; a gap there is a
credibility problem rather than a missing feature, and costs more than
anything below it.

**Claims that must be true before they are repeated**

- The manifest is not a sandbox: its grants are checked in-process, and an
  `extern fn` a package is allowed to declare reaches the operating system
  unchecked. The `extern` allow-list and per-dependency reach in `khora.lock`
  (refused until `khora approve`) are enforced; they are not a guarantee.
  `docs/design/permissions.md`.
- ~~A type must know which declaration it came from.~~ Done in 8.5.2: a type
  carries its declaring module, so two modules may each have a `Point`. It was
  worse than "one type" — the second one was handed the first's *layout*, and
  dropping it aborted the process. Errata 46.
- Numbers must name their workload and machine. `bench/README.md` does; anyone
  quoting them must too.

**Load-bearing for a first real user**

- Reproducible package management, and the compatibility policy it enforces.
  The policy is decided — `docs/design/compatibility.md` — and nothing applies
  it yet.
- Dependable HTTP, TLS, database, messaging and serialization libraries.
  HTTP, JSON and TLS exist, and so does one database driver: `postgres`, a
  package, over `std::db`'s `Db` contract. Decided: SQLite is a **first-party
  package** (`packages/sqlite`), not `std` — an engine with its own release
  cycle and a C library is a package. Its native half is to ship the way
  `plugin_host`'s does: an archive attached to each release, which the
  program unpacks and names in `[build] link`. Postgres is a package for the same reason: pooling,
  authentication and version compatibility are things an application should
  pin. `docs/design/ecosystem.md`. Messaging has nothing yet.
- Straightforward interoperability with existing C libraries. First-class
  Rust interop was dropped by decision; `docs/vision.md` says why.
- Load, soak, cancellation, recovery and malformed-input testing.

**Everything else, which is ordinary work**

- Familiar surface syntax and documentation that does not require type theory.
- Editor support, debugging, profiling. Diagnostics and formatting exist and
  are held to a standard from phase 2 by decision A7; `khora lsp` is the
  language server, and the VS Code extension, Helix and Neovim configurations
  in `editors/` start it. There is no profiler.
- Logging, metrics and distributed tracing.
- Conventional container and cloud deployment.
- Editions, when something first needs one.

An important onboarding test is whether a competent Go, Rust or TypeScript
engineer can build, test and deploy a small Khora service after one day with
the documentation. If that is difficult, the language or its tooling still has
work to do. Engineers should not need to understand row unification, effect
evidence or Perceus before writing useful programs.

**That test has been run by agents and not yet by an engineer**: the
newcomer trials in `docs/audits/` built services from the published
documentation alone. Nothing in the toolchain stops a person running it.
There are published releases with checksums and build
provenance, installed by `install.sh` or `install.ps1` and switched with
`khora toolchain`; a project pins its compiler in `khora.toml`. Dependencies
are paths or git repositories at a pinned revision, added by `khora install`,
locked by commit and content hash in `khora.lock`, and held to what each one
was approved to reach (`khora approve`). There is no registry, so a package is
found by its repository. Until a newcomer has done it, every claim about
adoption on this page is a prediction.

## The goal

Khora should not be described as a financial language that happens to support
general programming. It should be a top-tier general-purpose language whose
strengths are demonstrated by financial systems because those systems are
unusually good at exposing unreliable design.

Success means both claims hold at once:

1. Khora is an excellent language for financial reconciliation and auditable
   systems.
2. An engineer with no financial background can reasonably choose Khora for an
   ordinary service, worker, CLI or platform component.

Finance provides the pressure. General-purpose engineering remains the product.
