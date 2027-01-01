# postgres

A PostgreSQL driver for Khora, written in Khora. No C client, no `libpq` — the
wire protocol, spoken directly over `std::net::socket`.

## Installing

Use a release tag that matches your toolchain. After stable 0.5.0 is published:

```
khora install https://github.com/codyspate/khoralang --subdir packages/postgres --rev v0.5.0
```

For a published 0.5.0 release candidate, pin your toolchain to `0.5.0-rc.6`
and use `--rev v0.5.0-rc.6` instead. Neither new tag is available before its
release is published; keep `v0.4.0` for a 0.4.0 toolchain. Do not use moving
`main` as the revision for a version-matched release trial.

`--subdir` because a git URL names a *repository*, and this package lives
inside one that is mostly a compiler. The stable command writes the entry,
so `khora.toml` ends up with:

```toml
[dependencies]
postgres = { git = "https://github.com/codyspate/khoralang", rev = "v0.5.0", subdir = "packages/postgres" }
```

## Using it as a `Db` capability

Application code should normally depend on `std::db::Db`, not on a PostgreSQL
connection value. The pool owns the concrete connections and `with_db` installs
a leased connection as the `db: Db` capability for the callback:

```khora
import std::clock::{Clock};
import std::core::{Fibers, List, Result, print};
import std::crypto::{SecureRandom};
import std::db::{Cell, Db, DbError, transaction};
import std::random::{Random};
import postgres::db::{Settings};
import postgres::pool::{close, open, with_db};

fn insert_person(name: String) -> Result<Int, DbError>
  with { db: Db }
{
  db.execute(
    "insert into people (name) values ($1)",
    List::Cons(Cell::Text(name), List::Nil),
  )
}

fn store_person(name: String) -> Result<Int, DbError>
  with { db: Db }
{
  transaction(fn () => insert_person(name))
}

fn main() -> Int {
  let settings: Settings = {
    host: "127.0.0.1",
    port: 5432,
    user: "user",
    database: "database",
    secret: "secret",
  };

  // What the pool's fibers use for as long as the pool lives: the clock for
  // the reconnect schedule, the network to dial, randomness for the
  // schedule's jitter, and a secure source for each connection's SCRAM nonce.
  with { clock: Clock::real(), net: Net::real(), nonces: SecureRandom::real(), random: Random::real() } {
    let crew = Fibers::open();
    let pool = open(crew, settings, 4);

    let result = with_db(pool, fn () => store_person("Ada"));
    match result {
      Result::Err(_) => print("the pool is closed"),
      Result::Ok(inner) => match inner {
        Result::Err(why) => print("insert failed: ${why}"),
        Result::Ok(_) => print("stored"),
      },
    };

    close(pool);
  };
  0
}
```

The application functions have no `db: Db` parameter. Their external authority
is part of their type via `with { db: Db }`. `with_db` is the composition
boundary that satisfies that requirement for the duration of a connection
lease.

**The pool takes its clock, its network and its randomness from the program.**
`open`, `open_with` and `open_tls` require `clock: Clock`, `net: Net`,
`random: Random` and `nonces: SecureRandom`, and `close` requires `clock: Clock`,
so a function that opens a pool says so in its signature. A library cannot make
these for itself: only a program's `main` and the other places it starts may call
`Clock::real()` and the other constructors of real capabilities. A query needs
none of them: its function says `db: Db`, and the connection behind the `Db` keeps
the `Net` it was opened with.

**A lease hands you the connection itself.** Your fiber writes the socket and
reads the reply; no other fiber sits between you and the server. The `db` a
lease installs therefore stays on the fiber that took the lease: a fiber you
spawn inside the body cannot use it, and the compiler says so. If that fiber
needs the database, it takes a lease of its own with `with_db`.

**The two `Result`s answer different questions.** The outer one is whether a
lease was obtained. It is `Err` when the pool has been closed, and when no
connection is live or reconnecting: then it is `Disconnected` with the reason
the last connection attempt failed ("could not reach 127.0.0.1:5433"), and
that is the arm to log. The inner one is the statement's own answer; a
connection lost in the middle of a lease answers its remaining statements
`Disconnected` there, and is reconnected once the lease ends.

