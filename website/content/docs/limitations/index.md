---
title: Known limitations
sidebar:
  order: 0
---

Khora is pre-1.0. This page exists so users can tell the difference between a
language rule, a supported feature, and unfinished work.

**The ones most likely to affect you:**

- [What a signal does](#what-a-signal-does-and-the-three-shapes-it-does-not-reach)
  — `SIGTERM` and `SIGINT` unwind the program and run its finalizers, but a
  `main` with no cancellation point, a wait for a child process and Windows
  are not covered.
- [Nursery cancellation is cooperative](#nursery-cancellation-is-cooperative):
  a failing child cancels its siblings when it fails, but a sibling with no
  cancellation point runs on, and a body that keeps spawning keeps starting
  children.
- [Work taken off a queue survives cancellation, not a crash](#work-taken-off-a-queue):
  `Channel::claim` hands an unsettled job to its handler on every way out of
  the program except SIGKILL, a trap that nothing contains, and a handler cut
  short by `abort`.
- [A canceled fiber waiting on a child stops only when the child
  does](#a-canceled-fiber-waiting-on-a-child-stops-when-the-child-does), if
  it holds the child's last handle.
- [The two fiber backends behave differently](#the-two-fiber-backends-are-distinguishable)
  in scheduling order.
- [There is no bounded parallel map, and `Select` has no send
  branch](#concurrency-combinators); `timeout`, `race` and `Select` reach only
  what a cancel reaches.
- [Only Linux has a scalable I/O backend](#io-scaling-on-macos-and-windows)
  for the fiber scheduler; macOS and Windows wait on sockets with `poll`.
- [On one CPU, the scheduler can hang](#the-fiber-scheduler) a program in
  which a fiber blocks inside `Shared::update` on something another fiber
  must do. The default thread backend does not.
- [A `Map` whose numeric keys a client chooses can be made slow](#maps-keyed-by-untrusted-input):
  an `Int` key is bucketed by a fixed function, so colliding numbers can be
  computed ahead of time. Text keys hash under a per-run secret, except on
  WebAssembly, where the secret is the same in every run.
- [The HTTP server is a preview](#http-surface): `Router` may change in a
  minor release, outside the compatibility promise.
- [Database queries trail Go's](#performance-against-other-servers) on the
  TechEmpower query tests; JSON and fortunes do not.
- [A signature leaves a few things out](/docs/reference/capabilities/#what-a-signature-does-not-tell-you):
  output, traps, memory, elapsed time, and whatever C code does.
- [The permission table is not a sandbox](#the-permission-table-is-not-a-sandbox):
  it limits a program you trust, per program rather than per package; a
  symbolic link swapped between the check and the open is not caught, a grant
  that names a link moves with it, and a hard link is not followed.
- [A listener binds an address, never a name](#binding-an-address-and-dialing-a-name),
  and a connect to a name races its addresses with a fixed delay and no
  memory of which family worked.

## Target coverage

Khora has versioned toolchain artifacts and installers for the platforms the
project releases. The normal path is the installer documented in
[Installation](/docs/getting-started/installation/), not compiling the compiler
from source.

A target is only called supported when the compiler, runtime, linker/sysroot,
packaging, CI and deployment path work end to end. [Supported
targets](/docs/deployment/supported-targets/) lists the ones that do.

The toolchain runs on six: `x86_64-unknown-linux-gnu`,
`aarch64-unknown-linux-gnu`, `x86_64-unknown-linux-musl` and
`aarch64-unknown-linux-musl` (Alpine, and glibc older than 2.39),
`x86_64-pc-windows-msvc` and
`aarch64-apple-darwin`. Every Linux toolchain also builds static executables
for `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`, which run on
Alpine and in a `scratch` image; on Alpine that is what `khora build` produces
by default. What is not covered:

- **A glibc program from the Alpine toolchain** (`--target
  x86_64-unknown-linux-gnu` on Alpine): the link needs glibc, which Alpine
  does not have.
- **Windows on arm64**, and **Linux on arm64 from a Windows or macOS
  toolchain.**
- **A dynamically linked program for another architecture** —
  `aarch64-unknown-linux-gnu` from an x86-64 machine, say — because the link
  needs that architecture's glibc. Build it on an arm64 machine, or build a
  static musl executable, which every Linux toolchain does for either
  architecture.
- **A musl shared library** (`--lib` with a musl `--target`), which the build
  refuses: it would carry a second C library into the process that loads it.
  On Alpine, `--lib` without `--target` builds a library linked against
  Alpine's own musl, which needs `apk add build-base` for gcc's start files;
  it can be linked into a program or opened with `dlopen`.
- **A shared library from the musl toolchain on a glibc machine.** The musl
  toolchain runs anywhere, being static, but a library it built there would
  be musl's runtime linked to glibc, so `--lib` refuses unless the machine's
  C library is musl. The musl toolchain is the one installed on Debian 12,
  Ubuntu 22.04 and RHEL 9, so a shared library cannot be built there without
  building the compiler from source.

## Recursion depth and very large lists

Khora does not guarantee tail-call optimization, so a function that recurses once per element uses one stack frame per element. Running out of stack ends the program; it reports

```
khora: the stack ran out
```

on standard error and exits with the platform's stack-overflow status.

A spawned fiber has eight megabytes of stack on either fiber backend, which is what `main` gets by default on Linux and macOS and what a Khora program's `main` is linked with on Windows, so a recursion that runs in `main` runs the same on a fiber. [Traps](/docs/reference/traps/#running-out-of-stack) has how deep that goes.

**Where the message is verified.** On Linux, on every stack Khora code runs
on: `main`, a fiber on either backend, a test, and a stack that runs out while
the runtime is starting a thread or a process. On macOS and Windows it is
verified by continuous integration only, which covers `main`, a fiber on
either backend and a test on both, and the thread-start case on macOS.

**A thread a C library starts can still overflow silently.** Before the
runtime starts a thread or a process it makes sure 16 KB of stack is left, so
that an overflow lands where the message can be printed. A C library linked
through [`build.link`](/docs/reference/ffi/#link-against-a-native-library)
that starts threads of its own does not do that, and on Linux the C library
blocks signals while it starts one: a Khora stack that runs out during that
start ends the process with no message. It needs a call into such a library
from very deep in a recursion.

Every traversal in `std::core`'s `List` is written as a loop rather than as recursion — `length`, `fold`, `reverse`, `filter`, `take`, `drop`, `any`, `all`, `find`, `contains`, `zip`, `flat_map`, `sum`, and the `merge` inside `sort` — so walking a list of any size is safe. `List::sort` recurses only to divide, which is about `log2(n)` deep.

String operations are loops too. `split`, `join` and `repeat` handle inputs of
any size, and `join` is linear rather than quadratic in the length of its
result.

`std::json` reads and writes documents of any length with loops. Nesting is
the exception: each level of `[` or `{` takes a stack frame, so `parse`
refuses a document nested deeper than 512 levels with a `JsonError` rather
than letting the document decide how much stack it uses, and
`parse_with_depth` takes another limit. `encode` and `Show for Json` have no
limit and recurse once per level of a `Json` the program built itself: one
nested 200,000 levels deep runs the stack out in a debug build. A `Json` that
came from `parse` is at most 512 levels deep, so only a value the program
nests by hand can reach that. A derived `Eq`, `Ord` or `Show` on a deeply
nested value of the program's own recursive type recurses the same way.

**`fold_lines` copies a long line once per chunk it spans.** It reads a file
64 KB at a time and joins what is left of an unfinished line to the next
chunk, so a line longer than a chunk is copied again for every chunk it
crosses: the cost grows with the square of the line's length. A file of
short lines is unaffected. A 16 MB file with no newline took 819 ms in a
release build, against 19 ms for the same bytes in 1 KB lines, and doubling
the line quadruples the time. To read a file that may be one long line, use
`fold_chunks` and split it yourself, or `read_text` when it fits in memory.

Releasing a value costs no stack either: reference counting frees a value's children through a queue rather than by recursing, so letting go of a long list is a loop like walking one. A million-element `List` sorts.

What is left is ordinary recursion that somebody writes. A function that calls itself once per element of its input will use a frame per element, and no analysis in the compiler turns that into a loop.

`Array<A>` and `Vector<A>` are the better shape for a large indexed collection; a list is for building front-to-back and walking once.

## Package ecosystem

Dependencies can be pinned reproducibly to git revisions, or to versions tagged in a git repository. A [package index](/docs/reference/modules-and-packages/#finding-packages) lists packages by name for `khora search` and `khora install <name>`, but there is not yet a broad third-party ecosystem to find in it.

**Five packages are maintained in the Khora repository**, and they are what "the ecosystem" means today: [`postgres`](/docs/packages/postgres/), `ai` — the effect a caller names when it wants model inference — `otlp`, an exporter for `std::trace` over OTLP/HTTP JSON, [`plugin_host`](/docs/packages/plugin-host/), which loads and calls sandboxed plugins, and [`prometheus`](/docs/packages/prometheus/), counters, gauges and histograms served for Prometheus to scrape. [Packages](/docs/packages/) lists all five and gives the version of each that goes with each toolchain. They are the five packages the index lists; a third-party package it does not list is found by its repository's URL.

**One database driver is published: `postgres`.** `std::db` defines `Db`, transaction semantics and cancellation behavior, and [`packages/postgres`](/docs/packages/postgres/) satisfies that interface — it speaks the wire protocol directly, authenticates with `scram-sha-256`, and supplies the `Db` handler. Depend on it with `khora install postgres`. **SQLite and D1 have no driver yet.** SQLite is to be a first-party package beside `postgres`, not part of `std`. Until then a program that needs one writes its own handler — `Db` is a record of closures, so that is a day's work and a test double is a few lines — over a native client it links with [`build.link`](/docs/reference/manifest/#build--what-to-produce).

**`postgres` connects to a remote host over TLS, verified.** A connection
to anything but a loopback address asks the server for TLS before it sends
anything else, checks the certificate and the host name, and is refused by a
server that does not offer TLS: there is no cleartext fallback, and libpq's
`sslmode=prefer` and `allow` mean the same as `require`. Connections to
`localhost` and to a loopback address written out in full (`127.0.0.1`,
`::1`) are plain TCP unless TLS is asked for; a name that only starts like
one, such as `127.0.0.1.nip.io`, gets TLS. **Client
certificates and `SCRAM-SHA-256-PLUS` channel binding are not offered**, so a
server that requires either refuses this driver. See [the package page](/docs/packages/postgres/#tls).

**A dependency cannot link a native library on your behalf.** `build.link` is read from the root package's manifest and nowhere else, so a package that ships an archive and declares `extern fn` against it cannot put a flag on your link line — a transitive package adding a native library to your build would be a supply-chain change with no signal at the place that would have to consent. The package does the work and documents one line for you to add, which means every native library a program links can be read off its own manifest. [Foreign function interface](/docs/reference/ffi/#link-against-a-native-library) has the shape.

## Cryptography

[`std::crypto`](/docs/stdlib/api/crypto/) has SHA-256 and SHA-512, HMAC with
constant-time verification, a constant-time byte comparison, hex and base64,
and random bytes from the operating system. **It has no ciphers, no
authenticated encryption, no public-key signatures (Ed25519, ECDSA), no key
exchange and no password hashing (argon2, scrypt, bcrypt).** TLS for HTTP
connections is in [`std::net::tls`](/docs/stdlib/api/net/tls/). For the rest,
bind a native library through the [foreign function
interface](/docs/reference/ffi/). `std::crypto` is not available when compiling
for WebAssembly.

## Editor tooling

`khora lsp` provides compiler-backed diagnostics, hover, formatting, completion, signature help, go-to-definition, references, document/workspace symbols, semantic tokens, code actions, code lenses, and inlay hints.

[Rename](/docs/getting-started/editor/) covers every kind of name except a module, across the files of the opened folder, or says why it cannot. It does not edit dependency code outside the opened folder or in the package store, and it does not know about another project that depends on this one. It refuses a field or a case that a derived `Show`, `Encode` or `Decode` writes out, and a name used in a file for another platform. It also refuses a new name for a local or a parameter that is already bound anywhere in the same function, even where that binding is in a separate `match` arm and could not have been captured. Further refactoring operations are editor-tooling work.

**The language server reads lint and formatter settings and dependencies once, when it
starts**, from the `khora.toml` at the root of the folder the editor opened.
An edit to the manifest or to a lint group file, or a dependency installed
while the server is running, takes effect after it restarts. Opening a
workspace root reads its members' source files but does not resolve their
individual dependencies; open the member directory for dependency-aware
editor checks. A workspace's `[workspace.lints]` and member manifests are not
consulted for lint levels when the workspace root is opened, so the levels it
shows can differ from what `khora check` reports in a member package. The
command-line check is the authority.

See [Editor setup](/docs/getting-started/editor/) for the language-server command and client setup.

## A few errors are found only by `khora build`

Almost every error is found by `khora check`, which runs per file and names the
file and line it is in. A small number are found only while generating code,
for code something the build compiles reaches:

- a generic function that calls itself at an ever larger type
  (`grow(Option::Some(a), n - 1)` inside `grow<A>`), reported as "`grow` needs
  endlessly many specializations" with no file or line;
- a call, through a trait bound inside a generic function, to an impl method
  declared without a body, reported at the call by the method's internal name
  (`Size#String::size`).

**Search your own sources for the name the message gives** when it carries no
location. `khora check` passing and `khora build` failing is always worth
[reporting](#reporting-a-limitation): each one is a rule the checker has not
learned.

## Standard-library API docs

`khora doc` generates the checked-in standard-library API reference from compiler-resolved declarations plus `///` and `//!` documentation comments. `khora doc --check` is used to detect drift between the source declarations and generated pages.

Two important documentation-tooling gaps remain:

- An example in an API entry is type-checked and not executed. One that uses a name it never declares is checked for everything except what depends on that name.
- Generated signatures name referenced types but do not yet cross-link those type names to their API pages.

See the [Standard library](/docs/stdlib/) entry point for the generated reference.

## HTTP surface

Assume nothing beyond what this section lists.

**`Router` is a [preview](/docs/reference/compatibility/#preview-items).** It is
the only HTTP server in `std`, and its signatures and behavior may change in a
minor release without counting as a breaking change. `Request`, `Response` and
`HttpClient` are not previews. `khora check` warns at each use of `Router`
until the manifest allows it.

**The verbs are `GET`, `POST`, `PUT`, `PATCH` and `DELETE`, routed to
handlers, plus `HEAD` and `OPTIONS`, which the router answers from what is
mounted unless you mount a handler for them.** Anything else — `TRACE`,
`CONNECT`, an extension method — is answered `400` and the connection closed,
because `Method::of` does not name it and an unparsed request line is a
malformed one as far as the reader is concerned. The failure is silent from the
client's side: a `400` to a verb the server does not know reads as the client's
mistake.

**A request is capped at 8 KB by default, headers and body together, and the
cap is configurable.** Past it the server answers `413` before parsing
anything, so the handler never runs. The number answers "how much may an
unauthenticated client make a server hold" rather than "how large can a
request be" — nothing in the parser recurses per byte or per line, and a
39,808-byte request carrying 2,001 headers parses when the limit admits it.
`Router::holding` sets another; the buffer is allocated once at that size per
connection, so it multiplies by the connection bound below when deciding what
a full server costs. There is no multipart decoding, and a body must be UTF-8
text. **A response body can be streamed; a request body cannot.**
`Response::streamed` writes a body while a producer produces it, chunked for an
HTTP/1.1 client and ended by the close for an HTTP/1.0 one, and `Sse` writes
server-sent events through it. A request body is read whole, up to the limit
above, before the handler runs. `HttpClient` accepts a response framed by
`Transfer-Encoding: chunked` and hands the caller the whole de-chunked body,
so a streamed answer can be called but is not read as it arrives. A streamed
producer is stopped when its client leaves, and a client that shuts down its
sending half and goes on reading counts as one that left. There is no
HTTP/2, no WebSocket, and no compression.

**A body is framed by `Content-Length` or by `Transfer-Encoding: chunked`, and a
request whose end is not certain is refused and its connection closed.**
Nothing after a refused request is read as another. A chunked body reaches the
handler whole and without its chunks, held to the same size as a counted one;
chunk extensions and trailers are dropped. Refused with `400`:

- a `Content-Length` that is not digits alone — a sign, a list, anything after
  the digits, nothing at all, a number too large for `Int` — or more than one
  `Content-Length`, even when they agree;
- `Transfer-Encoding` beside `Content-Length`, or on a request that is not
  HTTP/1.1;
- a header line that is not a name, a colon and a value: a space before the
  colon, a line folded under the one above it, no colon, a character that no
  header name may have;
- a line ended by a bare line feed or a bare carriage return, or a NUL in the
  headers. `printf 'GET / HTTP/1.1\n\n' | nc` is refused, not answered;
- a chunk that is not framed as one, and a request that stops before its end.

Any `Transfer-Encoding` other than `chunked`, alone and once, is `501`. There
is no `100 Continue`: a client that sends `Expect: 100-continue` waits until it
gives up on the interim answer and sends the body anyway.

**A client has ten seconds to send a request's headers, from their first byte,
and sixty more to send its body.** Past either it is answered `408` and the
connection is closed, and so is a client that goes silent for ten seconds in
the middle of a request. A connection that is silent for ten seconds between
requests is closed with no answer. Sixty seconds cuts off a large upload that
is slow and still moving: 1 MB needs 140 kbit/s and 10 MB needs 1.4 Mbit/s.
`Router::reading_within(head, body)` sets both limits. The ten seconds of
silence cannot be changed. A client still sending when it is refused may find
the connection broken before it reads the answer; over TLS a large upload
usually does.

**A client has to take at least 32 KB of its answer in every thirty seconds that
the server waits for it**, or the connection is reset. That lets go of clients
that read nothing, and of honest ones slower than about 5 KB a second or paused
for longer. `Router::sending_at_least(bytes, millis)` sets both numbers. On
Windows what counts is what the operating system takes from the server, which is
ahead of what the client has read by the size of its buffers.

**The server serves 256 connections at once unless it is told otherwise.**
`Router::serving_at_most(n)` sets another number for `Router::listen` and the
TLS form; an accepted connection is a fiber that is inside your handler (or a
streamed response's producer) for as long as it runs. There is no second,
smaller pool that handlers queue for, so that one number is both the most
connections served at once and the most handlers running at once. A
connection past it is not accepted until one ends: the operating system holds
it in the listening socket's queue, up to 511 connections or the system's own
lower cap, and past that queue Linux drops new connections and the client
retries. The server logs one line, at most once a minute, when the last place is
taken.

**The answers the router gives by itself cannot be observed from the
program.** A `404`, a `405` or a refused request reaches no handler, and there
is no hook to log or count one. [Serve HTTP requests](/docs/cookbook/http-service/) discusses
choosing the number.

**`HttpClient` refuses an answer that breaks HTTP, with `CallError::Malformed`.**
Two lengths that disagree, a length beside `Transfer-Encoding`, a coding other
than `chunked`, a status that is not three digits, a header line with no colon
and a control character in a header are all refused, and a browser or `curl`
reads some of them.
[`CallError::Malformed`](/docs/stdlib/api/net/http/) lists what is refused and
what is read although it is untidy. There is no lenient mode: to call a server
that answers so, put a proxy that repairs its answers in between. Headers and
bodies have to be UTF-8, so an answer with a Latin-1 byte in a header is
refused too. Bytes that come after an answer has ended are dropped and not
reported, so a `Content-Length` that is too small, alone, gives a short body.

**An `HttpClient` call with no deadline can wait forever on a peer that
stops reading.** `HttpClient::within(0)` (or any value of zero or less) sets
no deadline over the call. What bounds it then is `default_answer_timeout`:
thirty seconds on the connect plus the TLS handshake together, and thirty
seconds of silence on each read, renewed by every byte. Writing the request
is not bounded. A `POST` whose body is larger than the socket buffers, sent
to a server that accepts and never reads, waits until the server goes away.
A client with a deadline -- `HttpClient::real()` or `within` with a positive
value -- ends such a call when the deadline passes.

## Name lookups hold a thread each

**A host name is resolved by the operating system's resolver, on a thread
that waits for it, and at most 32 run at once.** `connect_to`,
`std::net::tls::connect` and the HTTP client each look a name up this way; an
IP address needs no lookup. The threads are started only as lookups need them,
so a program that never resolves a name has none. `KHORA_LOOKUP_THREADS` sets
the number, up to 1024.

A resolver that does not answer holds its thread until it gives up, which
takes seconds, and a canceled caller or one past its deadline cannot shorten
that: the caller stops waiting at once, and the thread does not. With 32
lookups stuck that way, the next one waits for a thread to come free, and its
own cancel or deadline ends the wait, however many lookups are waiting ahead
of it. File reads and process waits run
on a separate pool and are not held up. An asynchronous resolver, which would
let a lookup be abandoned without holding a thread, is planned; no version is
promised for it.

## Performance against other servers

On the TechEmpower read tests, run against PostgreSQL on one machine with
Khora on the scheduler backend, the **database query tests trail Go**: the
single-query test reached 74% of Go's requests per second and the 20-query
test 84%. The JSON test was ahead of Go (114%) and fortunes level with it.
Tail latency was at or below Go's in every test except the single query, where
the 99th percentile was 6.7 ms against Go's 6.4 ms. These are one run on one
machine, not a published benchmark; [Performance](/docs/performance/) says
what a figure has to satisfy before it is published, and why.

## The permission table is not a sandbox

`[permissions]` limits a program you trust; it does not contain code you do
not. [Capabilities](/docs/reference/capabilities/#what-the-permission-table-is-and-what-it-is-not)
has the whole model. What it leaves open:

- **Grants are per program, not per package.** Every dependency holds what the
  root package's table grants, and a dependency's own table is not read. A
  dependency cannot make a real capability for itself (only the program's entry
  points may call `FsRead::real()` and the like), so every capability it holds
  was handed to it; within that, it holds the whole program's grants. What
  each dependency reaches is recorded per package in `khora.lock`, and a build
  refuses one that comes to reach more until `khora approve` ([What each
  dependency reaches](/docs/reference/modules-and-packages/#what-each-dependency-reaches));
  that is a change to review, not a limit on what the approved reach does.
- **A signature is not a full account of what a function does.** It names the
  capabilities the function and everything it calls reach through; [what it does
  not tell you](/docs/reference/capabilities/#what-a-signature-does-not-tell-you)
  is a short list, with printing, traps and elapsed time on it.
- **What an `extern fn` does is not checked at all.** A function that calls one
  says `foreign: Foreign`, and the `extern` key decides which packages may
  declare one; nothing the table says applies to what the C code then does. A
  dependency's `extern fn`s are part of its recorded reach, so one that starts
  declaring a new one is refused until approved.
- **A symbolic link that changes between the check and the open.** `std::fs`
  follows the links on a path, checks where they lead, and then opens the path
  — which follows the links as they are at that moment. Something else on the
  machine that can replace a link inside a granted tree in that window can
  send one operation outside it. The open does not itself refuse to leave the
  granted tree.
- **A symbolic link that a grant names.** Grants are followed on every
  operation too, so `./data/**` with `data` a link covers wherever `data`
  points when each operation runs. Whoever can replace that link moves the
  grant itself, for every operation until it is changed back — not one
  window, but all of them.
- **Hard links.** A hard link is the file under a second name and leads
  nowhere, so there is nothing to follow: one inside a granted tree reaches
  the file, wherever else the file appears. A grant limits the names a
  program may use, not the files behind them.
- **The check walks the file system** under any grant narrower than `**`: one
  look per path component, and one per link, for the path and for each grant,
  on every file operation.
- **`std::net::tls::upgrade`** secures a socket the program already has, so
  it dials nothing and checks no grant; the connect that made the socket did.

For code you do not trust, run it in a separate process, a container or a
virtual machine, and give that boundary only what the code may have.

## Binding an address and dialing a name

- **A listener binds an address, never a name.** `listen_on` and
  `Router::listen` take an IPv4 address, an IPv6 address without brackets,
  `0.0.0.0` or `::` for every interface, or `localhost`, which is
  `127.0.0.1`. Any other name binds nothing: nothing is looked up. A
  service that should listen on "whatever `db.internal` is" resolves it
  itself and passes the address.
- **`::` takes IPv4 as well only where the system allows one socket both
  families**, and only when `[permissions] listen` grants IPv4 on every
  interface for that port too. Linux, macOS and Windows allow it; a Linux
  kernel booted with IPv6 disabled binds nothing on `::`, and the bind
  fails.
- **A `listen` grant compares addresses, not interfaces.** A grant for
  `127.0.0.1:8080` does not cover `0.0.0.0:8080` or `[::ffff:127.0.0.1]:8080`,
  even where those would answer on loopback too, and a grant cannot name an
  interface by its name (`eth0`) or by a zone (`fe80::1%eth0`).
- **A connect to a name races its addresses, Happy Eyeballs style, with a
  fixed 250 ms delay.** IPv6 is tried first and the families alternate; the
  next address is dialed 250 ms after the one before it, or at once when
  that one fails. What is not done: there is no memory of which family
  worked last time, so a network whose IPv6 drops packets pays the 250 ms
  on every connect to a name with an IPv6 address (one that refuses IPv6
  outright pays nothing); the lookup itself is the system
  resolver's, run on a pool thread, and answers both families at once, so
  there is no wait for one family's answer; and the addresses within a
  family keep the resolver's order. A connect to an address written as one
  dials only that address.

## What a signal does, and the three shapes it does not reach

`SIGTERM` and `SIGINT` become a **cancellation at the root of the program**.
There is no new API and nothing to spell: a program observes a signal as the
cancellation it already knows how to observe, so nursery cancellation runs,
scoped finalizers run, an open `std::db` transaction is rolled back, and the
process exits **130**. `Ctrl-C` is `SIGINT` and behaves the same way.

**A program serving HTTP finishes its requests first.** A `Router` stops
accepting and has up to eight seconds, or what `Router::stopping_within` says, to
answer the requests it has begun; the cancellation comes after the last answer.
A second signal during that wait brings the cancellation at once, and the
paragraph below is then about the third. [Stopping a
service](/docs/cookbook/http-service/#stopping-a-service) has the order.

**The second signal is forceful.** The runtime restores the default
disposition and re-raises, so the process dies the way the platform says —
a real `WIFSIGNALED`, not an `exit(143)` that prints the same number. The
operator holds the deadline for the unwinding: nothing in the runtime limits
how long finalizers take, so `TimeoutStopSec` or
`terminationGracePeriodSeconds` is what does.

Measured, on a program with a scoped finalizer in a fallible loop:

```
kill -TERM -> exit 130; the finalizer ran
kill -TERM twice -> killed by signal 15 mid-finalizer
```

### What this does not cover

**A `main` that reaches no cancellation point dies rather than unwinding.**
Such a `main` — no loop, no blocking call, no call to a function that has one
— has nowhere to stop, so the runtime uses the platform's default instead:
default disposition, re-raised at once. The program still answers `kill`, at
wait-status 143 with no finalizers. Any `main` that loops, serves or waits
takes the graceful path, whatever its `raises` row.

**A compute-bound call to foreign code still delays the shutdown.** A fiber is
asked to stop at a cancellation point, and a single C call already in progress
is not one: it finishes first. The status is the truth about the outcome and
not about the latency.

**Waiting for a child process is not a cancellation point.** `process.run`,
`process.output` and `process.shell` wait for the program they started in one
blocking call, so a fiber inside one stops only after that program exits. The
program is not killed when the fiber is canceled; whether it should be is not
decided. Put a bound on the program itself (`timeout 10 ...`) where that
matters.

**A change function that never returns cannot be stopped.** A
`Shared::update` or `modify` change function holds the cell's lock, so
nothing in it stops at a cancellation point -- not even after `Fiber::abort`
or `cancel_within`. A blocking call inside one gives up, but a loop that never
ends holds the lock, and the fiber, until the process ends.
[Sharing](/docs/reference/sharing/) has the rule.

**Windows has none of this.** Windows has no `SIGTERM`, and no way for an
arbitrary process to ask another to stop: `TerminateProcess` is `SIGKILL` with
no notice and nothing to observe. The console events (`CTRL_C_EVENT` and its
two siblings) are not wired up in this release. A Ctrl-C in a console therefore
ends `khora run` and the program it started, both at once, and ending `khora
run` from another process leaves the program running.

**`khora run` passes on `SIGTERM` and `SIGINT` and no other signal.** A
`SIGKILL` or a `SIGHUP` to `khora run` alone ends it and leaves the program
running.

So a program that must not lose work should still be crash-only, because
`SIGKILL`, a power cut and the cases above all remain. Replace a state file with
`save_text`, which leaves the old contents or the new, whole, and returns once
the new ones are on the disk: [Save a file
safely](/docs/cookbook/saving-a-file/). `write_text` does not do that: it
empties the file first. `append_text` leaves what the file held, but a program
that is killed or a disk that fills can cut the last record off, and a power cut
can lose the last ones, because nothing in `std` flushes an append to the disk. The ordinary deploy on Linux or macOS — one
`SIGTERM` to a program whose `main` loops, serves or waits — is not one of
them.
[Running on Linux](/docs/deployment/linux/) and
[Containers](/docs/deployment/containers/) say this in the setting where it
bites.

## The fiber scheduler

A fiber is an operating-system thread. The M:N scheduler — stackful coroutines on a worker pool — is built and is opt-in with `KHORA_FIBERS=scheduler`.

It is not the default, for three reasons, and one of them is a gap rather than a preference:

- Threads are faster at the connection counts a service runs at.
- The scheduler exists for fiber **density**. A hundred thousand waiting
  fibers measured about 4 KB each on Linux as well as Windows, but on Linux
  each fiber's stack and its guard page are two memory mappings, so a process
  with more than about 32,000 fibers needs `vm.max_map_count` above the 65,530
  many distributions set by default. Each fiber also reserves eight megabytes
  of address space for its stack, so a host with `vm.overcommit_memory=2`
  runs out of commit long before it runs out of memory.
- It is the less-exercised path, and therefore the likelier home of the next runtime bug.

The two backends are distinguishable under cancellation — see [The two fiber
backends are distinguishable](#the-two-fiber-backends-are-distinguishable)
below — so the default cannot change without a breaking-change note.

**A known defect: on one CPU, the scheduler can hang a program in which a
fiber blocks inside a `Shared` change function.** If a fiber inside
`Shared::update` or `modify` waits on a channel, and the fiber that will send
on it then needs the same cell, the scheduler hangs when the process may run
on only one CPU — a one-vCPU container or VM, or `taskset -c 0`. With two or
more CPUs it finishes. The thread backend finishes either way. Measured on
x86-64 Linux with the scheduler pinned to one CPU: 10 of 10 runs hung, against
0 of 10 on two CPUs and on four. The change function holds its worker's thread
while it waits, and with one worker nothing else can run the fiber it is
waiting for. [Sharing](/docs/reference/sharing/) already advises keeping
blocking work out of a change function; on one CPU under the scheduler, that
advice is required.

## I/O scaling on macOS and Windows

This matters only under `KHORA_FIBERS=scheduler`. Under the default thread
backend each fiber is an operating-system thread waiting on its own socket, and
the ceiling is threads rather than the wait.

Under the scheduler, a fiber waiting on a socket parks and one reactor wakes it
when the socket is ready. **On Linux that reactor uses `epoll`**, which returns
only the sockets that are ready. **On macOS and Windows it uses `poll`**
(`WSAPoll` on Windows), which hands the kernel every watched socket on every
wait, so the cost of one wait grows with the number of open connections.

The scheduler exists for fiber density — many mostly idle connections — and
that is exactly the case `poll` serves worst. A program built for tens of
thousands of long-lived connections should run on Linux. macOS would need a
`kqueue` backend and Windows an IOCP one; neither exists.

## Characters and strings

A `String` is UTF-8 and is indexed in **bytes**. `String::slice` stops the program if a cut lands inside a character, so ask first:

```khora
let safe = String::slice(text, 0, String::next_boundary(text, 20));
```

`is_char_boundary`, `next_boundary`, `previous_boundary`, `char_at`, `chars` and `char_length` are the character-level API; `byte_length` is the constant-time one and `char_length` walks.

The character predicates — `Char::is_digit`, `is_alpha`, `is_whitespace`, `to_upper`, `to_lower` — are **ASCII only** and say so in their own documentation. Unicode case mapping and the full `Nd` category are not in `std`, deliberately: they need tables that would double its size, and a library is the right place for them.

## Maps keyed by untrusted input

**A `Map` whose keys come from a client is protected when the keys are
text, and not when they are numbers.** `Map` is a hash table, and if a client
can predict which bucket a key lands in, it can send a set of keys that all
land in one. Each insert or lookup then walks a chain as long as the map, so
the map takes time in the square of its size.

A `String` hashes under a key drawn from the operating system once per run,
so a set of strings that collides in one run is a set of ordinary keys in the
next. That covers a JSON object's members, which `std::json::parse` stores in a
`Map<String, Json>`, and query strings, path parameters and headers. It also
means a `Map` keyed by text reports its entries in a different order on every
run.

**On WebAssembly, text keys are not protected.** A program built for `wasm32`
has no operating-system randomness to draw the key from, and its key is the
same in every run, so a set of colliding strings can be computed once and sent
to every instance. A wasm program that builds a map from a client's keys should
use `Dict` for it.

An `Int` is its own hash, and the map spreads it over buckets with a fixed
multiplication anybody can repeat, so a client that chooses numeric keys can
still make them collide. So can a client choosing any key whose `Hash` is
built only from numbers, including a derived one. For a structure keyed by
client-chosen numbers that can grow large, use `Dict`, which is ordered by
comparison rather than by hash and has no worst case of this shape.

## Anonymous union types

There is no way to write "an `Int` or a `String`" **inline**, as the type of a value, without declaring anything.

A named [variant type](/docs/reference/types/#variant-types) — a discriminated union, in other languages' words — is how "one of several" is expressed, and it is exhaustively checked:

```khora
pub type Answer =
  | Number(Int)
  | Text(String);
```

What is missing is the anonymous form. Declaring `Answer` is the cost, and the compiler's exhaustiveness checking is what it buys.

`+` joins the failure types of a `raises` row and means nothing outside one; `T: Eq + Show` is the other meaning of the symbol, a trait bound, and works as it does in Rust. Writing `Int + String` in a value's type is refused by name rather than by a parse error.

Handling a wider row needs no combined type either. [`catch`](/docs/reference/failures/#handle-failures-with-catch) matches per type, and [`attempt`](/docs/reference/failures/#attempt) takes a body that raises any number of types: its `Err` is a [`Raised`](/docs/reference/failures/#failures-as-values), which holds one error and remembers which type it is. What needs the declaration is a *value* that is one of several types, such as a field or a parameter.

[The unions design note](https://github.com/codyspate/khoralang/blob/main/docs/design/unions.md) records what an anonymous union would mean, what it would cost, and why existentials are not part of the same question.

## A canceled fiber waiting on a child stops when the child does

`Fiber::wait` and `Fiber::join` are cancellation points: a parent canceled
while waiting stops there and does not run the statement after it, whether or
not the child can fail. **But if the parent holds the last handle on the
child, it does not finish stopping until the child has**, because the handle
is released on the way out, and a canceled fiber releasing the last handle on
another passes the cancellation on and waits for it. So that parent's latency
is the child's: however long the child takes to reach its own next
cancellation point. A child that reaches one often -- a loop, a call, a sleep
-- stops at once.

A parent that waits on a child somebody else also holds stops at once: its
release is not the last, so it does not wait.

Releasing the last handle *without* being canceled waits for the child and
does not stop it: a `main` that returns while holding a handle on a fiber
that never ends does not exit. Cancel it first.

`Fiber::outcome` hands back an answer without unwinding the asker when the
answer is wanted.

## Finalizers under `abort`

`Fiber::abort` (and a `cancel_within` deadline that runs out) stops a fiber
at its next cancellation point, cleanup included. **Every registered
finalizer still starts, and runs until the first loop trip, `!` or blocking
call it reaches**, in its own body or in a function it calls. A blocking
call is a `receive`, a `send` that has to wait, a sleep, a `join`; it stops
the finalizer there, and does not hand it a made-up answer such as a `None`
from a channel that is still open. Calling a function, directly or through a
function value, does not stop it before then. That holds however the
finalizer was registered — a lambda written in `Region::defer`, a lambda
bound to a `let` first, a named function, one that arrived as a parameter,
or the release `acquire` registers:

```khora
let finalizer = fn () => give_back(conn);
Region::defer(region, finalizer);
```

So put the step that must happen in a finalizer before anything that can
wait or loop: under `abort`, the first wait or loop trip is where it ends.
A finalizer made only of calls and `Shared::set` runs to its end. An `abort`
that arrives while a finalizer is already running is acted on at its next
cancellation point of any kind, a call included. A plain cancel does not
stop cleanup at all; only `abort` does.

## Concurrency combinators

`timeout`, `race` and `Select` are in `std::core`
([Concurrency](/docs/reference/concurrency/) has them). What is still missing:

- **No bounded parallel map.** Mapping a function over a list with at most
  `n` in flight is written by hand, with `bounded_nursery` and a `Shared` or a
  `Channel` for the answers.
- **`Select` receives only.** There is no branch that waits for room to send;
  a send that must not wait is `Channel::offer`.
- **Each reaches only what a cancel reaches.** A deadline or a lost race stops
  work at its next cancellation point, so a loop with no `!`, call or
  blocking operation in it runs to its end first, and so does a foreign call
  in progress (see the section above).
- **`race` branches are `SharedFn`s with a `Share` answer**, because they run
  on fibers of their own. `timeout` runs on the calling fiber and has neither
  requirement.
- **A race loser in a socket read on the thread backend takes up to about
  50 ms to stop**, the length of the slice its read waits in between looks at
  the cancel flag. On the scheduler backend, and for a loser in a sleep, a
  receive or a connect on either, it is a millisecond or less.

**Channel fan-in is concurrent.** Two 2000 ms fibers take about 2.1 seconds
whether the parent reads their results off a `Channel::bounded(4)`, joins both
handles, or uses `join_all` — measured three runs per backend on x86_64 Linux,
and indistinguishable under `KHORA_FIBERS=scheduler`. At 500 ms per fiber over
25 runs the three are 518, 514 and 516 ms.

Two smaller things a supervisor meets on the way. `Fiber::wait` tells you
nothing about how the fiber ended. `Fiber::canceled` answers whether the fiber
was *stopped*, without waiting and without unwinding the asker, so a supervisor
can tell a shutdown from a fault; `Fiber::outcome` goes one step further and
hands back `Answered(value)` or `Stopped`, raising only when the child
*failed*. A `join` on a canceled fiber still unwinds its caller, and at the
entry point still ends the program at 130, so `outcome` is the call for a
caller that wants the answer and tolerates a stop. A stopped fiber's partial
progress is never handed back; to keep it, the child writes a `Shared` cell.

**A failure nobody takes is reported on standard error, once per fiber that
ends holding it, when that fiber's last handle is let go of:**

```
khora: a fiber ended with an error nobody was waiting for
```

It does not change the exit status and cannot be suppressed. What counts as
taking the failure:

| how the program treats a fiber that raised | the line |
| --- | --- |
| `Fiber::join`, `Fiber::outcome` or `Fiber::wait` hands back the error | not printed by that fiber's handle; the error belongs to whoever took it (the rows below) |
| a nursery child; the nursery raises `ChildFailed` | not printed: `ChildFailed` is the report |
| a nursery child, and the nursery's body raised or was canceled first, so no `ChildFailed` | printed once per such child, as the nursery ends |
| the handle is let go of and nothing took the error (end of its block, a `Fiber::wait` whose waiter was canceled before the child finished, or nothing at all) | printed once, when the handle is let go of |
| two or more fibers each take the error with `join` or `wait`, pass it on with `!`, and their own handles are let go of unjoined | printed once per such fiber: each one carries its own copy of the error |
| the error was handed back, and then dropped: a `catch` arm that is canceled before it acts on it, or `attempt(fn () => Fiber::wait(c)!)` whose `Result` is discarded | not printed: the error was taken, so nothing reports it — handle it where it arrives |
| `Fiber::detach` | not printed: detaching says the answer is not wanted |
| the fiber was canceled rather than failing | not printed: a cancellation is not a failure |

**The line marks when the handle went, not when the fiber failed.** A handle
let go of at the end of a block reports right there. One bound in `main` and
never joined reports after `main`'s last line, as the program exits. One held
by a loop that never ends reports only when that loop is stopped — on
`SIGTERM`, as the unwind releases it — and until then the failure is silent.
A supervisor that has to notice a failed worker while it runs asks
`Fiber::finished` and then `Fiber::join` or `Fiber::outcome`; [Serve
HTTP](/docs/cookbook/http-service/#stopping-a-service) has the loop.

`Channel` has no zero-capacity rendezvous. `Channel::bounded(0)` gets a capacity of one rather than a rendezvous, deliberately.

## Nursery cancellation is cooperative

A child that fails cancels its siblings at the moment it fails, whichever
order they were spawned in: an older sibling asleep for a second is canceled
within milliseconds of a younger one raising. Every child is still waited for
before the nursery raises `ChildFailed`. What a cancellation cannot do is stop
work that has no cancellation point — a long computation with no loop, call or
`!` in it runs to its end, and the nursery waits for it.

A failure cancels the children running at that moment, and every failure
does: a child spawned after one failure is canceled by the next. A body
that goes on calling `nursery.spawn` after a child has failed starts those
children, and a bounded nursery admits them as room frees up. Stop
producing work explicitly when that matters, for instance by having the
producer check a `Shared` flag the failing work sets. A bound of `n` is exact
either way: at most `n` children run at once, and a limit below 1 is refused.

`Fiber::cancel` on a fiber whose body is a nursery returns at once and cancels
the children too. The `Fiber::wait` after it still waits for every child,
including one with no cancellation point.

## Work taken off a queue

`Channel::claim` makes a job taken off a channel impossible to lose silently
inside a running program: an unsettled claim runs its abandon handler on
return, raise, `break`, discard, cancellation, and the first SIGTERM or
Ctrl-C. What it does not reach:

- **SIGKILL, running out of memory, power loss.** No cleanup runs, and the job
  in an in-memory channel is gone.
- **A trap with no `contain` to take it** (overflow, `todo()`, an index out of
  range, on a fiber with no `contain` of its own, or past the trap budget)
  ends the process at status 134 without running cleanup. A trap that a
  `contain` takes -- which includes one in a `Router` handler -- leaves the
  way a cancellation does.
- **`Fiber::abort`** starts the handler, which runs until the first loop
  trip, `!` or blocking call it reaches. A handler made of `Channel::offer`
  and `Shared::set` has none and runs to its end; one with a loop or a wait
  may be cut short partway.
- **A foreign call that never returns** is not a cancellation point, so the
  claim is never abandoned.
- **A claim kept in a long-lived structure** is abandoned only when its last
  reference goes; one held by a reference cycle never is.

A plain `Channel::receive` followed by a call that can stop still loses the
job on a cancel, and the compiler does not warn about it. [Take work off a
queue safely](/docs/cookbook/taking-work-off-a-queue/) has the measurements
and the hand-written pattern for values that do not come from a channel.

## The two fiber backends are distinguishable

Under cancellation the two backends answer alike: a fiber in `clock.sleep`, on
a channel, on a socket read or on another fiber is woken by a cancellation on
either one, and stops there. What still differs is scheduling -- which fiber
runs when, and how many run at once -- so a program that depends on an order
the language does not promise can see which backend it has.

Cancellation unwinds at a point, not between arbitrary instructions --
[Concurrency](/docs/reference/concurrency/) has the model and the list of
points.

## Cross-compilation and WebAssembly

The compiler can emit an object for a triple it cannot link, and
[Supported targets](/docs/deployment/supported-targets/) lists which triples
have been carried all the way to a running binary. Only those are called
supported.

WebAssembly needs more than a triple: a Worker or a browser has no filesystem
and no sockets, so `std` would need a platform surface shaped for the host.
What a wasm build gives you is a library module that runs Khora code and
imports nothing: one thread of control, no cancellation, no `Fiber::spawn`, and
`print` and trap messages that go nowhere because the module has no output to
write them to. Cloudflare Workers in particular is **not** an experimental
target — the Worker-facing pieces do not exist, and
[that page](/docs/deployment/cloudflare/) says what they would be.

A **plugin** (`khora build --plugin`) is a wasm module that does reach its
host: `FsRead`, `Env` and `Log` ask the host, which answers from what it
granted that instance. It reads files and nothing else — no writes, no
directory listing, no network and no processes. A Khora program hosts one
through the [`plugin_host`](/docs/packages/plugin-host/) package, which links
a native library downloaded separately from each release; that library is
built and tested for Linux, and a program hosting plugins on macOS or
Windows links one built for that platform. [Plugins](/docs/deployment/plugins/)
has the rest.

## Stability

Khora has not reached 1.0. Source compatibility across arbitrary development revisions is not promised. Pin the toolchain version for applications where reproducible builds matter, and review migration notes when deliberately moving between incompatible releases.

[Compatibility and stability](/docs/reference/compatibility/) is the policy: what a `0.x` release promises, what counts as a breaking change, and the four things 1.0 is waiting for.

## Reporting a limitation

If the documentation says something should work and the compiler disagrees, treat that as a bug in either the implementation or the docs.

Every example on this site, those inside the generated API pages included, is checked by the compiler as a step of the project's build gate, and the generated pages are checked against their declarations by `khora doc --check`. Two gaps remain. A fragment is type-checked with `std` in scope, but it may use names it never declares, such as a `load_user` the text describes, and a mistake that depends on such a name is not seen; a lone type, pattern or signature is only *parsed*. And none are executed, so an example that compiles can still print something other than what it says it prints. Where an example and the compiler disagree, reconcile them against the implementation rather than assuming either side is right.
