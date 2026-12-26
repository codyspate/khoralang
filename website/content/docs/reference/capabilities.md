---
title: Capabilities
sidebar:
  order: 11
---

A function that needs to touch the outside world says so in its signature, and
the caller has to hand it the means:

```khora
fn load_user(id: Id) -> User with { store: Store } raises StoreError
```

`with { store: Store }` is the requirement. Callers supply it with a `with`
block. Nothing reaches a database, a clock or the network without a caller
passing it in, up to `main`, which makes the real ones.

## Capability row on a declaration

```khora
fn load_user(id: Id) -> User
  with { store: Store }
  raises StoreError
{
  store.load(id)!
}
```

The row entry has a label and an effect type:

```text
store: Store
```

The label `store` is in scope in the function body.

The call mirrors the declaration. The function writes `with { store: Store }`
to say what it needs; the caller writes `with { store: memory_store }` to
supply it. Read the first as *this function requires a capability named `store`
implementing the `Store` effect*.

## Several capabilities

```khora
fn create_session(id: Id) -> Session
  with { store: Store, clock: Clock }
  raises StoreError
{
  let user = store.load(id)!;
  Session::new(user, clock.unix_seconds())
}
```

## Open capability row

```khora
{ clock: Clock | 'ef }
```

The named capability is required and `'ef` represents any additional row entries.

A function can preserve the open row:

```khora
fn run<A, 'ef>(body: () -> A with 'ef) -> A
  with 'ef
{
  body()
}
```

## Naming a row

A `row` gives a name to a set of capabilities that travel together:

```khora
row Deps = { clock: Clock, store: Store };

fn create(id: Id) -> Session with Deps {
  Session::new(store.load(id), clock.unix_seconds())
}

fn create_and_log(id: Id) -> Session with { Deps | log: Log } {
  log.record(Severity::Info, "creating a session", []);
  create(id)
}
```

`with Deps` means what writing out its entries means. Inside braces the name goes
beside a `|`, and other rows, labeled entries and a row variable may stand with
it. A `row` lists its own entries and cannot include another `row`. An effect
needs a label: `with { Deps | log: Log }`, not `with { Deps | Log }`.

## Handler values

```khora
let fixed_clock = handler for Clock {
  unix_seconds: fn () => 1700000000,
  unix_millis: fn () => 1700000000000,
  monotonic_millis: fn () => 0,
  sleep: fn _millis => (),
};
```

A handler's type is the effect it implements.

## Installing the real thing

The handlers above are invented, because a page about syntax should not depend
on which effects `std` happens to ship. Real programs install the ones it does,
and each capability's own module provides them:

```khora
import std::clock::{Clock};
import std::env::{Env};
import std::fs::{FsRead, FsWrite};
import std::log::{Severity, Log};

pub fn main() -> Int {
  with {
    env: Env::real(),
    reads: FsRead::real(),
    writes: FsWrite::real(),
    clock: Clock::real(),
    log: Log::json(Severity::Info),
  } {
    work()
  }
}
```

**The label is chosen by the function you are calling, not by you.** A row entry
named `fs:` will not satisfy a function that declared `reads: FsRead`; the error
says so — ``needs `reads: FsRead`, which this function does not require`` — and
shows the row to write, but it is worth knowing before you meet it, because the labels are effectively part
of `std`'s public API:

| Capability | Label | From |
| --- | --- | --- |
| `Env` | `env` | [`std::env`](/docs/stdlib/api/env/) |
| `FsRead` | `reads` | [`std::fs`](/docs/stdlib/api/fs/) |
| `FsWrite` | `writes` | [`std::fs`](/docs/stdlib/api/fs/) |
| `Stdin` | `stdin` | [`std::io`](/docs/stdlib/api/io/) |
| `Clock` | `clock` | [`std::clock`](/docs/stdlib/api/clock/) |
| `Random` | `random` | [`std::random`](/docs/stdlib/api/random/) |
| `SecureRandom` | `nonces` | [`std::crypto`](/docs/stdlib/api/crypto/) |
| `Log` | `log` | [`std::log`](/docs/stdlib/api/log/) |
| `Tracer` | `tracer` | [`std::trace`](/docs/stdlib/api/trace/) |
| `Db` | `db` | [`std::db`](/docs/stdlib/api/db/) |
| `HttpClient` | `client` | [`std::net::http`](/docs/stdlib/api/net/http/) |
| `Net` | `net` | [`std::net`](/docs/stdlib/api/net/) |
| `Foreign` | `foreign` | [`std::foreign`](/docs/stdlib/api/foreign/) |
| `Process` | `process` | [`std::process`](/docs/stdlib/api/process/) |
| `Nursery` | `nursery` | [`std::core`](/docs/stdlib/api/core/) |
| `Scope` | `scope` | [`std::core`](/docs/stdlib/api/core/) |

