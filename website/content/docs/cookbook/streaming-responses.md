---
title: Stream a response
sidebar:
  order: 15
---

Most answers are known whole before the first byte goes out. Some are not:
tokens from a language model as they arrive, progress from a long job, a large
export, a feed of server-sent events a browser keeps open. `Response::streamed`
sends the status and headers at once and then writes the body as a producer
function writes it.

## Complete example

This service answers `/countdown` with server-sent events, one a second, and
resumes where a reconnecting browser left off:

```khora
module main;

import std::core::{ChildFailed, Option, SharedFn};
import std::clock::{Clock};
import std::net::{Net};
import std::net::http::{BodyWriter, HttpError, Request, Response, Router, Sse, StreamError};

/// Counts down from `from`, an event a second, each with its number as its
/// `id` so a browser that reconnects says where it got to.
fn countdown(events: BodyWriter, from: Int) -> () with { clock: Clock } raises StreamError {
  let mut left = from;
  while left > 0 {
    Sse::event_with_id(events, Int::to_string(left), "tick", Int::to_string(left))!;
    clock.sleep(1000);
    left = left - 1
  };
  Sse::event(events, "done", "liftoff")!
}

/// Where to start: one below what the browser last saw, or ten.
fn start_from(request: Request) -> Int {
  match Request::header(request, "Last-Event-ID") {
    Option::None => 10,
    Option::Some(seen) => match Int::of_string(seen) {
      Option::Some(n) => n - 1,
      Option::None => 10,
    },
  }
}

fn stream(request: Request) -> Response with { clock: Clock } {
  let from = start_from(request);
  Sse::response(SharedFn::of(fn events => countdown(events, from)!))
}

pub fn main() raises HttpError + ChildFailed {
  with { clock: Clock::real(), net: Net::real() } {
    Router::new()
      |> Router::serving_at_most(1000)
      |> Router::get("/countdown", SharedFn::of(fn request => stream(request)))
      |> Router::listen("0.0.0.0", 8080)!
  }
}
```

`curl -N http://127.0.0.1:8080/countdown` prints each event as it is sent.
`-N` turns off curl's own buffering; without it the events still leave the
server one at a time, and curl holds them.

## How the body is written

The handler returns at once with a response that carries a producer. The
router sends the status and headers, then runs the producer on the fiber that
serves the connection. Each `write` — and each `Sse` call, which is a write —
goes to the client then, rather than when the producer finishes. The producer
returning ends the body.

An HTTP/1.1 client is sent `Transfer-Encoding: chunked`, a chunk per write,
and the connection can carry its next request once the body ends. An HTTP/1.0
client cannot read chunks, so it is sent the bytes as they are and the
connection is closed to end the body. A streamed response carries no
`Content-Length`, and no `Content-Type` unless its headers name one
(`Sse::response` names `text/event-stream`). A `HEAD` request is sent the
headers, and the producer does not run; the same goes for every request when
the status is a 1xx, 204 or 304, which have no body. A `Content-Length` or
`Transfer-Encoding` among the headers is left out, because the framing is the
connection's.

`Response::streamed(status, headers, producer)` is the general form:

```khora
fn export(_request: Request) -> Response {
  Response::streamed(200, [{ name: "Content-Type", value: "text/csv" }], SharedFn::of(fn body => {
    body.write("id,name\n")!;
    body.write("1,ada\n")!;
  }))
}
```

The producer is a `SharedFn`, like a route's handler, so that a `Response`
stays a value two fibers can hold. What it captures is checked where it is
written: an immutable value or a `Shared` cell, not a `Map` from the request.
Read what it needs from the request first, as `stream` reads `from` above.

## When it stops

**The client goes away.** The producer is stopped within about half a second,
wherever it is waiting: in a `sleep`, for a message, for the database. If it
writes first, the write raises `StreamError::Closed`. Either way its place is
free for another client.

A client whose machine or network vanishes says nothing, and only a write can
find that out. A feed that is quiet for long writes something now and then.
`Sse::comment` sends a line the browser ignores:

```khora
fn quiet_feed(events: BodyWriter) -> () with { clock: Clock } raises StreamError {
  loop {
    Sse::comment(events, "still here")!;
    clock.sleep(15000);
  }
}
```