A connection is checked before every lease: one the server has closed while
it sat idle, or one left inside a transaction, is reconnected instead of
lent. A pool reconnects the connections it loses, with backoff, and shrinks
while it cannot: `open_with` takes the schedule, and `health` counts the
connections that are live, reconnecting and down, and says why the last
attempt failed. The [package page](https://khoralang.com/docs/v0.5/packages/postgres/)
has the numbers and the limits.

**A `timeout` around the work returns at its deadline**, whether or not the
server has answered. The statement is stopped with PostgreSQL's
`CancelRequest`, and its connection is closed and replaced. `None` around a
`transaction` means the outcome is not known. To be told, set `statement` in
the `Reconnect` that `open_with` takes: a limit in milliseconds on each
statement, counted by the client. There is none by default.

**A refusal carries its SQLSTATE**: `DbError::Rejected(why, code)`, and
`DbError::RolledBack(cause)` keeps the error that ended the transaction.
`why.code()` finds the code in either.

**A lost connection says whether the work may have been done**:
`DbError::Disconnected` means that it was not, and `DbError::OutcomeUnknown` that a
`COMMIT`, or a statement outside a transaction, was sent and never answered.

**The pool logs an outage once when it begins and once when it is over**, on
standard error as JSON, with the reason and never the password. A whole
connection string put in `host`, `user` or `database` by mistake is not repeated
in the log or in an error.

**A program with a `[permissions]` table** grants the server under `network`
(`network = ["db.example.com:5432"]`), and under `default = "deny"` lists the
package too: `extern = ["postgres"]`.

A `transaction` inside another on the same lease is a savepoint on that
connection, named `khora_sp_<depth>`: released when the inner body answers
`Ok`, rolled back to when it does not. The depth is kept per connection. A
`COMMIT` the server answers with a `ROLLBACK` tag, because a statement in the
transaction failed, is reported as `RolledBack`, and so is an inner body whose
`RELEASE` the server refuses for the same reason.

## Using a connection directly

The lower-level connection API is available when writing database
infrastructure or when the portable `Db` contract is not enough:

<!-- unchecked: needs the postgres package -->
```khora
import std::core::{List, Result, print};
import std::crypto::{SecureRandom};
import std::db::{Cell, Row};
import std::net::{Net};
import postgres::conn::{Answer, Connection, PgError, ask, close, open};

fn main() -> Int {
  // `open` takes the network and the source of its SCRAM nonce from the caller.
  match with { net: Net::real(), nonces: SecureRandom::real() } { open("127.0.0.1", 5432, "user", "database", "secret") } {
    Result::Err(_) => 1,
    Result::Ok(c) => {
      let values = List::Cons(Cell::Number(42), List::Nil);
      match ask(c, "select name from people where id = $1", values) {
        Result::Ok(answer) => print(answer.tag),
        Result::Err(why) => match why {
          // The second field is the SQLSTATE, `None` from the driver itself.
          PgError::Refused(m, _) => print("refused: " + m),
          PgError::Unreachable(m) => print("unreachable: " + m),
          PgError::Closed(m) => print("closed: " + m),
          // Sent, and the answer never came: it may have been done.
          PgError::Unanswered(m) => print("unanswered: " + m),
          PgError::Unsupported(m) => print("unsupported: " + m),
        },
      };
      close(c);
      0
    },
  }
}
```

The type `open` returns is **`Connection`**, and it is the name a parameter
has to be written with — a signature guessed from the module name
(`postgres::conn::Conn`) does not resolve, and the diagnostic for it names the
import rather than the type. Anything taking a connection is written:

<!-- unchecked: needs the postgres package -->
```khora
fn one_row(c: Connection, sql: String) -> Result<Answer, PgError> {
  ask(c, sql, List::Nil)
}
```

`ask` and `run` answer with an **`Answer`**, which carries three fields:
`columns` (a `List<Column>`, each a `name` and an `oid`), `rows` (a
`List<Row>` — this is where the data is), and `tag`, the server's completion
line, `SELECT 3` or `INSERT 0 1`. The example above prints `tag` because it is
the shortest thing to print, not because it is where the answer is.

## `ask` or `run`

There are two, and it is not a preference.

**`ask(c, sql, values)`** takes parameters as `$1`, `$2`, numbered from one,
and sends them as values. Use it for anything with a parameter in it. The
values travel in their own protocol message with their own lengths, so a value
containing a quote, a semicolon or `--` is a value containing those characters
and never a second statement.

**`run(c, sql)`** takes one string and nothing else. Use it for statements with
no parameters — schema, `BEGIN`, a fixed query. It is the only one that can
carry several statements separated by semicolons, which is exactly why it must
never be handed anything a user typed.

Interpolating a value into `run` is the oldest hole there is. The only defense
a library can offer is to make the safe call the shorter one, and it is.

**`ask` prepares each statement once per connection.** The first call with a
given SQL string parses it under a name (`khora_1`, `khora_2`, ...) and keeps
the columns the server describes; every later call with the same string sends
only Bind, Execute and Sync. A refusal forgets the statement and the next call
parses it again, so a `DISCARD ALL` or an `ALTER TABLE` that changes a
statement's result type costs the one call that meets it. A connection keeps
at most 512 statements and closes the one used longest ago to make room. The
names do not survive a pooler in transaction mode (PgBouncer's), so run such a
pooler in session mode. `run` prepares nothing.

**`ask_many(c, sql, sets)`** is `ask` once per set, pipelined: every set's
Bind, Execute and Sync in one write, then the replies in order, with the
answers the calls one at a time would give. Each set has its own `Sync`, so
each runs in its own implicit transaction and fails alone. Through `Db` it is
`db.query_each(sql, sets)`.

## What arrives

Every value comes back as text and becomes a `std::db::Cell`:

| PostgreSQL | `Cell` |
| --- | --- |
| `int2`, `int4`, `int8` | `Number` |
| `numeric` | `Money` |
| `bool` | `Flag` |
| NULL | `Null` |
| everything else | `Text` |

A `numeric` too wide for a `Decimal` stays `Text`, with the server's own
digits, rather than becoming a wrong number or a lost value. `float4` and
`float8` are `Text` too: a value that went through a binary float has already
lost precision.

Going the other way, `ask` accepts all five `Cell` kinds including `Money`.

## TLS

A connection to any host but this machine is encrypted and verified unless
you say otherwise. The driver sends PostgreSQL's `SSLRequest`, and when the
server agrees it runs a TLS handshake on the same connection before the
startup message, so the user name, the password exchange and every row go
over TLS.

| How you open it | Secured as |
| --- | --- |
| `open`, `open_within`, `pool::open`, `pool::open_with`, `db::serve` | `Tls::for_host(host)` |
| `open_tls`, `pool::open_tls`, `db::serve_tls` | the `Tls` you pass |

`Tls` has two cases:

- **`Tls::Verify(roots)`**: TLS or no connection. The server's certificate
  must chain to a root the machine trusts or to one in `roots`, and must name
  the host you connected to. `roots` is PEM text; `""` means the machine's
  store alone.
- **`Tls::Off`**: plain TCP, and no `SSLRequest`.

**The default** (`Tls::for_host`) is `Off` for a loopback host and
`Verify("")` for every other host. Loopback means `localhost` (or
`localhost.`), an IPv4 address written as four decimal octets starting
`127`, or `::1` in any spelling (bracketed, written out, or as
`::ffff:127.x.y.z`). The host is parsed, not prefix-matched: `127.0.0.1.nip.io`
is a public name and gets TLS, and so does anything a resolver might read
differently from how it looks, such as `127.1`. Local development servers
rarely have certificates, and traffic to them does not cross a network. A
remote server reached in plain text needs `Tls::Off` said in so many words;
without it, a server that does not offer TLS is refused.

### Settings from a provider: `sslmode` and `sslrootcert`

`Tls::sslmode(mode, rootcert)` takes libpq's names, so the values a
provider's connection string gives can be used as they are:

| `sslmode` | Here | In libpq |
| --- | --- | --- |
| `disable` | `Off` | the same |
| `allow`, `prefer` | `Verify(rootcert)` | try TLS, carry on in the clear if the server says no |
| `require` | `Verify(rootcert)` | TLS, but no certificate check |
| `verify-ca` | `Verify(rootcert)` | checks the chain, not the host name |
| `verify-full` | `Verify(rootcert)` | the same |

**Every mode that asks for TLS checks the certificate and the host name.**
`std::net::tls` has no way to turn verification off, so `require` and
`verify-ca` check more here than they do in libpq, never less. `prefer` and
`allow` do not fall back to cleartext: a server that answers `SSLRequest`
with no is refused, because a fallback lets anybody on the network path turn
TLS off by answering no on the server's behalf.

`rootcert` is the **text** of the `sslrootcert` file, not its path. A driver
that read files would need `FsRead` in every caller's capability row, so the
caller reads it:

```khora
import std::clock::{Clock};
import std::core::{Fibers};
import std::crypto::{SecureRandom};
import std::fs::{FsRead, IoError, read_text};
import std::random::{Random};
import postgres::conn::{Tls};
import postgres::db::{Settings};
import postgres::pool::{Pool, Reconnect, open_tls};

fn managed(crew: Fibers, settings: Settings) -> Pool
  with { reads: FsRead, clock: Clock, random: Random, nonces: SecureRandom }
  raises IoError
{
  // RDS: https://truststore.pki.rds.amazonaws.com/global/global-bundle.pem
  let bundle = read_text("global-bundle.pem")!;
  open_tls(crew, settings, Tls::Verify(bundle), 8, Reconnect::default())
}
```

- **Amazon RDS and Aurora**: `sslmode=verify-full` with RDS's global CA
  bundle as `sslrootcert`, and the instance's endpoint name as `host`.
- **Google Cloud SQL**: it depends on the instance's server CA mode. With
  the **shared CA** or a **customer-managed CA**, pass the server CA as
  `sslrootcert` and connect by the instance's DNS name (`dnsNames` in
  `gcloud sql instances describe`), which must resolve. With the
  **per-instance CA**, the certificate names no host reachable over a public
  IP (only Private Service Connect instances get a DNS name), and this
  driver always checks the name, so it cannot connect directly: switch the
  instance to a shared or customer-managed CA, or connect through the Cloud
  SQL Auth Proxy on `127.0.0.1`, which does the TLS itself.
- **Neon and Azure Database for PostgreSQL**: their certificates are signed
  by public authorities, so `Tls::Verify("")` (`sslmode=verify-full`,
  `sslrootcert=system`) is enough on a machine with an ordinary trust store.
  Azure's chain to DigiCert Global Root G2 or Microsoft RSA Root CA 2017;
  Microsoft is moving servers off DigiCert Global Root G1 (CA) in 2026, so a
  machine whose store has only G1 needs G2 added.
- **Supabase**: download `prod-supabase.cer` from the project's Database
  Settings and pass its contents as `sslrootcert`. It must be PEM text
  (`-----BEGIN CERTIFICATE-----`); a DER file is converted with
  `openssl x509 -inform der -in prod-supabase.cer -out prod-supabase.pem`.
- **Any other provider**: if it hands out a CA certificate to download, pass
  its PEM text as `sslrootcert`; if not, its certificate is publicly signed
  and `Tls::Verify("")` is the setting.

Each refusal says which it was: the server answered no (and the message
names `open_tls(.., Tls::Off, ..)` for a server on a network you trust), the
certificate is not signed by a trusted authority, the certificate does not
name the host, or the handshake broke off or ran out of time. All are
`PgError::Refused` or `Closed`; through a pool they are `Disconnected` with
the same reason. The first three are the same on every attempt, so a pool
answers its callers with them at once instead of retrying on its fast
schedule. A `rootcert` that is not PEM, such as a path, is `Unsupported`,
saying to pass the file's contents.

Direct TLS (PostgreSQL 17's `sslnegotiation=direct`) is not spoken; every
server that offers it also answers `SSLRequest`.

## What it does not do yet

- **MD5 authentication.** The runtime exposes SHA-256, HMAC and PBKDF2 — what
  SCRAM needs — and deliberately not MD5, which `ring` does not carry because
  nothing new should be using it. A server set to `md5` is refused *by name*
  rather than hung. SCRAM-SHA-256 is the default on PostgreSQL 14 and later and
  works.
- **`SCRAM-SHA-256-PLUS`.** The channel-binding variant, deliberately not
  offered rather than claimed and faked: its whole purpose is that a client
  refuses to authenticate through a proxy it cannot see, and a client that
  advertises it without binding to the channel has thrown that away. Binding
  needs a hash of the server's certificate from the TLS layer, which
  `std::net::tls` does not hand out.
- **Client certificates**, which `std::net::tls` does not offer.
- **Binary result format**, **`COPY`**, **notifications**, **cursors**.

## Authentication

`scram-sha-256` is what a stock PostgreSQL asks for and what this speaks. The
password is never transmitted: the client proves it knows one by signing a
challenge built from both sides' nonces, so a recording of one exchange cannot
be replayed into another.

**The server is made to prove itself too.** Its `ServerSignature` is checked
rather than accepted, so a peer that never held the password cannot conclude
the handshake — a client that skips that check has authenticated itself to a
stranger. A mismatch closes the connection with a message saying so.

## Testing

The protocol layer is pure bytes and tested without a server:

```
khora test packages/postgres
```

The driver is tested against a real one, which is skipped unless asked for:

```
KHORA_POSTGRES=1 cargo test -p khora-codegen-llvm --features llvm --test suite -- postgres::
```

`docker-compose.yml` brings a server up on **5433**, deliberately not 5432, so
a database somebody already runs cannot be used by accident.

The TLS tests need a second server that admits only `hostssl` connections,
with a certificate for `localhost` (and not for `127.0.0.1`) and user,
password and database `khora`; they also use the plain one on 5433 as a
server that refuses TLS. Name its port and CA:

```
KHORA_POSTGRES=1 KHORA_POSTGRES_TLS=<port>:<path to its CA .pem> \
  cargo test -p khora-codegen-llvm --features llvm --test suite -- postgres::
```