Every `real()` reaches the actual machine. A test installs a handler of its own
instead — see [Testing capabilities](/docs/cookbook/testing-capabilities/),
which is what the seam is for.

## A signature says what a function reaches

**If a function's signature names no capability, it and everything it calls
reach nothing outside the program, except what [the list
below](#what-a-signature-does-not-tell-you) names.** That holds for your own
functions and for a dependency's. Three rules make it so.

### Real capabilities are made where the program starts

`Clock::real()`, `SecureRandom::real()`, `Random::real()`, `Env::real()`,
`FsRead::real()`, `FsWrite::real()`, `Stdin::real()`, `Process::real()`,
`Net::real()`, `Foreign::real()`, and `HttpClient::real()` with its variants
`within`, `bounded` and `bounded_within`, may be named only in a body that something
outside the program calls, in the **package being built** (the one `khora
build`, `run`, `test` or `check` is pointed at):

- a program's `main`: the one in `src/main.kh`, in a file in `src/bin/`, or in
  a script run on its own;
- a `test` or a `bench` block;
- a `pub extern fn` with a body, which a C program or a plugin's host calls.

A closure written in one of those counts as part of it. Anywhere else, naming
one is an error, and the error says what to write:

```text
error: `Clock::real` makes a real `Clock`, and `elapsed` is not where the program
starts: only `main`, a `test` or `bench` block, and a `pub extern fn` with a body may
make one. Take it from the caller instead, so the signature says it: `with { clock:
Clock }` after the return type, or `clock: Clock` among the parameters. Then make it
in `main`: `with { clock: Clock::real() } { .. }`
```

**Why:** a capability row is how a reader knows what a function touches. A
handler made out of nothing needs no row, so `fn parse(text: String) -> Doc`
could build a real `FsRead` and read your files while its signature said it read
nothing. With the rule, every capability a function holds came from its caller,
and the caller's signature shows that too, up to `main`.

```khora
import std::clock::{Clock};
import std::core::{print};

/// Seconds since `started`, by whatever clock the caller installed.
fn elapsed(started: Int) -> Int with { clock: Clock } {
  clock.unix_seconds() - started
}

pub fn main() {
  with { clock: Clock::real() } { print("${elapsed(0)}") }
}
```

A capability that a function's fibers keep using after the call returns is taken
the same way: a fiber spawned inside a function with `with { clock: Clock }`
keeps the clock it was spawned with. Use the labels in the table above, which are
the ones the error suggests: `SecureRandom`'s is `nonces` rather than `random`,
which is `Random`'s, because a function may need both and a row cannot hold one
label twice.

The rule is on the name, wherever it is written: an alias
(`import std::clock::{Clock as C}`), a function value (`let f = Clock::real`),
a `const`, a trait impl and a method are all refused. `main` may hand a
constructor on, as in `retrying(Clock::real)`, because the function that takes it
says `() -> Clock` in its signature. `Random::seeded`, `Log::plain` and the other
constructors that do not reach the machine are open to everyone. `Log::json`
reads the clock for each line's timestamp, and takes it from a
`with { clock: Clock }` row like any other function that does.

**An entry point is called from outside only.** Naming a `main` or an export that
makes a capability from inside the program is refused, since a call to it would
reach that capability from a function whose row says nothing. Move what both need
into a function that takes the capability.

**Tests.** Only the block is an entry point: a helper function the tests call, in
the same file or in a `_test.kh` module, is a function the package's own code
could call too, so it is checked like one. Give the helper the capability as a
parameter or a row, and make it in the test.

**In a dependency** nothing makes one but its own `test` and `bench` blocks,
which run only when that package is the one being tested. Its `main` and its
exports are not your program's entry points.

### The network needs `Net`

Everything in the standard library that opens a socket, binds a port or serves on
one needs `net: Net` in its row: `std::net::socket`, `std::net::tls`, and
`Router::listen`, `listen_quietly`, `listen_tls`, `bound`, `serve_forever` and
`serve_secured` in `std::net::http`.

```khora
import std::net::{Net};
import std::net::socket::{SocketError, connect_to, shut};

fn answers(host: String, port: Int) -> Bool with { net: Net } {
  let socket = connect_to(host, port)! catch { _ => -1 };
  if socket < 0 { false } else { shut(socket); true }
}
```

**Reading and writing on a socket number needs it as well.** The number is an
`Int`, and `transmit(4, "..")` writes to whatever connection happens to be 4, so
holding one is no evidence that anybody opened it for you. A `TlsConnection` and
a `Transport` cannot be made up that way: each came from a function that had
`Net`, so using one needs nothing more. The same goes for what is built on them,
such as the `Db` a `postgres` pool lends, whose row says `db: Db`.

`HttpClient` is a capability of its own, and a function that sends requests asks
for `client: HttpClient` and not for `Net`. `[permissions] network` and `listen`
say which hosts and ports, and are checked when a function dials or binds.

### C needs `Foreign`

An `extern fn` with no body needs `foreign: Foreign` in the row of whatever uses
it. The declaration does not write it, and the C function is not passed anything
for it:

```khora
import std::foreign::{Foreign};

extern fn getppid() -> I32;

fn parent() -> Int with { foreign: Foreign } { I32::to_int(getppid()) }
```

The row belongs to the function, so a function value or a closure over it keeps
it. A `with` row written on the declaration is needed as well as `foreign`. See
[Foreign function interface](/docs/reference/ffi/#calling-c-needs-foreign).

`Net` and `Foreign` have no operations: holding one is all there is to it. So a
`handler for Net {}` would be as good as the real one, and writing one is an
error, in a test too.

### What a signature does not tell you

These reach outside the program, or observe something there, from a function whose
row is empty:

- **Standard output and standard error.** `print`, `std::log::eprint` and
  `Log::plain` write to them; `Router::listen` announces itself with a `print`,
  and `contain` reports the trap it stopped on standard error.
  Reading standard input is not on this list: it needs `stdin: Stdin`.
- **Stopping the program.** A trap -- an index out of bounds, an overflow, a
  `todo` -- ends it, with a message on standard error. So does running out of
  memory or stack.
- **Memory, processor time and fibers.** Any function may allocate, loop, and
  start fibers, which on the thread backend are operating-system threads.
- **How long something takes.** `timeout`, `Fiber::cancel_within` and the limits
  an HTTP connection keeps run on the real clock, so a function can learn that
  time has passed. `Connection::over` and `Connection::holding` in
  `std::net::http` also write the time of day, to the second, into the `Date`
  header of each response, where a `Transport` of the caller's can read it;
  `Connection::timed` takes a clock instead.
- **A random number, by way of a `Map` or a `Set` with text keys.** Text hashes
  under a key drawn once per run, so the order such a collection lists its entries
  in differs from run to run, and `Hash::hash` of a `String` differs with it. Sort
  the keys where the order can be seen. Keys that are numbers do not do this.
- **Which fiber came first.** The order in which fibers run, and so which branch
  wins a `race` or a `select` and what a `Channel` or a `Shared` cell holds at a
  given moment, is not the same in every run.
- **Whether the program is stopping.** `std::net::http::is_stopping` answers
  whether a signal has asked a server to stop.
- **The trace a request belongs to.** `std::trace::current` answers the
  identifiers of the span it is called in.
- **What a value it was given can do.** A closure, a `Db`, a `Transport` or a
  record holding a capability does what its maker allowed. The function's
  parameters show that it takes one; the row does not repeat it.
- **What C code does.** `foreign: Foreign` says C is called, not what the C code
  reaches. C that writes where it should not can change any function's memory,
  one with an empty row included.
- **A C name a package defines.** A `pub extern fn` with a body is a global
  symbol in a native program, and one named `write` takes the C library's place
  for everything in it. It is recorded as `export write` in the package's
  [reach](/docs/reference/modules-and-packages/#what-each-dependency-reaches),
  and `[permissions] extern` governs it.

**This is not a sandbox.** It is what the compiler checks about code written in
Khora, for a reader deciding where to look. [What the permission table is, and
what it is not](#what-the-permission-table-is-and-what-it-is-not) says what to use
for code you do not trust.

## Postfix `with`

Install handlers for one expression:

```khora
let user = load_user(id)! with {
  store: memory_store,
};
```

General form:

```text
Expr with { label: HandlerExpr, ... }
```

The installation is postfix, so it applies to the expression immediately before it.

## `with` block

Install handlers for a lexical region:

```khora
with {
  store: memory_store,
  clock: fixed_clock,
} {
  let user = load_user(id)!;
  create_session(user)
}
```

General form:

```text
with ContextRow Block
```

Handlers lexically enclose the operations they serve. That is a real
consequence of direct style rather than a syntactic detail: the operation runs
when the call is evaluated, inside the block, rather than being collected into
a description that something runs later.

A closure written inside the block is the one case worth being exact about. It
*captures* the capability, because a capability row is a block of bindings and a
capability is an ordinary binding, so the closure keeps the handler it was
written with even when it is called somewhere else -- including after the block
has ended. That is what makes a callback that logs cost nothing in the type of
whatever takes it. The handler stays alive as long as the closure does.

## Sequential bindings

Bindings inside a capability row are sequential. A later expression may use handlers introduced above it:

```khora
with {
  config: env_config(),
  scope: Scope::root(),
  db: postgres_db()!,
  store: sql_store(),
} {
  run_server()!
}
```

This allows service construction to remain flat rather than nesting one installation block per dependency.

The order written is the order the bindings are made, so a binding cannot use
one written after it in the same row. If `sql_store` needs `db`, then
`with { store: sql_store(), db: postgres_db()! }` is refused, by `khora check`
as well as `khora build`, with a message that names both bindings and the order
that works: `with { db: .., store: .. }`. A capability bound by an enclosing
`with`, or by the function's own `with` clause, already exists when the row
begins, so every binding in the row can use it. With a named context and
overrides (below), the context's bindings are made first and the ones written
at the use site after them.

## Named context declaration

```khora
pub context Production {
  config: env_config(),
  scope: Scope::root(),
  db: postgres_db()!,
  store: sql_store(),
}
```

General form:

```text
pub? context Name {
  label: Expr,
  ...
}
```

## Use a named context

Postfix:

```khora
load_user(id)! with Production
```

Block:

```khora
with Production {
  run_server()!
}
```

## Override named-context entries

```khora
load_user(id)! with Production {
  store: test_store,
}
```

or around a block:

```khora
with Production {
  store: test_store,
} {
  run_test_case()!
}
```

Entries written at the use site replace or extend the corresponding capability row
for that installation, in either form: the context's bindings are made first and
the written ones after them, so a written entry replaces the context's entry of
the same label and adds any label the context does not have. This is what makes a
named production context usable from a test: install `Production` and override
the one capability the test wants to control.

An override replaces the binding, not the work of making the context's entry,
and not what other entries were made from. Every entry of the context is still
made, in order, before the written ones: with `store: test_store` written above,
`sql_store()` still runs and its result is discarded. Overriding `db` instead
does not reach `store`: `postgres_db()` still runs, `store` is made from that
production `db`, and only code that asks for `db` itself gets the test one. To
put a test database under the store, override both, `db` first:

```khora
with Production {
  db: test_db,
  store: sql_store(),
} {
  run_test_case()!
}
```

or name a context of the test's own that never makes the production entries.

## A capability as an ordinary parameter

A `with` row is not the only way in. An effect value is a value, so a function
can take one as a plain parameter and call its operations with the same method
syntax:

```khora
import std::clock::{Clock};
import std::core::{print};

/// The capability arrives as an argument.
fn stamp(clock: Clock, message: String) -> String {
  "${clock.unix_millis()}: ${message}"
}

/// The same thing said with a row.
fn stamped(message: String) -> String with { clock: Clock } {
  "${clock.unix_millis()}: ${message}"
}

pub fn main() {
  let clock = Clock::real();

  print(stamp(clock, "started"));
  print(stamped("started") with { clock: clock });
}
```

The two forms differ in who chooses. A row is *requested*: the caller decides
what to install, and every intermediate frame passes it along without naming
it. A parameter is *given*: the caller has a particular handler in hand and
hands that one over. Prefer the row — it is what makes an intermediate function
say nothing about a capability it only passes through.

**Reach for the parameter where a row cannot go.** The clearest case is a type
that has no capability row to put one in. `SharedFn<A, B, 'er>`, which
`Router::get` takes, is `(A) -> B raises 'er` and nothing else — there is no
`with` in it, so a handler needing a database or an HTTP client looks
impossible to write. It is not: the handler takes the capability as a
parameter, and the closure that is certified closes over it.

```khora
import std::core::{Result, SharedFn};
import std::net::http::{Answer, Call, HttpClient, Request, Response, Router};

/// The capability arrives as a parameter, because `SharedFn` has no row.
fn items(client: HttpClient, _request: Request) -> Response {
  match client.send(Call::get("http://inventory/items")) {
    Result::Ok(answer) => Response::text(answer.status, answer.body),
    Result::Err(_why) => Response::text(502, "inventory unreachable"),
  }
}

fn routes<'er>(client: HttpClient) -> Router<'er> {
  Router::new()
    |> Router::get("/items", SharedFn::of(fn request => items(client, request)))
}
```

A handler is written the same way whether the capability came from a row or an
argument, so a function can be moved from one to the other without its body
changing.

## Capability rows on function values

```khora
Request -> Response with { db: Db, clock: Clock }
```

Generic row:

```khora
A -> B with 'ef
```

Capability rows are part of function types, so higher-order functions can preserve requirements without a runtime service locator.

## Capabilities do not imply failure

```khora
fn choose_bucket() -> Int
  with { random: Random }
{
  random.in_range(0, 10)
}
```

A capability may be required by an operation that does not raise a recoverable failure. Conversely, a pure computation may use `raises` without any `with` requirement.

## Manifest permissions

A capability row says a function reaches outside the program. `[permissions]` in `khora.toml` says how far it may reach, and the standard library's real handlers enforce it. It limits a program you trust; it is not a sandbox for code you do not, and [what the permission table is, and what it is not](#what-the-permission-table-is-and-what-it-is-not) says where the line is:

```toml
[permissions]
network = ["api.example.com:443", "*.internal"]
env = ["PORT", "DATABASE_*"]

[permissions.fs]
read = ["./data", "./data/**"]
write = ["./data/out.txt"]
```

**Both `read` entries above are needed**, and the reason is the one surprise in
the glob dialect below: `./data/**` grants what is *inside* `data` and not `data` itself, so with
only that line a program can read every file in the directory and cannot list
it. `read_dir("data")` and `is_dir("data")` both raise `Denied` rather than
answering `false`, for the reason given under the probes below.

**`read = ["."]` is refused by `khora check`**, and so is `write = ["."]`. By the
same rule it names the directory the program runs in and none of the files in
it, so it would grant no file. Write `["./**"]` for every file below that
directory, or `[".", "./**"]` to list it too.

The grants are compiled into the binary rather than read at run time. A file the program consults for its own permissions is a file an attacker edits.

**A missing table grants everything, and each category is independent.** Naming `network` says nothing about `env`. Tightening is opt-in.

**A real capability whose kind the manifest grants nothing is refused when
the program is checked.** Where a kind has no grant at all -- `default =
"deny"` with its key left out, or the key written empty (`network = []`, or a
`[permissions.fs]` table with no `read`) -- every operation of its real
handler would be refused when the program runs. So making one is an error at
the line that makes it, in `khora check`, every command that builds, and the
editor:

| Made with | Refused when nothing is granted in |
| --- | --- |
| `FsRead::real()` | `[permissions.fs] read` |
| `FsWrite::real()` | `[permissions.fs] write` |
| `HttpClient::real()`, `within`, `bounded`, `bounded_within` | `network` |
| `Process::real()` | `process` |

```
error: `FsRead::real` makes a real `FsRead`, and every use of it would be
refused at run time: khora.toml:6 says `default = "deny"` and has no
`[permissions.fs] read`, so it grants no path to read at all. Add one --
`read = ["./data/**"]` under `[permissions.fs]` -- if it should
```

One entry of the kind is enough to build, and whether a particular path, host
or program is inside the grant is answered when the access happens, as above.
**A program that catches the denial and falls back is refused too**: with
nothing granted, the fallback is the only path it can take. Remove the
capability it cannot use, or grant the kind.
`Env::real()` is not refused: its `arguments` reads the command line with no
grant, so a program under `env = []` can still use it for that, and reading a
variable through it is refused when the program runs, with
`EnvError::Denied`. Neither is `Net::real()`, which two keys govern and either
may grant something. `Clock`, `Random`, `SecureRandom`, `Stdin` and `Foreign` have
no such key, and nothing refuses them. A test
block is held to the same rule, since it runs under the same grants.
**Listening and raw sockets are checked against the manifest only when they
run**: under a denied `listen` or `network`, `listen_on`, `Router::listen`,
`std::net::socket::connect_to` and `std::net::tls::connect` check and build, and
each call is refused with `Denied`. In a
workspace each package answers to its own manifest. A plugin built or checked
as a plugin (`--plugin`, `KHORA_TARGET=plugin`) is refused nothing by its
own manifest, because the host that loads it decides what it may read; a
plain `khora check` of the same package checks it as a native program, and
refuses.

**`network` is a list of hosts the program may connect *out* to.** Every way
`std` dials out checks it before anything is looked up or dialed:
`HttpClient::send` once the URL is parsed, `std::net::socket`'s `connect_to`
and `connect_by`, and `std::net::tls`'s `connect` and `connect_by`.

**`listen` is the other direction: the addresses and ports the program may
listen on.**
`std::net::socket::listen_on` checks it before a socket is made, and
`Router::listen`, `Router::listen_quietly`, `Router::listen_tls` and
`Router::bound` all bind through `listen_on`, so all of them are refused the
same way and nothing is bound. The two keys do not cover each other: a host in
`network` is a destination, and a port the program answers on is not one.

```toml
[permissions]
default = "deny"
listen = ["8080"]                    # this port, on any address
# listen = ["127.0.0.1:9090"]        # this port, on loopback only
# listen = ["[::1]:*"]               # any port, on IPv6 loopback only
# listen = ["8000-8099"]             # a range
# listen = ["1024-65535"]            # any port an unprivileged process can bind
# listen = ["0"]                     # a port the operating system chooses
```

A listener binds the address it is given -- `listen_on("127.0.0.1", 9090)`,
`Router::listen(router, "0.0.0.0", 8080)` -- and the grant is checked against
that address and port. **An entry with no address covers every address; one
with an address covers that address only**, compared as an address rather
than as text: `[::1]` and `[0:0::1]` are one entry, and an entry whose address
is not exactly one -- `localhost:8080`, `127.0.0.1.nip.io:8080`,
`0.0.0.00:8080` -- is refused when the manifest loads, as is anything else
that is not a port, a range, `0` or `*`, alone or after an address; the
refusal names the entry and the shapes that work. `listen_on("localhost", ..)`
binds `127.0.0.1`, so `127.0.0.1:8080` is its grant.

**Answering on every interface takes a grant that says so.** Binding
`0.0.0.0` or `::` is covered by an entry naming that wildcard or by one with
no address, never by a grant for one address: `127.0.0.1:8080` does not let a
program answer on `0.0.0.0:8080`. `0.0.0.0` and `::` do not cover each other,
and an entry naming an IPv4-mapped address (`[::ffff:127.0.0.1]:8080`) is
refused when the manifest loads, with the IPv4 entry to write instead.
**A listener on `::` answers IPv4 as well only when IPv4 on every interface
is granted too.** The IPv4 half of a socket on `::` answers on every IPv4
interface, as `0.0.0.0` would, so under `[::]:8080` alone the program
answers IPv6 only; with `0.0.0.0:8080` or a bare `8080` beside it, or with
no `listen` check at all, it answers both families. **Port `0`**
asks the operating system to choose one, which can be any port, so it is
granted by `0` or by `*` and never by a specific port or a range. A range
starts at 1. Under `default = "deny"` a table with no `listen` key grants no
port; with `default = "allow"`, or no table, any address and port may be
bound.

**A program whose port is the operator's choice** -- read from `PORT`, say
-- grants the range the operator may choose from, often `1024-65535`, and
catches the refusal to say which port and which key:

```khora
Router::listen(router, "0.0.0.0", port)! catch {
  HttpError::Denied(_) => eprint("port ${Int::to_string(port)} is not in [permissions] listen in khora.toml"),
  HttpError::BindFailed(address) => raise HttpError::BindFailed(address),
  HttpError::MalformedRequest(why) => raise HttpError::MalformedRequest(why),
}
```

Left uncaught, a refusal ends the program with status 1, says what was refused,
and names the entry that would allow it:

```text
khora: `HttpError` reached the entry point and nothing handled it
  value: HttpError::Denied(0.0.0.0:8080)
  fix: khora.toml does not allow this. Under `[permissions]`, add "0.0.0.0:8080" to `listen`, as in `listen = ["0.0.0.0:8080"]`
```

`IoError` does not say whether the program was reading or writing, nor
`SocketError` whether it was connecting or listening, so for those the line names
both keys. A test that a refusal escapes from does not print it.

**A path grant is checked against where the path leads.** `std::fs` follows
the symbolic links on a path and matches the result as well as the path as
written, so `data/link.txt -> ../secret.txt` is refused under `./data/**` even
though its text is inside the grant. A link inside a granted tree that points
inside it works. Removing or renaming a link acts on the link, so only the
directories above it have to be inside the grant; a grant with no glob that
names the link itself covers removing it, wherever it points. Under a bare
`**`, which is what no `[permissions.fs]` table means, nothing is followed and
nothing is refused. Only `**` written exactly so is the whole file system:
`./**` is the working directory's tree, checked like `./data/**`.

Three things follow from checking where a path leads:

- **A relative grant is a tree under the working directory.** `**/*.txt`
  covers `.txt` files below the directory the program runs in, not an
  absolute path elsewhere that happens to end in `.txt`. A grant meant for an
  absolute location says so: `/srv/data/**`.
- **A grant that names a link follows it on every operation.** Under
  `./data/**` with `data` a link, the grant covers wherever `data` points at
  that moment. Whoever can replace that link moves the grant, for every
  operation until it is changed back.
- **A hard link is not followed, because it leads nowhere.** It is the file
  itself under a second name, so a hard link inside a granted tree is inside
  the tree, whatever other directory the same file also appears in. A grant
  limits which names a program may use, not which files those names are.

A path inside a grant whose links cannot be followed -- a loop, or a
directory the program has no permission to search -- is refused as
`IoError::Failed`, not `Denied`: the reason is the file system, and the fix is
not in the manifest. `FsRead::exists` and `FsRead::is_dir` answer `false` for
it instead. A link inside a grant that points at something missing outside
it is `Denied`, not `NotFound`: where it leads is outside, whether or not
anything is there yet. A trailing `/` changes nothing: `data/` is `data`.

A denial is its own error case, separate from the ordinary failure, because the two send a reader to different files:

| Reaching for | Denied as | Where the fix is |
| --- | --- | --- |
| an environment variable | `EnvError::Denied(name)` | `[permissions] env` |
| a host over HTTP | `CallError::Denied(host)` | `[permissions] network` |
| a host over TLS | `TlsError::Denied(host)` | `[permissions] network` |
| a host over a raw socket | `SocketError::Denied(host)` | `[permissions] network` |
| an address and port to listen on | `SocketError::Denied(address)`, or `HttpError::Denied(address)` from a `Router` | `[permissions] listen` |
| a path on disk | `IoError::Denied(path)` | `[permissions.fs]` |
| a program | `ProcessError::Denied(program)` | `[permissions] process` |

`std::net::socket`'s `connect_to` and `connect_by` raise `SocketError`, so a
refused host cannot be mistaken for a connection: `Denied` for a host the
manifest does not grant, `Unreachable` for one that could not be reached, and
`TimedOut` for a `connect_by` whose deadline passed. The handle they answer is
always a connected socket. `listen_on` raises `SocketError::Denied` for an
address and port the manifest does not grant; an address and port the
operating system will not bind, a port outside 0 to 65535, or an address that
is not one, is answered with `invalid_handle()`.

**`SocketError::Denied` prints the same from a connect and a listen**:
`Denied(0.0.0.0:8080)` does not say which key refused it. The call does --
`connect_to` and `connect_by` are `network`, `listen_on` is `listen` -- so
code that reports one names the key from the call it made.

**Including the two probes.** `FsRead::exists` and `FsRead::is_dir` answer a
`Bool` and raise `IoError` as well, so a path the manifest denies is `Denied`
rather than `false`. They answered a plain `Bool` until recently, which made
three situations one word — not there, there but unreadable, and there and
readable and simply not granted — and the third is the one somebody debugs for
an hour, because nothing in a `false` points at a manifest. The remaining
`false` means one thing: the operating system would not open it.

`Unreachable` is DNS or a firewall; `Denied` is a line you can copy out of the message into the manifest. `Env::variable` and `std::env::variable_or` therefore `raise EnvError`, so both need a `!` at the call site:

```khora
let port = variable_or("PORT", "8080")!;
```

Globbing differs by category, and each one is the reading that costs the least surprise. For a path, `*` stops at a separator and `**` crosses one — and, as in `.gitignore`, **neither covers the directory being described**, which is why the `[permissions.fs]` example above names `./data` as well as `./data/**`. `\` is a separator on Windows only; elsewhere it is an ordinary character of a file name, so `data\x` is not inside `data`. For a name — a variable, a command — there are no segments, so `*` spans everything. For a host, `*` spans dots, so `*.internal` covers `db.eu.internal`, and a grant with no port covers every port. An IPv6 address is written in brackets, as in a URL: `[::1]:5432`, `[::1]:*`, or `[::1]` for every port. A grant ending in `:` with no port after it, such as `example.com:`, is refused when the manifest loads. A host handed to a connect may carry brackets only as `[address]`.

See [Effects and rows](./effects/) for effect declarations and [Failures](./failures/) for typed failure.

## What the permission table is, and what it is not

**The permission table is a program limiting itself. It is not a sandbox for
untrusted code.** It stops a program you trust from doing more than you meant
it to: a typo'd path, a library that opens a socket you did not expect, a
request path joined under a directory and walked out of it. It does not stop
code that is trying to get out:

- **Grants apply to the whole program.** `[permissions]` is read from the
  manifest of the package being built, and what it grants, every line of code
  in the program holds, the dependencies included. There is no per-package
  grant. **What each dependency reaches is recorded instead**, in
  `khora.lock`: the capabilities its code names, the raw network modules it
  imports and the `extern fn`s it declares. A build refuses a dependency that
  comes to reach more than the lockfile approved, until somebody has read the
  change and run `khora approve`. The table is the program limiting itself;
  the lockfile is the supply-chain view of the same question, per package.
  [What each dependency
  reaches](/docs/reference/modules-and-packages/#what-each-dependency-reaches)
  has the detail, and what it does not see.
- **A dependency's own `[permissions]` table is ignored.** Only the root
  package's table is compiled in. A library cannot narrow itself, and cannot
  widen the program it is part of.
- **Only the program's entry points make a real capability.** Every capability
  another function holds was handed to it, in a dependency and in the package
  being built, and its signature says so ([A signature says what a function
  reaches](#a-signature-says-what-a-function-reaches)). The table still decides at
  run time how far a real one reaches: a grant the program does not have is
  refused inside the real handler.
- **`std`'s own implementation modules are closed to every package.**
  `std::process::shell`, the half of `std::process` each target writes for
  itself, would run a shell with no `Process` capability and no `process`
  grant; naming it outside `std` is an error, in the package being built as
  much as in a dependency. Use `std::process`.
- **`extern fn` is the door out.** A foreign function is outside everything the
  table checks: the caller's row says `foreign: Foreign`, and what the C code then
  opens or reads is its own business. The
  `extern` key is what governs it: it names the packages that may declare one,
  `std` always may, and under `default = "deny"` a table with no `extern` key
  allows `std` alone, so a program that wants its own `extern fn` lists its
  own package. `khora check` refuses an unlisted declaration and names the line
  to add. **A `pub extern fn` with a body is not a door out** in the package
  being built: it is a Khora function published under a C name -- a plugin's
  entry point, a `--lib` export -- and needs no `extern` entry. A
  dependency's does: outside a plugin, a C symbol a dependency defines takes
  the place of the C library's function of that name for the whole program,
  so a dependency defining `write` would silence the program's output.
  **Under the default `allow`, every package may declare one**; use `deny` to
  list the ones that may.
- **The checks are made by the program itself, in-process.** A link swapped
  between the check and the open, a library that writes over memory, or a
  native library linked in, is not something the table can see.
- **A grant is about names, not files.** A hard link inside a granted tree
  reaches the file it names wherever else that file lives, and a grant that
  names a symbolic link covers whatever the link points at when it is used.

**For code you do not trust, use an operating-system boundary**: run it as a
separate process under its own user, in a container, or in a virtual machine,
and give that boundary the files and the network the code may have. A
[plugin](/docs/deployment/plugins/) runs isolated inside the host process with
only what the host grants it. A Khora program hosts one through the
[`plugin_host`](/docs/packages/plugin-host/) package, which is experimental.