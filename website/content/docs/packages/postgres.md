---
title: postgres
description: A PostgreSQL client that speaks the wire protocol directly.
---

A PostgreSQL client written in Khora. It speaks the v3 wire protocol over a
socket — there is no `libpq` to install and no C to link — and it supplies the
[`Db`](/docs/stdlib/api/db/) capability that `std::db`'s transaction contract
is written against.

```toml
[dependencies]
postgres = { git = "https://github.com/codyspate/khoralang", subdir = "packages/postgres", version = "0.2" }
```

`khora install postgres` writes that line. Ask for the version released with
your toolchain, `0.2` with Khora 0.5 or `0.1` with Khora 0.4; [Packages](/docs/packages/)
has the table.

**With a 0.5.0 release candidate, install it by the candidate's tag:**

```bash
khora install postgres --rev v0.5.0-rc.7
```

`0.2` is tagged when Khora 0.5.0 is released. Until then the newest release is
`0.1.0`, which is what `khora install postgres` takes, and a 0.5.0 candidate
cannot compile it: the errors are inside the package, and the first says that
`khora_random_seed` names one of the runtime's own C symbols. If you have
already installed it, run the command above to replace the entry, then
`khora approve postgres`, because the newer version
[reaches more](/docs/reference/modules-and-packages/#what-each-dependency-reaches).

**[`packages/postgres/README.md`](https://github.com/codyspate/khoralang/blob/main/packages/postgres/README.md)
is the reference** — every function, both usage styles, and the honest list of
what is missing. This page is the overview.

## As a capability

The point of the package is that a caller does not hold a connection. It holds
`Db`, and `std::db`'s [`transaction`](/docs/stdlib/api/db/) decides what
happens when a fiber is canceled mid-statement:

<!-- package: postgres -->
```khora
import postgres::pool::{open, with_db};

let pool = open(crew, settings, 8);

with_db(pool, fn () =>
  transfer(10, 20, 2500)
)
```

`open` runs inside the program's
`with { clock: Clock::real(), net: Net::real(), nonces: SecureRandom::real(), random: Random::real() }`,
or in a function whose `with` row passes those four along. The pool's fibers
use them for as long as it lives: the clock for the reconnect schedule, `Net` to
dial, the randomness for the schedule's jitter, and the secure source for each
connection's SCRAM nonce. `close` takes the clock. A library cannot make them
itself; see
[Capabilities](/docs/reference/capabilities/#real-capabilities-are-made-where-the-program-starts).
A function that only runs queries needs `with { db: Db }` and none of the four.

A server on this machine is reached over plain TCP. **Any other host gets TLS
with its certificate checked, or no connection**: a server that does not offer
TLS is refused. [TLS](#tls) has the settings.

A `transaction` inside another one on the same lease is a savepoint on that
connection (`SAVEPOINT khora_sp_1`, `khora_sp_2`, and so on, one per level),
released when the inner body answers `Ok` and rolled back to when it does
not. Each connection keeps its own depth, so fibers on different leases nest
independently. A `COMMIT` that PostgreSQL answers with a rollback, because a
statement in the transaction failed, is reported as `DbError::RolledBack`.

`with_db` leases a connection, installs it as the `db` capability for the
duration, and returns it afterwards — including when the body raises, and
including when the fiber is canceled, whether in the body or while it is
still waiting for a connection.
`transfer` never names a connection, which is what keeps the capability from
turning back into a parameter threaded through every signature.

A connection can also be used directly, without a pool, for a script or a
migration. The README covers that shape.

## Permissions

A program whose manifest has a [`[permissions]`](/docs/reference/manifest/)
table grants the database's address under `network`:

```toml
[permissions]
network = ["db.example.com:5432"]
```

The entry is the host as `Settings` spells it, so `localhost` and `127.0.0.1`
are two different entries. A connection it does not cover is refused before
anything is looked up, and the reason, in `health` and in what `with_db`
answers, names the entry to add.

With `default = "deny"` the package has to be listed as well, because it
declares one of the runtime's functions, a counter that its tests use:

```toml
[permissions]
default = "deny"
network = ["db.example.com:5432"]
extern = ["postgres"]
```

## Deadlines

Put a [`timeout`](/docs/cookbook/timeouts-and-cancellation/) around the work,
and it returns at the deadline whether or not the server has answered: with a
row locked by somebody else, with the server frozen, or with the network
dropping packets. A `SIGTERM` stops a waiting program the same way, once an HTTP
server in it has [finished its requests](/docs/cookbook/http-service/#stopping-a-service).

<!-- package: postgres -->
```khora
import postgres::pool::{with_db};

match timeout(2000, fn () => with_db(pool, fn () => transfer(10, 20, 2500))) {
  Option::Some(answer) => answer,
  Option::None => Result::Err(DbError::rejected("no answer in time")),
}
```

**`None` around a transaction does not mean it was not applied.** The deadline
may have passed while the `COMMIT` was being answered. When the caller has to
know, set a limit on each statement instead, which answers with an error that
says:

<!-- package: postgres -->
```khora
import postgres::pool::{Reconnect, open_with};

let pool = open_with(crew, settings, 8, {
  ..Reconnect::default(),
  statement: Option::Some(2000),
});
```

| What ran out of time | What the caller is told |
| --- | --- |
| a statement in a `transaction` | `RolledBack`: nothing was applied |
| the `BEGIN` | `Disconnected`: nothing was applied, because the body never ran |
| the `COMMIT` | `OutcomeUnknown`: the transaction may have committed |
| a statement outside a `transaction` | `OutcomeUnknown`: a write may have happened |

`statement` is in milliseconds and covers one statement, from sending it to
the last of its rows; a `query_each` batch counts as one. The program counts
it, so it holds against a server that is frozen or cut off, which
PostgreSQL's own `statement_timeout` does not. There is no limit unless you
set one, because only you know how long your longest statement takes. Give a
migration or a report a pool of its own, or a connection.

**What happens to the statement.** The server is asked to stop it, on a second
connection to the same address (PostgreSQL's `CancelRequest`), secured the
same way as the first. That is what makes the server let go of its locks: a
statement waiting for a lock does not notice that its client has gone. The
pool asks until the server has answered, for at most two seconds, then closes
the connection and opens another, so a statement cut short costs a reconnect.
The caller does not wait for any of this. A `COMMIT` is never asked to stop.

**What cleanup may take.** A transaction stopped between statements sends its
`ROLLBACK` and waits at most one second for the answer; past that the
connection is closed, which ends the transaction too. A shutdown waits at most
two seconds for statements to be stopped, however many there are: they are
stopped at the same time.

**Behind an HTTP server, the two waits add up.** On a `SIGTERM` a `Router` gives
the requests it has begun eight seconds, and the pool goes on lending
connections to them. One that is still waiting for the database after that is
cut off with no answer, and its statement is stopped then. If the database has
stopped answering, that takes the pool's two seconds as well, so the program can
need ten in all, which is when `docker stop` kills it. For such a service, allow
the container [longer](/docs/deployment/containers/#health-and-shutdown), or set
`statement` a few seconds below the router's limit: the requests are then
answered with an error instead of being cut off, and the program ends sooner.

### Waiting for a lock

A `timeout` covers waiting for a connection, for locks and for the answers
together. To give up on a lock alone, and keep the connection, ask the server:

<!-- package: postgres -->
```khora
transaction(fn () => match db.execute("set local lock_timeout = '500ms'", []) {
  Result::Err(why) => Result::Err(why),
  Result::Ok(_) => transfer(10, 20, 2500),
})
```

The statement that waits longer is refused with the code `55P03`, and the
transaction is rolled back. `set local` lasts until the transaction ends.
`set local statement_timeout` works the same way for a statement's whole
time, with the code `57014`. Both are counted by the server, so neither helps
when the server is what has stopped.

## Errors

A refusal from the server is `DbError::Rejected(why, code)`: its message, and
its [SQLSTATE](https://www.postgresql.org/docs/current/errcodes-appendix.html)
as `Option::Some("23505")`. `transaction` answers `DbError::RolledBack(cause)`,
where `cause` is the error that ended it, and `code()` finds the code through
any number of transactions:

```khora
import std::core::{Option};
import std::db::{DbError};

fn worth_retrying(why: DbError) -> Bool {
  match why.code() {
    // A serialization failure, a deadlock, a lock that timed out.
    Option::Some(code) => code == "40001" || code == "40P01" || code == "55P03",
    Option::None => false,
  }
}
```

**A lost connection says whether the work may have been done.** `Disconnected`
means that it was not: the connection was already gone, or the statement was in a
transaction, which is rolled back with its connection. `OutcomeUnknown` means that
it may have been: the request had been sent, and it was a `COMMIT` or a statement
outside a transaction, which PostgreSQL commits by itself. Trying again after
that may apply the work twice. [When a commit's answer is
lost](/docs/cookbook/database-transactions/#when-a-commits-answer-is-lost) has a
retry that cannot.

A query that only reads is `OutcomeUnknown` as well when its answer is lost
outside a transaction, because the driver does not know what your SQL does.
Trying a read again is always safe. The codes `08007` and `40003`, with which a
server says that it does not know the outcome itself, are `OutcomeUnknown` too.

## Lost connections

A pool reconnects a connection it loses, and never lends one that is down.

- **What counts as lost.** A reply cut off partway, a `ROLLBACK` that did not
  arrive (`std::db` calls `broken`), a connection the server closed or reset
  while it sat idle, and one left inside a transaction. Each connection is
  checked before it is lent, so one the server closed between leases is
  caught there rather than by the next query. A notification, a notice or a
  parameter change the server sent to an idle connection does not count: the
  connection is lent as it is, with its session. A message of any other kind
  counts as soon as its first byte is in, so a connection the server is in
  the middle of ending is not lent.
- **A stopped caller never costs the pool a slot.** A fiber stopped by
  `timeout`, `cancel`, `abort` or `cancel_within` anywhere in `with_db` —
  waiting for a connection, holding one, in the middle of a statement or a
  batch, or inside a transaction's `ROLLBACK` — gives its connection back,
  and the pool returns to its full size. Stopped between statements, it gives
  back a connection that is ready. Stopped while the server was still
  answering, it costs a reconnect: the connection is closed, not lent, so the
  next borrower never receives the rest of that answer. See
  [Deadlines](#deadlines). A fiber the body spawns cannot use the body's
  `db`; it takes a lease of its own.
- **Reconnecting.** The old socket is closed first and nothing more is read
  from it. The new one is tried on a backoff: 50 ms, doubling to 5 s, each
  delay drawn at 50-100% of its value, for up to 30 s. `with_db` waits
  through it, the same way it waits when every connection is busy. A
  connection that opens and fails its check before it is ever lent counts
  as a failed attempt on the same backoff, so a server that accepts
  connections and spoils each one sees the backoff's handful of attempts,
  not a slot reconnecting as fast as it can. The 30 s counts time spent
  reconnecting, not the time a connection sat open, so one left idle for
  longer and then closed by a server restart is retried on the backoff too.
- **Shrinking.** A connection that has not come back after 30 s leaves the
  pool. It is not lent, and it tries again every 30 s (±20%) until it
  connects, when it rejoins. So a pool that lost its server grows back to
  full size within one retry interval of the server's return.
- **An outage is in the log.** The pool writes one line to standard error when it
  cannot connect or loses the connections it has, and one when every connection
  is back, as `Log::json` writes them, whatever the number of attempts. A second
  line follows if the reason changes, from "could not reach" to "the database
  system is starting up" for one. Neither has the password in it. The reason can
  be the server's own text, which can name the user, as `password authentication
  failed for user "app"` does.

  ```text
  {"timestamp":1757021376817,"level":"warn","message":"the database pool cannot connect","why":"could not reach db.internal:5432","server":"db.internal:5432","database":"orders","live":0,"connections":8}
  {"timestamp":1757021381442,"level":"info","message":"the database pool has all its connections again","server":"db.internal:5432","database":"orders","live":8,"connections":8}
  ```

- **A connection string in the wrong field is not repeated.** `host`, `user` and
  `database` each take one name. When a whole `postgres://...` or
  `host=... password=...` is put in one of them, the log says `a connection
  string` in its place, and no error, `health` or log line has its text. As a
  `host` it is refused at once. As a `user` or `database` it is sent, because
  PostgreSQL allows any text as a name; when the server refuses it, the error
  has the SQLSTATE and says which field to correct instead of the server's own
  message.
- **An empty pool answers at once.** When no connection is live or
  reconnecting, `with_db` returns `Err(DbError::Disconnected(reason))` with
  the reason the last attempt failed, and so do the callers that were
  already waiting. It does not wait for the next 30-second retry.

<!-- package: postgres -->
```khora
import std::resilience::{Schedule};
import postgres::pool::{Reconnect, health, open_with};

let plan: Reconnect = {
  fast: Schedule::UpTo(Schedule::backoff(100, 2000), 10000),
  slow: Option::Some(60000),
  handshake: 5000,
  statement: Option::None,
};
let pool = open_with(crew, settings, 8, plan);
let now = health(pool);   // { live, reconnecting, down, lent, waiting, why }
```

`Reconnect::default()` is what `open` uses. `Reconnect::never()` makes one
attempt and never retries, and `slow: Option::None` keeps a connection that
gave up out of the pool for good. `handshake` is how long, in milliseconds,
an attempt waits to reach the server, and then for the server to finish the
startup exchange, before it counts as failed and the backoff goes on; the
default is 10 s. A server that accepts connections and never answers is
therefore a server that is down, not a pool that hangs. `statement` is the
limit described under [Deadlines](#deadlines).

`health` is for a readiness check, a log line or a test: a pool with `live`
and `reconnecting` both 0 is failing its callers. While any connection is
reconnecting or down, `why` is why one was last given up, or why the last
attempt to open one failed, such as `password authentication failed for user
"app" [28P01]`, so a wrong password shows at once rather than when the backoff
runs out. It never contains the password. It is `None` when every connection is
live, and in a new pool until an attempt has failed. `lent` is how many
connections callers of `with_db` hold, and `waiting` how many callers wait for
one.

### Which of three things is wrong

Requests that wait for the database look the same from outside whether a row is
locked, the server has stopped, or the pool is too small. `health` and the log
tell them apart. They do it best with a `statement` limit set, because without
one a statement that waits is given up only when its caller is stopped.

| | `health` | in the log |
| --- | --- | --- |
| **The pool is too small** | `lent` equals `live`, `waiting` above 0, `reconnecting` 0 | nothing, and statements succeed |
| **A row is locked** | the same, with `reconnecting` above 0 for a moment each time a statement is given up | nothing from the pool; statements answer `the server did not answer within .. ms` |
| **The server is frozen or cut off** | `reconnecting` climbs to the size of the pool and stays, with a `why` | `the database pool is losing its connections` |

The pool can tell the last two apart because it asks the server to stop a
statement it gives up on. A server with a locked row does that at once. One that
has not after two seconds is an outage, and the line is written then. The line is
wrong where the request does not reach the server, as behind a pooler that does not
pass it on: a locked row is logged as an outage there. A
connection that the server closes while a statement is on it is logged at once.

A pool that is too small and a locked row can look alike for as long as no
statement reaches its limit. The server knows the difference:
`select pid, query from pg_stat_activity where wait_event_type = 'Lock'` lists
the statements that wait for a lock.

`open` returns before any connection has opened, and a pool lends nothing
until one does. A pool whose server is unreachable answers its first callers
`Disconnected` once the 30-second backoff has run out.

**Limits.**

- A connection that dies between the check and the borrower's first
  statement answers that statement `Disconnected`. The pool does not
  resend it, because it cannot know whether the server ran it. Retrying is
  the caller's decision, and the connection reconnects once the lease ends.
- `close` ends a connection that is waiting to retry within about 25 ms, one
  that is connecting within the `handshake` bound, and one whose statement is
  being stopped within two seconds.
- A connection whose peer vanished without closing (a cable pulled, a
  firewall dropping the flow) looks healthy until a statement times out on
  it. The check reads what has arrived and cannot see that.
- A statement is stopped by connecting to the same host again. A host name
  that resolves to several servers, or a pooler that keeps no track of
  `CancelRequest`, may not pass the request on; the caller still returns on
  time, and the statement runs until the server ends it. So does one on a
  server that was frozen for the whole two seconds and then went on.
- `db::serve`, which shares one connection between fibers, has no pool to
  replace that connection. A fiber stopped inside a `transaction` there waits
  for the statement that is running before its `ROLLBACK` is sent.
- A lease hands the borrower the connection itself: the borrower's fiber
  writes the socket and reads the reply, with no fiber in between. What a
  lease costs on top of its statements is taking the connection, the check
  (one non-blocking read), and giving it back.

## TLS

A connection to any host but this machine is encrypted, and the server's
certificate and host name are checked, unless you say otherwise. The driver
asks with PostgreSQL's `SSLRequest` and runs the TLS handshake on the same
connection, so the user name, the password exchange and every row go over
TLS. A server that does not offer TLS is refused, never retried in the clear.

- **The default** is plain TCP for `localhost` and for a loopback address
  written out in full (`127.0.0.1` to `127.255.255.255`, `::1`), and TLS
  with full verification for every other host, including a name that only
  starts like a loopback address (`127.0.0.1.nip.io` is a public name).
  `open`, `open_within`, `pool::open` and `pool::open_with` all use it.
- **Choosing** is `Tls::Off` or `Tls::Verify(roots)`, passed to
  `conn::open_tls`, `pool::open_tls` or `db::serve_tls`. `roots` is the PEM
  text of a certificate authority to trust besides the machine's own store,
  or `""` for none.
- **libpq's settings** go through `Tls::sslmode(mode, rootcert)`, so a
  provider's connection string can be used as it is. The mode is trimmed
  first, so a value read from a file with its newline still reads.

<!-- package: postgres -->
```khora
import postgres::conn::{Tls};
import postgres::pool::{Reconnect, open_tls};

// `bundle` is the text of the provider's CA file, read by the caller.
let tls = match Tls::sslmode("verify-full", bundle) {
  Result::Ok(t) => t,
  Result::Err(_) => Tls::Verify(bundle),
};
let pool = open_tls(crew, settings, tls, 8, Reconnect::default());
```

**`require` and `verify-ca` check more here than in libpq, never less.**
There is no TLS without verification: every mode that asks for TLS checks
the certificate chain and that the certificate names the host.

| `sslmode` | Here | In libpq |
| --- | --- | --- |
| `disable` | plain TCP | the same |
| `allow`, `prefer` | TLS, verified, or refused | falls back to cleartext when the server says no |
| `require` | TLS, verified, or refused | no certificate check |
| `verify-ca` | TLS, verified, or refused | no host name check |
| `verify-full` | TLS, verified, or refused | the same |

`prefer` refuses rather than falls back because a fallback lets anybody on
the network path switch TLS off, by answering no on the server's behalf.

**`sslrootcert` is the certificate's text, not a path**: the driver reads no
files, so it needs no file capability. Read the file and pass what it holds.
A path passed by mistake is refused as not PEM, and the message says to pass
the contents.

- **Amazon RDS and Aurora**: `verify-full`, with RDS's global CA bundle
  ([download](https://truststore.pki.rds.amazonaws.com/global/global-bundle.pem))
  as `sslrootcert`, and the endpoint name as the host.
- **Google Cloud SQL**: depends on the instance's server CA mode. With the
  **shared CA** or a **customer-managed CA**, pass the server CA as
  `sslrootcert` and connect by the instance's DNS name (`dnsNames` in
  `gcloud sql instances describe`), which needs that name to resolve. With
  the **per-instance CA** (the older default), the certificate names no host
  you can connect by over a public IP, unless the instance uses Private
  Service Connect, and this driver always checks the name, so it cannot
  connect directly. Switch the instance to a shared or customer-managed CA,
  or connect through the Cloud SQL Auth Proxy on `127.0.0.1`, which does the
  TLS itself.
- **Neon and Azure Database for PostgreSQL**: publicly signed certificates,
  so `Tls::Verify("")` on a machine with an ordinary trust store. Azure's
  certificates chain to DigiCert Global Root G2 or Microsoft RSA Root CA
  2017; Microsoft is moving servers off the older DigiCert Global Root G1
  (CA) in 2026, so a machine whose store has only G1 needs G2 added.
- **Supabase**: download the certificate from the project's Database
  Settings (`prod-supabase.cer`) and pass its contents as `sslrootcert`. It
  must be PEM text (`-----BEGIN CERTIFICATE-----`); if the file is DER,
  convert it first with `openssl x509 -inform der -in prod-supabase.cer
  -out prod-supabase.pem`.
- **A provider that hands out a CA file to download**: that file, as PEM, as
  `sslrootcert`.

A refusal says which it was: the server does not offer TLS, its certificate
is not signed by a trusted authority, the certificate does not name the
host, or the handshake broke off or ran out of time. An answer of `N`
names the call that connects without TLS, for a server on a network you
trust. Through a pool the refusal is the `Disconnected` reason, and the
first two are answered at once: a pool does not retry, on its fast
schedule, a refusal that will be the same next time.

Not offered: client certificates, direct TLS (PostgreSQL 17's
`sslnegotiation=direct`; servers that offer it also answer `SSLRequest`),
and `SCRAM-SHA-256-PLUS`, below.

## Authentication

`scram-sha-256` is the default on PostgreSQL 14 and later, and it is what this
speaks — a stock server needs nothing done to it first.

The password is never transmitted. The client proves it knows one by signing a
challenge built from both sides' nonces, so a recording of one exchange cannot
be replayed into another. **The server is made to prove itself too**: its
`ServerSignature` is checked rather than accepted, because a client that skips
that has proved itself to a peer it never made prove anything back.

A server that asks for a cleartext password gets one. Over TLS or to a
loopback address that is reasonable; to a remote host with `Tls::Off` it
crosses the network readable.

`SCRAM-SHA-256-PLUS` is deliberately **not** offered. The channel-binding
variant exists so that a client refuses to authenticate through a proxy it
cannot see, and advertising it without binding to the channel throws that
away. Binding needs a hash of the server's certificate from the TLS session,
which `std::net::tls` does not hand out.

## Prepared statements

Each connection parses a statement once and reuses the parse by name. The
first time a connection meets a statement it sends Parse, Bind, Describe,
Execute and Sync, and keeps the name and the columns the server described.
After that, running the same SQL sends only Bind, Execute and Sync. Round
trips are the same either way: one write, one read.

- **A refusal forgets the statement.** If the server refuses a prepared
  statement, the connection drops it and parses it again on the next call.
  This covers a statement the server has dropped (`DEALLOCATE`,
  `DISCARD ALL`), and a table altered so that the statement's result type
  changed. The call that meets the change still fails, as it does in pgx.
- **At most 512 per connection.** One more closes the statement used longest
  ago, on the server as well, so a program that builds its SQL out of values
  cannot fill the server's memory with plans.
- **Not behind a transaction-mode pooler.** A pooler that hands each
  transaction a different server connection (PgBouncer's transaction mode)
  does not carry the names across, so use session mode, as with pgx.

## Many lookups in one exchange

`db.query_each(sql, sets)` runs one statement once per set of values and
answers what `db.query` once per set would, in order. This handler pipelines
it: every set goes to the server in one write, as Bind, Execute and Sync,
and the replies are read in order. Twenty lookups cost one round trip
instead of twenty.

```khora
import std::core::{List, Result};
import std::db::{Cell, Db, DbError, Row};

fn users(ids: List<Int>) -> List<Result<List<Row>, DbError>> with { db: Db } {
  db.query_each(
    "select id, name from users where id = $1",
    List::map(ids, fn id => [Cell::Number(id)]),
  )
}
```

- **Each set is its own statement, with its own `Sync`.** Outside a
  transaction each runs in its own implicit transaction, so a set that fails
  fails alone and the sets after it still run. Inside a transaction a failed
  set aborts it, and the sets after it are refused, as separate `query`
  calls would be.
- **The first use of a statement on a connection prepares it** with the
  first set, the ordinary way, and pipelines the rest behind it.
- **A batch that is refused throughout is asked again.** A statement the
  server dropped refuses every set that names it; the sets after the first
  refusal are then run again after a fresh parse, which is what separate
  calls would have done.
- **A borrower canceled while its batch's replies are arriving** costs the
  pool that connection. The connection knows how many replies are still owed,
  and one that is owed any is closed rather than lent, so the next borrower
  never receives them.

## What it does not do yet

Named here because a driver's gaps decide whether it fits a service:

- **MD5 authentication.** Refused by name rather than hung. `ring` does not
  carry MD5, deliberately.
- **Client certificates and `SCRAM-SHA-256-PLUS`.** A server that requires
  either refuses this driver.
- **Binary result format, `COPY`, notifications, cursors.**

## Status

Versioned with the compiler for convenience, not as a promise — see
[Packages](/docs/packages/) on what the compatibility statement does and does
not cover. It is tested against a real PostgreSQL 17 in the repository's own
suite, over TLS and without it, and the SCRAM implementation is checked
against the RFC 7677 worked example as well as against a live server.