**A client that shuts down its sending half counts as gone**, even if it goes on
reading: from the server the two look the same, and the other is every browser
tab that is closed. `nc -N` does this at the end of its input.

**The client stops reading.** A `write` waits for it, and gives up with
`StreamError::Closed` when the client takes less than 32 KB in thirty seconds;
see [Bound how slowly an answer may be read](/docs/cookbook/http-service/#bound-how-slowly-an-answer-may-be-read).

**The server stops.** On a `SIGTERM` or `SIGINT` a producer runs on, like any
request that has begun, for as long as `Router::stopping_within` allows: eight
seconds unless it says otherwise. A producer that finishes in
that time sends a whole response, which is why an export or a model's answer
survives a deploy. One still running then is canceled and stops wherever it is
waiting — in a `sleep`, in a write to a client that is not reading — and the
body ends without its last chunk, so an HTTP/1.1 client knows it was cut off.

An endless feed would therefore make every stop take the whole of that time. It
asks `is_stopping()` instead, and ends with a whole body:

```khora
import std::net::http::{is_stopping};

fn feed(events: BodyWriter) -> () with { clock: Clock } raises StreamError {
  while !is_stopping() {
    Sse::event(events, "tick", "")!;
    clock.sleep(1000)
  };
  Sse::event(events, "restarting", "")!
}
```

Ask as often as the stop may be late: a feed that waits a minute between events
waits in shorter steps and asks between them. A browser's `EventSource`
reconnects by itself when the body ends.

A `timeout` around `listen`, or canceling the fiber it runs on, cancels the
producer at once.

In every case, what the producer registered with `Region::defer` or `acquire`
runs on the way out, so a producer holding a database lease or a file gives it
back.

**The producer gives up.** It raises nothing but `StreamError`, because a
response has no type of its own for what a handler raises. Something else it
calls that fails is caught inside it and ended there — with a last event that
says so, or by raising `StreamError::Abandoned`, which ends the body without
its last chunk so that an HTTP/1.1 client knows it was cut off. A trap in a
producer does the same, in a router that contains traps. The status has
already gone by then, so no 500 reaches the client.

**Nothing else bounds it.** A producer that never returns holds its connection
for as long as its client stays and the server runs. Wrap the work in a
`timeout` where a stream should end by a deadline.

## Each stream holds a connection

A connection's fiber is inside the producer for as long as the producer runs,
and it counts against the router's connection limit for all of that time.
A router serves 256 connections at once by default; a service that keeps
hundreds of streams open raises it with `Router::serving_at_most`, as the
example does. Past the limit, a new connection waits in the operating system's
queue until a stream ends. See
[Build an HTTP service](/docs/cookbook/http-service/#bound-the-resource-that-is-actually-constrained).

## Server-sent events

`Sse::event(events, name, data)` sends one event. Each line of `data` becomes
a `data:` line of its own, which is how the format carries a line break, and
the browser joins them back with `\n`. An empty `name` sends an unnamed event,
which the browser delivers as `message`. `Sse::event_with_id` adds an `id` the
browser sends back as `Last-Event-ID` when it reconnects. A line break in a
name or an id is left out, so neither can start a field of its own.

`Sse::text(id, name, data)` is the same event as a `String`, for a producer
that writes through something else.

## Test a producer without a server

A producer is a function of a `BodyWriter`, and a `BodyWriter` is a record of
one closure, so a test builds one that keeps what it is given:

```khora
module main;

import std::core::{List, Shared, SharedFn, assert_that};
import std::net::http::{BodyWriter, Sse, StreamError};

fn greet(events: BodyWriter) -> () raises StreamError {
  Sse::event(events, "greeting", "hello\nworld")!
}

test "greet sends one event with two data lines" {
  let kept: Shared<List<String>> = Shared::of([]);
  let writer: BodyWriter = { write: fn chunk => { let _ = Shared::update(kept, fn k => List::Cons(chunk, k)); } };
  greet(writer)! catch {
    StreamError::Closed => assert_that(false, "closed"),
    StreamError::Abandoned => assert_that(false, "abandoned"),
  };
  assert_that(Shared::get(kept) == ["event: greeting\ndata: hello\ndata: world\n\n"], "the event");
}
```

What is out of reach: HTTP/2, WebSocket, and compressing a stream.
