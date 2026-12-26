---
title: Put a whole service together
sidebar:
  order: 18
---

The other recipes take one piece each. This one is the pieces in one program: a
`Router`, a PostgreSQL pool, a worker beside the router, and a stop that loses
nothing.

It takes orders over HTTP and ships them in the background:

- `POST /orders/:key` places an order for the item in the body. The client
  chooses the key, and sending the same key again places nothing more.
- `GET /health` says whether the database answers.
- A worker marks orders as shipped, a few at a time.

## Complete example

The project depends on the [`postgres` package](/docs/packages/postgres/), says
once that it accepts the previews it uses, and grants what it reaches. A project
from `khora new` refuses the rest:

```toml
[lints]
preview-api = "allow"

[permissions]
default = "deny"
listen = ["8080"]
network = ["127.0.0.1:5432"] # `PGHOST` and `PGPORT`, as they are spelled there
env = ["PG*"]
extern = ["postgres"]
```

<!-- package: postgres -->
```khora
module main;

import std::core::{ChildFailed, Fibers, List, Nursery, Option, Raised, Result, SharedFn, acquire, nursery, scoped, timeout};
import std::clock::{Clock};
import std::crypto::{SecureRandom};
import std::db::{Cell, Db, DbError, Row, transaction};
import std::env::{Env, EnvError, variable_or};
import std::log::{Log, Severity, info, warn};
import std::net::{Net};
import std::net::http::{HttpError, Params, Request, Response, Router};
import std::random::{Random};
import std::resilience::{Schedule, retry_while};
import postgres::db::{Settings};
import postgres::pool::{Pool, Reconnect, close, open_with, with_db};

// --- the database's part -----------------------------------------------------

fn create_tables() -> Result<Int, DbError> with { db: Db } {
  db.execute(
    "create table if not exists orders (key text primary key, item text not null, shipped boolean not null default false)",
    [],
  )
}

/// Places the order `key`, once, however many times it is called: a key that is
/// there already changes nothing.
fn place(key: String, item: String) -> Result<Int, DbError> with { db: Db } {
  transaction(fn () => db.execute(
    "insert into orders (key, item) values ($1, $2) on conflict (key) do nothing",
    [Cell::Text(key), Cell::Text(item)],
  ))
}

/// Ships up to ten orders and says how many. Two copies of the service can run
/// this at once: each skips the rows the other has locked.
fn ship() -> Result<Int, DbError> with { db: Db } {
  transaction(fn () => db.execute(
    `update orders set shipped = true where key in
       (select key from orders where not shipped limit 10 for update skip locked)`,
    [],
  ))
}

/// Runs `body` on a connection, with either way it can fail raised: no
/// connection to be had, and what the database answered.
fn on_a_connection(pool: Pool, body: () -> Result<Int, DbError> with { db: Db }) -> Int raises DbError {
  match with_db(pool, body) {
    Result::Ok(Result::Ok(n)) => n,
    Result::Ok(Result::Err(why)) => raise why,
    Result::Err(why) => raise why,
  }
}

/// Whether to place the order again.
fn worth_another_try(why: DbError) -> Bool {
  match why {
    DbError::Disconnected(_) => true,
    // It may have been placed. The key is what makes asking again safe.
    DbError::OutcomeUnknown(_) => true,
    DbError::RolledBack(cause) => worth_another_try(cause),
    DbError::Rejected(_, _) => false,
  }
}

// --- the handlers ------------------------------------------------------------

fn order(pool: Pool, request: Request) -> Response with { clock: Clock, log: Log, random: Random } {
  let key = Option::unwrap_or(Params::get(request.params, "key"), "");
  let placed = timeout(4000, fn () =>
    retry_while(
      Schedule::backoff(50, 500),
      fn failure => worth_another_try(Raised::only(failure)),
      fn () => on_a_connection(pool, fn () => place(key, request.body))!,
    )!)! catch {
    why => { warn("order ${key} was refused: ${why}"); Option::None },
  };
  match placed {
    Option::Some(1) => Response::text(201, "ordered\n"),
    Option::Some(_) => Response::text(200, "ordered\n"),
    Option::None => Response::text(503, "not confirmed: send it again with the same key\n"),
  }
}

fn health(pool: Pool) -> Response {
  match timeout(1000, fn () => with_db(pool, fn () => db.query("select 1", []))) {
    Option::Some(Result::Ok(Result::Ok(_))) => Response::text(200, "ok\n"),
    _ => Response::text(503, "no database\n"),
  }
}

// --- beside the router -------------------------------------------------------

/// Ships orders until it is stopped. **It ends no other way**: a failure is
/// logged and tried again, because nobody is waiting for its answer.
fn ship_for_ever(pool: Pool) -> () with { clock: Clock, log: Log } {
  loop {
    let shipped = on_a_connection(pool, ship)! catch {
      why => { warn("could not ship: ${why}"); 0 },
    };
    if shipped > 0 { info("shipped ${shipped}") } else { clock.sleep(1000) }
  }
}

// --- the program -------------------------------------------------------------

pub fn main() raises HttpError + EnvError + DbError + ChildFailed {
  with {
    clock: Clock::real(), env: Env::real(), net: Net::real(),
    nonces: SecureRandom::real(), random: Random::real(),
  } {
    with { log: Log::json(Severity::Info) } {
      let settings: Settings = {
        host: variable_or("PGHOST", "127.0.0.1")!,
        port: Option::unwrap_or(Int::of_string(variable_or("PGPORT", "5432")!), 5432),
        user: variable_or("PGUSER", "orders")!,
        database: variable_or("PGDATABASE", "orders")!,
        secret: variable_or("PGPASSWORD", "")!,
      };
      let plan = { ..Reconnect::default(), statement: Option::Some(3000) };
      scoped(fn () => {
        // Closed last, when the router and the worker are done with it.
        let pool = acquire(open_with(Fibers::open(), settings, 8, plan), fn p => { close(p); info("stopped") });
        on_a_connection(pool, create_tables)!;
        nursery(fn () => {
          nursery.spawn(fn () => ship_for_ever(pool));
          Router::new()
            |> Router::post("/orders/:key", SharedFn::of(fn request => order(pool, request)))
            |> Router::get("/health", SharedFn::of(fn _request => health(pool)))
            |> Router::listen("0.0.0.0", 8080)!
        })!
      })!
    }
  }
}
```

