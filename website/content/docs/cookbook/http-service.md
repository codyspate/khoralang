---
title: Build an HTTP service
sidebar:
  order: 1
---

Khora's shipped HTTP router works directly with `Request`, `Response`, `Router`, and shareable handler functions. A small service does not need an application framework before it can route requests.

**`Router` is a [preview](/docs/reference/compatibility/#preview-items):** it is
outside the compatibility promise and may change in a minor release. `khora check`
warns at each use of it, so the example below compiles with warnings. A service
that accepts that says so once, in `khora.toml`:

```toml
[lints]
preview-api = "allow"
```

## Complete example

This service exposes `/health` and `/hello?name=...` and listens on port 8080:

```khora
module main;

import std::core::{ChildFailed, Option, SharedFn};
import std::net::{Net};
import std::net::http::{HttpError, Request, Response, Router};

fn health(_request: Request) -> Response {
  Response::text(200, "ok")
}

fn hello(request: Request) -> Response {
  let name = match Request::query(request, "name") {
    Option::Some(value) => value,
    Option::None => "world",
  };

  Response::text(200, "hello ${name}")
}

pub fn main()
  raises HttpError + ChildFailed
{
  with { net: Net::real() } {
    Router::new()
      |> Router::get("/health", SharedFn::of(health))
      |> Router::get("/hello", SharedFn::of(hello))
      |> Router::listen("0.0.0.0", 8080)!
  }
}
```

A project from `khora new` refuses to listen until `khora.toml` grants the port:

```toml
[permissions]
default = "deny"
listen = ["8080"]
```

[`khora new --service`](/docs/getting-started/service/) writes a larger service
than this one, with that line, validation, tests and a Dockerfile.

`Net` is the [capability](/docs/reference/capabilities/#the-network-needs-net) to
use the network. Listening needs it, so a function that starts a server says
`with { net: Net }` in its signature, and `main` makes the real one. The shorter
examples below show only the pipeline that goes inside that block.

A route handler is an ordinary direct-style function from `Request` to `Response`:

```khora
fn hello(request: Request) -> Response
```

`SharedFn::of` certifies the handler for the router's concurrent serving boundary. The router can then invoke the handler from request fibers without turning the handler into a special async type.

## Choose the address it answers on

`Router::listen` takes the address to bind before the port. `"0.0.0.0"`
answers on every IPv4 interface, which is what a service in a container
wants; `"::"` answers on every IPv6 interface, and on every IPv4 one too
unless a `listen` grant names only `[::]`; and `"127.0.0.1"` or
`"localhost"` answers this machine only, which is what an admin or metrics
port wants:

```khora
Router::new()
  |> Router::get("/metrics", SharedFn::of(metrics))
  |> Router::listen("127.0.0.1", 9090)!
```

An IPv6 address goes without brackets (`"::1"`). Nothing is looked up: a host
name other than `localhost` binds nothing and raises `HttpError::BindFailed`.
Once bound, the server prints `listening on 127.0.0.1:9090`, with the port it
got, so port `0` prints the one the operating system chose. Under
`[permissions] listen`, a grant for `127.0.0.1:9090` lets this bind and no
other address; [Capabilities](/docs/reference/capabilities/) has the rules.

## Read request data once it reaches the handler

The HTTP layer parses the request before routing it. Handlers can read the normalized path, matched route parameters, query values, headers, and body directly from `Request`.

For example, a route with a path parameter can inspect it through `request.params`:

```khora
fn show_user(request: Request) -> Response {
  match Params::get(request.params, "id") {
    Option::Some(id) => Response::text(200, "user ${id}"),
    Option::None => Response::text(400, "missing id"),
  }
}
```

and mount it with:

```khora
Router::new()
  |> Router::get("/users/:id", SharedFn::of(show_user))
```

## Return transport decisions at the HTTP boundary

A handler should translate application outcomes into HTTP status codes and response bodies at the boundary. Domain functions below the handler can keep their own typed failures instead of knowing about status code 404 or 503.

For typed request/response bodies, continue with [JSON API](/docs/cookbook/json-api/). For failure translation before the HTTP boundary, see [Typed failure with raises](/docs/reference/failures/#translate-failure-types).

**A `204` is a `Response` with an empty body.** There is no constructor of its
own for it:

```khora
fn remove(_request: Request) -> Response {
  Response::text(204, "")
}
```

**A `204` or a `304` is sent without a body, whatever text it is given**, and
without a `Content-Length`. A client reads no body after either, so text sent
there would be taken for the start of the next answer on the same connection.

## Two verbs the router answers without being mounted

**A `GET` route is also a `HEAD` route.** The router runs the `GET` handler and
sends the headers alone — including the `Content-Length` of the body a `GET`
would have sent, which is the whole point of the method. RFC 9110 requires the
two answers to agree, and running the same handler is the only arrangement in
which they cannot drift. Nothing above needs a second mount for `curl -I`, a
cache, or a health checker that sends one.

**`OPTIONS` is answered with `204` and an `Allow` header** naming what the path
mounts, plus `OPTIONS` itself and `HEAD` wherever `GET` is mounted — the same
list a `405` gives, because a client cannot be told two things about one path
and act on both. A path nothing mounts is `404` rather than a `204` with an
empty `Allow`: "this path allows nothing" and "there is no such path" are
different answers.

Mount either explicitly and the default steps aside for that path. There are
two reasons to:

- `Router::head`, for a resource whose length or validators are cheap and whose
  body is not, where answering `HEAD` by building the body and throwing it away
  is the entire cost of the request. Mounting it separately gives up the
  guarantee that `HEAD` and `GET` agree, so it earns its keep only when that
  cost is real.
- `Router::options`, for CORS. The default answer is the correct reply to the
  question `OPTIONS` asks, but it carries no `Access-Control-Allow-Origin`: the
  library cannot know which origins a service trusts, and both "none" and "any"
  are wrong defaults. A browser calling this service from another origin sends
  a preflight first, and a handler mounted here is what answers it — including
  the `Allow` header the default would have sent, since the mount replaces the
  default rather than adding to it. The actual `GET` or `POST` response needs
  `Access-Control-Allow-Origin` too: the preflight authorizes the request, it
  does not authorize the answer.

```khora
fn preflight(req: Request) -> Response {
  Response::text(204, "")
    |> Response::with_header("Access-Control-Allow-Origin", "https://app.example")
    |> Response::with_header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
    |> Response::with_header("Access-Control-Allow-Headers", "content-type")
    |> Response::with_header("Allow", "GET, POST, HEAD, OPTIONS")
}
```

## Answers no handler sees

Some requests are answered by the router itself: `404` for a path nothing
mounts, `405` for a method the path does not have, the default `HEAD` and
`OPTIONS`, and `400`, `408`, `413` and `501` for a request it refuses. **None
of these reaches a handler except a `HEAD`, so a log line or a counter written
in your handlers never includes them**, and the router writes none of its own.
A client sending malformed requests, or a deploy that dropped a route, does
not show in the service's log. Count these answers where they can be seen, in
the access log of the proxy in front.

## State a handler shares between requests

A handler is called on a different fiber per connection, so anything they hold
in common has to be shareable. **`Shared<Dict<K, V>>` is the shape**, and it is
worth saying because the maps a handler already has in hand are not:
`request.params`, `request.queries` and `request.headers` are `Map`, `Map` is a
record with `mut` fields, and a mutable record cannot cross into a fiber:

```text
error: `Map<String, Int>` does not implement `Share`, which `Shared::of` requires
```

`Dict` is the persistent one — an insert gives back a new dictionary and leaves
the old one alone — so it holds nothing writable and goes into a cell. Build the
state before the router, and let each handler close over it:

```khora
module main;

import std::core::{ChildFailed, Dict, Option, Shared, SharedFn};
import std::net::{Net};
import std::net::http::{HttpError, Request, Response, Router};

/// One counter per name, in a cell every request fiber shares.
fn greet(visits: Shared<Dict<String, Int>>, request: Request) -> Response {
  let name = match Request::query(request, "name") {
    Option::Some(value) => value,
    Option::None => "world",
  };

  let seen = Shared::update(visits, fn table =>
    Dict::insert(table, name, match Dict::get(table, name) {
      Option::Some(n) => n + 1,
      Option::None => 1,
    }));

  match Dict::get(seen, name) {
    Option::Some(n) => Response::text(200, "hello ${name} (${n})"),
    Option::None => Response::text(500, "lost the count"),
  }
}

pub fn main()
  raises HttpError + ChildFailed
{
  let visits = Shared::of(Dict::new());

  with { net: Net::real() } {
    Router::new()
      |> Router::get("/hello", SharedFn::of(fn request => greet(visits, request)))
      |> Router::listen("0.0.0.0", 8080)!
  }
}
```

`SharedFn::of` takes a closure literal, and the closure captures `visits` — so
the state reaches the handler as an ordinary parameter. A capability reaches one
the same way, which is the [parameter form](/docs/reference/capabilities/#a-capability-as-an-ordinary-parameter):
`SharedFn` has no capability row, so a handler that needs a database or an HTTP
client takes it as an argument and the closure closes over it.

`Shared::update` reads, changes and writes under one lock, which is what makes
the read-modify-write above correct when two requests for the same name arrive
at once; two separate `get` and `set` calls would not be. Use `Shared::modify`
when the change has something to report beyond the new state — the key it
generated, say.

**A cell is process-local.** It does not survive a restart and a second instance
does not see it, and a restart loses it.
So this is for what a restart can rebuild — a cache, a counter, a connection
registry — and anything else belongs in a database.

## Bound the resource that is actually constrained

**The server has one capacity number, not two.** `Router::listen` runs its
accept loop inside a bounded nursery, and an accepted connection is a fiber
that is inside your handler for as long as the handler runs. There is no
second, smaller pool that handlers queue for, so that one number is both the
most connections served at once and the most handlers running at once. It is
256 unless `Router::serving_at_most` sets another:

```khora
Router::new()
  |> Router::serving_at_most(1000)
  |> Router::get("/events", SharedFn::of(events))
  |> Router::listen("0.0.0.0", 8080)!
```

Past the limit a connection is not accepted until one being served ends. The
operating system completes the handshake and holds it in the listening
socket's queue — up to 511 connections, fewer where the system caps it lower,
as macOS does at 128 by default — so the client sees a connection that opened
and an answer that is late. Past that queue too, Linux drops new connections
and the client retries; other systems may refuse them. A limit below 1 is a
compile error when it is written as a number, and stops the program with
status 134 when it is computed.

**The server says when the last place is taken**, with a warning on standard
error, at most one a minute:

```text
{"timestamp":1757021376817,"level":"warn","message":"every connection is taken: others wait until one closes","port":8080,"connections":256}
```

A health check waits in the same queue as everybody else, so one that times out
while the process is up may mean a full server and not a broken one. Count the
requests in progress in a `Shared` if you need to see it coming. A program that
runs `serve_forever` or `serve_secured` in a nursery of its own sets the limit
there, and gets no line.

That bound is not usually what limits throughput for handlers that answer at
once: a server saturates its cores well before it runs out of connection
slots, and past saturation, raising a bound lengthens the queue while lowering
it sheds load sooner — neither makes the server faster. Where the saturation
point actually is for your handler on your machine is a measurement, and
[Performance](/docs/performance/) sets out what a number has to carry before it
is worth quoting: the ladder, the generator, the machine, the profile and the
date. This page deliberately prints none, because it had one and it carried
none of them.

The bound is what limits a service whose answers take a long time: slow
handlers, long polls, and [streamed responses](/docs/cookbook/streaming-responses/),
each of which holds its connection's fiber for as long as it runs. That is the
case for raising it.

**Each open connection costs memory, whether it is busy or idle: 0.65 to
0.8 MB, measured on x86-64 Linux.** There, 200 clients that each made one
request and kept the connection open took a release build from 9 MB to between
140 and 170 MB. Little of that is Khora data. A
connection has a fiber, which is an operating system thread by default, and
the memory allocator keeps a heap for each thread; the kernel backs those
heaps with 2 MB huge pages, which most distributions allow. With huge pages
off, by `MIMALLOC_ALLOW_THP=0` in the environment, the same connections cost 80
to 90 KB each, and programs that allocate a great deal took 16 to 20% more
CPU. What your handlers allocate and the request buffer below come on top.

The memory is not given back when the connections close. An idle server still
held it a minute later, and released most of it as it served new requests.
Size a container from the peak you measure with as many connections open as
the limit allows.

So bound the thing that is actually scarce. If a handler waits on a database
pool or a rate-limited API, put a smaller bound around *that* work rather than
lowering the connection limit, which would refuse connections that could have
been served. See [Bounded concurrency](/docs/cookbook/bounded-concurrency/).

The other number is per request rather than per connection, and it *is*
configurable. A router holds at most 8 KB of one request — headers and body
together — and answers `413` past it, before the handler runs.
`Router::holding(most)` sets another:

```khora
Router::new()
  |> Router::holding(1048576)
  |> Router::post("/documents", SharedFn::of(store))
  |> Router::listen("0.0.0.0", 8080)!
```

The default is a policy about how much an unauthenticated client may make a
server hold, not a limit of the parser. The buffer is allocated once at that
size per connection, so the number you choose multiplies by the connection
limit above when deciding what a full server costs — raise it to what the
largest legitimate document needs and not further.

## Bound how long a request may take to arrive

A client that sends one byte a second is never silent, and it holds one of the
connections above for as long as it keeps going. So a request has a time limit
as well as a size: ten seconds for its headers, counted from their first byte,
and then sixty for its body. A client that runs out is answered `408` and the
connection is closed.

**Sixty seconds cuts off a slow upload that is still moving.** It is far more
than 8 KB needs, and not enough for 10 MB from a client sending less than 1.4
Mbit/s. Raise it together with `holding`:

```khora
Router::new()
  |> Router::holding(10485760)
  |> Router::reading_within(10000, 300000)
  |> Router::post("/documents", SharedFn::of(store))
  |> Router::listen("0.0.0.0", 8080)!
```

Both are milliseconds, and zero means no limit. The time you allow a slow
client is also how long a hostile one can hold a connection by sending
nothing useful, so allow what the slowest legitimate upload needs. Neither
limit covers the handler or the answer. A handler that must finish in time
uses [`timeout`](/docs/cookbook/timeouts-and-cancellation/), and the answer has
[a limit of its own](#bound-how-slowly-an-answer-may-be-read).

A request body may be counted or chunked, so a client that streams an upload
works, but the handler runs only once all of it has arrived. A request whose
length is unclear is refused before any handler sees it: [Known
limitations](/docs/limitations/#http-surface) lists what that covers.

## Bound how slowly an answer may be read

A client can also ask and then not read. The operating system takes a few
megabytes for it, and after that the server waits. So a client that keeps the
server waiting has to take at least 32 KB in every thirty seconds, or all that
is left of the answer when that is less. One that does not is let go of, and the
connection is reset.

**This judges progress and not time**, so a large download over a slow link is
not cut off for taking long. Measured on Linux with an answer of 4 MB, clients
that read 5 and 10 KB a second were kept, and clients that read 2 KB a second and
less were not. A client that pauses its download for more than thirty seconds is
let go of too.

`Router::sending_at_least` takes other numbers, in bytes and milliseconds, and
zero for either means no limit:

```khora
Router::new()
  |> Router::sending_at_least(65536, 20000)
  |> Router::get("/export", SharedFn::of(export))
  |> Router::listen("0.0.0.0", 8080)!
```

What you choose is also how long a client that reads nothing can hold a
connection. Shorter than thirty seconds, the limit begins to cut off honest
clients on slow links: the operating systems at the two ends say only now and
then that something was read, and for a client reading 5 KB a second that was
once in 26 seconds.

An answer small enough for the operating system to take whole never waits, so
nothing about it is judged. [Streamed responses](/docs/cookbook/streaming-responses/#when-it-stops)
are held to the same limit while a write waits.

## Stopping a service

`Router::listen` serves until the process stops. **On a `SIGTERM` or `SIGINT`
the router finishes the requests it has begun, and then the program stops.** In
order:

1. It stops accepting. Connections the operating system had already accepted
   are served; later ones are refused.
2. Connections with no request on them are closed. A request has begun once
   its first byte has been read.
3. Each request that has begun is answered in full, with `Connection: close`.
4. The program is canceled: `scoped` finalizers run and it exits 130.

For an ordinary deploy that is the whole answer. It needs nothing of `main`,
and it is the same for `listen_tls`, `serve_forever` and `serve_secured`.

**Step 3 is given eight seconds**, and ends sooner if the last answer does.
Requests still unfinished then are cut off with no answer. A second signal ends
the wait at once. `Router::stopping_within` sets another limit, in
milliseconds, and 0 means no waiting at all:

```khora
Router::new()
  |> Router::post("/reports", SharedFn::of(build_report))
  |> Router::stopping_within(25000)
```

Whatever stops the program has to wait longer than that, or it kills the
process before the finalizers run. The default fits the ten seconds
`docker stop` waits, and leaves two for the finalizers. A
[PostgreSQL pool](/docs/packages/postgres/#deadlines) can use up both, so give a
service that has one more. If you raise the router's limit, raise the other:
[containers](/docs/deployment/containers/) and
[Linux](/docs/deployment/linux/#shutdown) have the settings.

Two things to know about the wait:

- **The rest of the program runs on during it.** A handler may be waiting for
  a fiber beside the router, a connection pool's for one, so nothing outside
  the router is canceled until the requests are done.
- **A background worker gets none of the eight seconds for itself.** It runs on
  while the router finishes, is not told that the program is stopping, and is
  canceled the moment the last answer is out, which on an idle service is at
  once. It then stops at its next wait, wherever in a job that is. What still
  runs is its finalizers: put what has to happen to a job that was begun in one,
  with [`Channel::claim`](/docs/cookbook/taking-work-off-a-queue/) or
  `Region::defer`. A finalizer is not cut short by the cancellation, only by
  whatever kills the process. To take no new job during the wait, a worker can
  ask `is_stopping()` before each one.
- **A streamed response counts as a request.** A stream that finishes in time
  is whole. A feed that never ends uses up the entire limit and is then cut
  off, without the last chunk, so the client can tell, unless it asks
  `is_stopping()` and ends itself. [When it stops](/docs/cookbook/streaming-responses/#when-it-stops) has
  the detail.

The rest of this section is for a service that stops *itself*. Only a signal
gives requests time: canceling the listener's fiber, or a `timeout` around it,
cuts them off at once.

A `/shutdown` route is the usual form: a service that stops on a request. It runs `listen` on a fiber and lets go of
that fiber when a route says to.

**Cancel the listener, or detach it — both work.** A canceled listener
notices in the poll loop a parked `accept` sits in, unwinds, and releases its
port.

`cancel` is the better of the two when you want the port released before the
next line runs: it stops the listener and `Fiber::wait` tells you when that has
happened. `detach` says "stop waiting on this" and returns at once, which is
what you want when nothing afterwards depends on the socket being closed.

Drain first and stop last: stop accepting work, wait for what is in flight,
then let go of the listener. Inside a `main` that has already created
the `jobs` channel, spawned `worker`, bound `port`, and installed a `Clock`
and a `Net`:

```khora
let stop = Shared::of(false);
let server = Fiber::spawn(fn () =>
  Router::new()
    |> Router::post("/shutdown", SharedFn::of(fn _r => {
        Shared::set(stop, true);
        Response::text(200, "stopping")
      }))
    |> Router::listen("0.0.0.0", port)!);

loop {
  clock.sleep(50);
  if Shared::get(stop) { break };
};

// Whatever the handlers feed: close it, and wait for the work already taken.
Channel::close(jobs);
Fiber::wait(worker)! catch { _ => eprint("the worker failed") };
// Only now.
Fiber::detach(server);
```

If `worker` raised, `Fiber::wait` raises its error, as `Fiber::join` would,
and the `catch` is what lets the stop carry on. Without it `main` leaves at the
wait, before the listener is let go of — and releasing `server` on the way out
waits for a listener that never ends, so the program hangs instead of
stopping. A failure handed back this way is not reported again. A fiber nobody
waits for or joins is reported on standard error when its handle is let go of:
`khora: a fiber ended with an error nobody was waiting for`. A canceled one is
not reported. That line does not say *when* the worker failed — only when its
handle went — so a supervisor that has to react while the program runs asks
`Fiber::finished` and then joins, as below. [Known
limitations](/docs/limitations/#concurrency-combinators) has every case.

Two things are worth being deliberate about. A request that arrives during the
drain finds a closed channel, so `Channel::send` answers `false` — count it
where it is refused, or the job is accepted and never seen again; the same
reconciliation [taking work off a
queue](/docs/cookbook/taking-work-off-a-queue/) is about, one layer up.

**A program does not exit while a listener fiber is still running.** Releasing
a `Fiber` handle waits for the child — that is the guarantee that stops a fiber
outliving the scope that owns it — and a listener never ends on its own. So a
`main` that spawns a listener and then finishes its other work *hangs at the
end*, after its last line, with nothing printed to say why.

Cancel the listener before `main` returns, or detach it if the program is
exiting anyway:

```khora
Fiber::cancel(server);
Fiber::wait(server)!;
```

A listener that had already failed — its port would not bind, say — is not
stopped by the `cancel`, because there is nothing left to stop, and
`Fiber::wait(server)!` raises its `HttpError` out of `main`. That is usually
what you want at the end of a program: it exits non-zero with the error.
To finish regardless, write `Fiber::wait(server)! catch { _ => () }`.

This is the same fact as "drain first, stop last" seen from the other side: the
listener is a child like any other, and somebody has to end it.

**A listener that cannot bind does not stop the process on its own.**
`Router::listen` raises inside the fiber that `Fiber::spawn` started, and
nothing reaches `main`: the failure is reported on standard error only when the
handle is let go of, and a `main` polling a stop flag holds the handle for as
long as it polls. So it is told nothing it can act on and keeps polling. A
second copy started on a busy port serves nothing and, under a supervisor that
restarts on exit, never restarts.

Logging the port before you listen does **not** mitigate this: the line is
printed whether or not the bind succeeded, so it reports a healthy start for a
process listening on nothing.

Ask the fiber instead. `Fiber::finished` answers without waiting, which is the
one question a supervisor loop needs:

```khora
let server = Fiber::spawn(fn () => Router::listen(router, "0.0.0.0", port)!);

loop {
  clock.sleep(50);
  if Fiber::finished(server) {
    // A listener that stopped without being asked never started. `join` has
    // the error; nothing below this is worth doing.
    //
    // Ask `canceled` first. A fiber that was told to stop has no answer, and
    // `join` on one ends the program at 130 rather than handing back the
    // `HttpError` this branch is written to report.
    if Fiber::canceled(server) { break };
    error("the listener stopped on its own");
    Fiber::join(server)!;
    break
  };
  if Shared::get(stop) { break };
};
```

That turns a process that hung for ever into one that exits non-zero with the
`HttpError` on stderr, which is what a supervisor can see. Probing your own
port once after spawning works too and proves a little more — that the socket
answers, not just that the fiber is alive:

```khora
match client.send(Call::get("http://127.0.0.1:${port}/health")) {
  Result::Err(_) => {
    eprint("could not bind ${port}");
    Fiber::detach(server);
    return 1
  },
  Result::Ok(_) => info("listening on ${port}"),
};
```

Restarting on the same port inside a minute is fine: the listener sets
`SO_REUSEADDR`, so a port left in `TIME_WAIT` by the previous run binds
straight away. A port held by a *live* process still fails, as it should.

For a container, a `SIGTERM` unwinds the program and runs its finalizers, so
the in-program half is covered. Draining at the layer above — out of the load
balancer, wait, then stop — is still what
[Containers](/docs/deployment/containers/) recommends, because it is what stops
*new* requests arriving.

## A trap in a handler is that request's 500

The router runs each request inside
[`contain`](/docs/reference/traps/#containing-a-trap-with-contain). A checked
overflow, an index outside an array or a division by zero in a handler
answers `500 Internal Server Error`, and every other request -- the ones in
flight beside it and the ones after it -- is answered as usual. The trap is
printed to stderr with the fiber, the method and the route, and `(contained;
the fiber continues)`, so it is in the log for somebody to fix:

```
khora: Int addition overflowed on fiber 12 in GET /orders/:id (contained; the fiber continues)
note: re-run with KHORA_BACKTRACE=1 to see where
```

The route is the one the program mounted. The path and the query are not there,
because they hold what a client sent. A fiber that the handler spawned is not
named with a request.

With `KHORA_BACKTRACE=1` in the service's environment, the functions and lines
that led to it follow instead, for the first ten traps in any 60 seconds.

The client is told nothing about what went wrong; the sentence can name an
index or a value, which is not its business.

**A line your handler writes when it is done is not written by one that traps.**
Write it as a scope ends, and the request is in your log with its 500:

```khora
fn logged(route: String, handle: () -> Response) -> Response with { log: Log } {
  scoped(fn () => {
    let status = acquire(Shared::of(500), fn status =>
      log.record(Severity::Info, "request", [text("route", route), number("status", Shared::get(status))]));
    let response = handle();
    Shared::set(status, response.status);
    response
  })
}
```

The service that `khora new --service` writes does this. A request that is cut
off when the service stops leaves a line with 500 too, though its client gets no
answer.

A trap is still a bug, and three things keep it from becoming a quiet stream
of 500s:

- **The trap budget.** Once the process has contained 1,000 traps in 60
  seconds, the next one ends it with status 134, where a supervisor sees it.
  `KHORA_TRAP_BUDGET=N` sets another count and `N/SECONDS` another window.
- **Validation at the boundary.** A request-shaped integer should be checked
  before it reaches arithmetic, which is what [Decoding
  input](/docs/cookbook/decoding-input/) is for. The `checked_*` forms answer
  `None` where `*` would trap.
- **More than one process.** Running out of stack, a trap in a finalizer and
  the runtime's own fatal errors still end the process, so a service still
  wants a supervisor and a second instance.

A service that would rather stop on the first bug opts out:

```khora
Router::new()
  |> Router::uncontained
  |> Router::get("/", SharedFn::of(index))
  |> Router::listen("0.0.0.0", 8080)!
```

With that, a trap in a handler ends the process with status 134, taking every
in-flight request with it. [Traps](/docs/reference/traps/#what-this-means-for-a-server)
has the whole of it.

To see these pieces in one program, with a database pool and a background
worker, see [Put a whole service together](/docs/cookbook/whole-service/).

For the complete router, request, response, and client surface, see the [HTTP API reference](/docs/stdlib/api/net/http/).