```console
$ curl -d 'a lamp' http://127.0.0.1:8080/orders/7f3a
ordered
```

## Why it is in this order

**The scope of each thing is the block it is written in**, so what is written
outermost is let go of last. The pool is outside the nursery because both the
router and the worker use it. The worker is inside the nursery with the router
because neither should outlive the other.

On a `SIGTERM` that gives:

1. The router stops accepting and finishes the requests it has begun, for up to
   eight seconds. The worker and the pool go on, because a request may be
   waiting for either.
2. The program is canceled. The worker stops where it is waiting. If that is
   inside a transaction, the transaction is rolled back, and the orders in it are
   shipped by the next worker.
3. The nursery ends, and then the scope, which closes the pool.
4. The program exits 130.

[Stopping a service](/docs/cookbook/http-service/#stopping-a-service) has the
limits, and what to allow for them in whatever sends the signal.

## A retry that is safe

A `POST` that changes something can be retried only if the second attempt
cannot do it twice. `DbError` says which failures are in doubt: `Disconnected`
means that nothing was applied, and `OutcomeUnknown` that the connection was
lost after the `COMMIT` was sent. A `timeout` that answers `None` is in doubt as
well, because it may have run out during the `COMMIT`. Here the order's key is written by the same
transaction as the order. If the first attempt did commit, the second finds the
key and changes nothing, so both are tried again.

The same key covers the client. One that is answered `503`, or not answered at
all because the server was stopped, sends the same request again.

Without a key, `OutcomeUnknown` must not be retried. Tell the caller that the
change may have been made.

## What it says when something is wrong

- **The database is away.** The pool logs one line when it cannot connect or
  loses the connections it has, with the reason, and one when it has every
  connection again. [Which of three things is
  wrong](/docs/packages/postgres/#which-of-three-things-is-wrong) tells that from
  a locked row and from a pool that is too small. `with_db` waits for a
  connection for as long as the pool is trying to get one, so each handler has
  a `timeout` of its own and answers `503` when it runs out.
- **A statement hangs.** `statement` ends the worker's after three seconds. A
  handler's `timeout` covers its statements as well, and both are inside the
  router's eight seconds.
- **Every connection is taken.** The router logs a line, at most one a minute.
- **A client does not read its answer.** It is let go of after thirty seconds,
  and its place is free. See
  [Bound how slowly an answer may be read](/docs/cookbook/http-service/#bound-how-slowly-an-answer-may-be-read).
