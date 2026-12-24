# Permissions

The decision for D4: what in `[permissions]` is actually enforced, and when.

> **The manifest decides what capabilities a program may hold. The capability
> decides what may be done with it.** The first is compile-time and total. The
> second is run-time, written in Khora, and enforced at the point of use.

**The compile-time half is built, narrowly**; "What is enforced at compile
time", below, says how narrowly and why.

**It is not a sandbox, and should not be described as one.** The run-time
checks are made by the program itself, and an `extern fn`'s caller needs
`foreign: Foreign`, which says that C is reached and not what the C does. The
`extern` key is the allow-list on which *packages* may declare
one ("The hole this closes, as of 10.2", below), and `khora.lock` records each
dependency's `extern` declarations as part of its reach, refusing growth until
`khora approve`. What an allowed foreign function does is still unchecked, so
the manifest is an honest account of what a program's code can reach, not a
defense against a dependency the root has let declare one. This is repeated
here because a reader should not have to reach the end to find out.

## Why the line falls there

`project.md` §4.1 says "OS-level capability limits enforced at compile time"
and gives:

```toml
[permissions]
network = ["allow-net=0.0.0.0:8080", "allow-net=db.internal:5432"]
```

Two different claims are tangled together in that line, and only one of them is
decidable.

**Which capabilities exist** is a question about types. Khora already answers
it: a function that touches the network says `with { net: Net }`, its callers
say so too, and the chain ends at the `main` that constructs one. Whole-program
monomorphization already computes every requirement row in the program, so
"does this program need `Net` anywhere" is a scan of something the compiler has
in its hand. It is decidable, total, and — because it follows types rather than
call sites — it holds **transitively through dependencies**.

**Which host it may connect to** is a question about values. `connect("db:5432")`
is checkable; `connect(config.host)` is not, and never will be. Any answer that
claims otherwise is claiming to solve halting.

Pretending both are compile-time gets the worst of it: a guarantee that
evaporates behind one `let`, and two enforcement mechanisms to keep in step. So
they are separated, and each is put where it can actually be kept.

## What is enforced at compile time

**Built, narrowly: a capability the manifest denies outright.** In the
package being built, making a real capability whose kind the manifest grants
nothing at all is a check error -- `default = "deny"` with the key left out,
or the key written empty (`network = []`, a `[permissions.fs]` with no
`read`). Every operation of such a handler is refused at run time, so the
capability can do nothing at all. **What refusing it early costs:** a program
that catches the denial and falls back (`read_text(path)! catch {
IoError::Denied(_) => default }`) ran, always taking the fallback, and is
refused; by decision it stays refused, since the fallback is the only path
it could ever take. Its author removes the construction that can do nothing,
or grants the kind. The capability's entry in
`khora_types::CONSTRUCTORS` names the grant it needs:

| Constructor | Grant |
| --- | --- |
| `FsRead::real` | `fs.read` |
| `FsWrite::real` | `fs.write` |
| `HttpClient::real`, `within`, `bounded`, `bounded_within` | `network` |
| `Process::real` | `process` |

The error names the capability, the manifest's line (the key, the
`[permissions.fs]` header, or `default`; the root's `[workspace.permissions]`
for an inherited table), and the line that would grant it. The manifest's
half is `Manifest::outright_denials` in `khora-manifest`, which reads empty
the way `granted_source` writes the run-time grants; the driver declares the
answer to the checker as `khora_db::ManifestDenials`, by package, and
`denied_capability_errors` in `crates/khora-types/src/forging.rs` refuses.
`khora check`, every command that builds, and the language server declare
it. `crates/khora-cli/tests/denied_outright.rs` holds the behavior.

**What it leaves to run time, and why:**

- **A grant with any entry.** Whether `config.host` or a path built at run
  time is inside it is a question about values.
- **`env`, by decision.** `Env::arguments` reads the command line with no
  grant, so `Env::real()` under `env = []` is a working program as long as it
  only reads its arguments -- `examples/khq` is one. Refusing it would make the
  strict posture grant a variable the program never reads. A variable read
  through it under no `env` grant stays a run-time `EnvError::Denied`.
  Gating `env` at compile time would need the arguments separated from `Env`
  first. `a_real_env_under_deny_builds_and_reads_its_arguments` holds this.
- **`listen` and the raw sockets, by decision.** `listen_on`,
  `Router::listen*`, `std::net::socket::connect_to` and
  `std::net::tls::connect` need `net: Net` and are not themselves capability
  constructors; gating a call is a wider rule than the one decided, and a
  call outside the `listen` or `network` grant is refused when it runs.
- **The plugin target** (`--plugin`, `KHORA_TARGET=plugin`), where
  `FsRead::real()` asks the host, which grants from its own table; the
  plugin's manifest refuses nothing at run time there either. A plain
  `khora check` of a plugin package checks it as a native program, and does
  refuse.
- **A capability no key governs**: `Clock`, `Random`, `SecureRandom`, `Stdin`,
  `PluginHost`, and `Foreign`, whose declarations `extern` governs instead.
- **`Net::real`**, which two keys govern. Refusing it when both are empty is
  possible and not built: the constructor table names one grant.

A test block is not exempt: it runs under the same grants. Each package of a
workspace answers to its own manifest.

**The wider rule D4 decided is not built**: "a program may not require a
capability the manifest does not grant", checked against every requirement
row in the program. What is built refuses making a capability, not requiring
one; a library function that takes `reads: FsRead` is not refused, and
neither is a program that makes a real capability under a narrowed grant.
The rest of this section is the decision as it was written.

The decided rule: a program may not require a capability the manifest does not grant. The error
would name the capability, the function that needed it, and what to add:

```
error: this program needs the `fs` capability, which khora.toml does not grant
  --> src/main.kh:12:3
   |
12 |   with { fs: Fs::real() } {
   |          ^^
   = add `fs = ["*"]` under [permissions], or narrow it to the paths you need
```

The mapping from a manifest key to a capability type is a short, fixed table —
short because the manifest names *kinds of access to the outside world*, and
there are not many:

| Manifest key | Capability type | State |
| --- | --- | --- |
| `fs` | `std::fs::FsRead`, `std::fs::FsWrite` | **enforced** |
| `network` | `std::net::HttpClient`; `std::net::socket::connect_to`/`connect_by` and `std::net::tls::connect`/`connect_by` check the same grant before dialing | **enforced** (outbound) |
| `listen` | `std::net::socket::listen_on`, and every `Router::listen*` and `Router::bound` through it; checked against the address as bound (`127.0.0.1:8080`, `[::1]:8080`, `0.0.0.0:8080`) before anything is bound. Entries are ports, ranges, `0` or `*`, alone or after an address (`127.0.0.1:8080`, `[::1]:*`); an entry with no address covers every address, and a wildcard bind needs a wildcard or bare-port grant | **enforced** (inbound) |
| `env` | `std::env::Env` | **enforced** |
| `process` | `std::process::Process`; matched by program name with `granted_name`, `*` spanning everything | **enforced** |
| `extern` | — | **enforced**, at build time |

**`clock` is not a key.** This table listed it, and `process`, for a long
time before the manifest had either. `process` has since become a key, with
the shape this section expected, `granted_name` over command names, and a
`[workspace.policy]` caps it as it caps the others. `clock` has none: a grant
is a list of things, and there is nothing to list about knowing the time --
it would be a boolean, which is a different feature than the rest of this
table.

**`fs` maps to two types, and the pair is the point.** `[permissions.fs]`
already had `read` and `write` as separate grants, and a single `Fs`
capability made the finer half unexpressible: a package allowed only to read
still handed every function it called the authority to delete. The manifest
key stays one, because "reaching the file system" is one kind of access to the
outside world; which half a given function needs is a question its signature
answers.

A capability the table does not mention — one an application defines for
itself, like `Ledger` — is not governed by the manifest at all. It is not
access to the outside world; it is a seam the program chose to have, and
nothing outside the program has an opinion about it.

## What is enforced at run time

**Built, for `fs`.** The grants for a category are handed to that capability's
real implementation, which checks them where the access happens:

```khora
with { reads: FsRead::real(), writes: FsWrite::real() } { .. }
```

The manifest's paths are compiled into the program as data, and a path outside
them is refused, raising `IoError` like any other failure. It is ordinary Khora
in a module you can read, not a second enforcement engine hidden in the
compiler.

### How the paths get there

`khora build` writes `std::permissions::grants` — a module with two functions
returning `List<String>` — from `[permissions.fs]`, replacing the copy in
`std/grants.kh`. That checked-in copy grants `**`, which is what a program with
no `[permissions]` table compiles with, so **the default lives in a file
somebody can read** rather than in a branch of the compiler.

A whole file is replaced rather than a function body edited, because the
matcher beside it is real code and a compiler that rewrites part of a source
file it does not otherwise understand breaks the next time somebody reformats
it.

`std::permissions::granted` is the matcher, in Khora. It answers the same
question as `granted_path` in `khora-manifest`, which is what the compiler uses
to check a manifest against `[workspace.policy]` — so the two have to agree,
and both are tested against the same table of cases. Where they disagreed, the
compiler's reading won: `data/**` covers what is inside `data` and not `data`
itself, which is what the same pattern means in `.gitignore`.

### `IoError::Denied`

A refusal is its own case, not `Failed`. The two want different things from
whoever reads the message: `Failed` is a disk, a permission bit, a name that
was there a moment ago, and `Denied` is `khora.toml` — the fix is a line in a
file the reader owns. Folding them together would send somebody to look at
their file system for a decision their own manifest made.

### What is not checked

**A test double is not subject to the manifest**, and should not be: the grant
is about what the program may do to the machine it runs on, and a double
touches no machine. The check lives inside `FsRead::real` and `FsWrite::real`
rather than in their callers, which is what makes that true without anybody
having to remember it.

`rename` is checked at **both** ends. Checking only the source would let a
granted directory be emptied into an ungranted one, which is the whole of what
the grant was meant to stop.

`env` follows the same shape, and settling it took a signature change.
`Env::variable` returned `Option<String>` and had no error channel, so a denial
had nowhere to go that was not `None` -- which means "not set", the exact
conflation `IoError::Denied` exists to avoid. So `variable` and `variable_or`
now `raises EnvError`, whose one case is `Denied(name)`. The cost is a `!` on
every read of the environment; the alternative was a program told its
`DATABASE_URL` is unset while the manifest is what actually refused it.

The match is `granted_name` rather than `granted_path`: a variable name has no
separators, so `DB_*` is one wildcard against one string and `**` would mean
nothing.

`network` is checked in `perform`, **after the URL is parsed and before
anything is dialed**. After, because the host is not known until then and a
grant is about the host rather than about the text somebody wrote; before,
because the point of the grant is that no connection is attempted -- a refusal
that has already resolved a name and opened a socket has already told the
network what this program wanted. The refusal is `CallError::Denied`, its own
case rather than `Unreachable`, because the two send a reader to different
places: one is DNS or a firewall or a service that is down, the other is a line
in `khora.toml`.

The pattern is matched against `host:port`, with the port always spelled out
even where it is the scheme's default -- so a grant of `example.com:443`
matches a URL written without one. `granted_host` splits the port off before
matching so that a grant with no port covers every port, which is what
`example.com` visibly says.

This is Deno's model, and it is Deno's model for the same reason: the check has
to be where the value is.

The same check, against the same `host:port`, guards every other way `std`
dials out: `std::net::socket::connect_to` and `connect_by`, which raise
`SocketError::Denied`, and `std::net::tls::connect` and `connect_by`, which raise
`TlsError::Denied`. Until those three were covered, a program under
`default = "deny"` could reach any host with a raw socket.

## Wildcards, and no barrier to entry

**A missing `[permissions]` table grants everything.** A program that has never
heard of permissions compiles and runs. This is opt-in tightening, not a tax on
starting — the same bargain Rust makes with `unsafe`, which is allowed until
you write `#![forbid(unsafe_code)]`.

**Each category is independent.** Mentioning `network` says nothing about `fs`;
an unmentioned category is unrestricted. This is held in one place --
`granted_source` in `khora-cli` writes `**` or `*` for every category the
manifest did not narrow, so the generated `std::permissions::grants` is
identical to the checked-in default for those, and there is no second rule
anywhere about what silence means. A rule that silently locked down
everything the moment you named one thing would punish the first step towards
being careful, which is exactly the wrong incentive.

**`"*"` is how you say "yes, all of it" out loud** — worth writing when you want
the reader of the manifest to know the question was asked and answered.

### Three matchers, not one

A path and a hostname do not have the same structure, and one rule bent to
cover both is surprising in whichever direction it was bent. So there are
three, and each is the reading that costs a newcomer least.

**Paths.** `*` matches within one segment; `**` crosses them. The `.gitignore`
dialect everyone already has in their fingers. Separators are normalized, so a
grant written with `/` covers a Windows path and nobody writes the manifest
twice.

**Hosts.** `*` **spans dots**, so `*.internal` covers `db.eu.internal` and not
only `db.internal`. That is what a Content-Security-Policy origin means by it;
the one-label reading belongs to TLS certificates, and surprising somebody into
a *denied connection* is a worse failure than covering a subdomain they did not
think to enumerate. **A grant with no port covers every port** —
`api.example.com` grants the host, the same thing `--allow-net=example.com`
does in Deno — and `*` alone therefore covers everything.

**Names**, for environment variables. `*` matches any run: a variable name has
no structure to respect, and `DB_*` is the shape nearly every grant takes.

```toml
[permissions]
# Any host. The capability is still required in every signature that uses it —
# this only says the manifest is not narrowing it further.
network = ["*"]

# Or narrow it: an exact origin, any subdomain on one port, any port on one
# host, and a host at any port.
network = ["api.example.com:443", "*.internal:5432", "localhost:*", "cdn.example.com"]

# Environment variables by prefix.
env = ["DB_*", "PORT"]

# Paths, split by what is being done to them, because read and write are not
# the same grant.
[permissions.fs]
read = ["/etc/myapp/**", "./data/*.json"]
write = ["./tmp/**"]
```

For the strict posture, one line flips the default:

```toml
[permissions]
default = "deny"
network = ["api.example.com:443"]
```

Now an unmentioned category grants nothing, and adding a capability is a
deliberate edit. That is the setting a security-conscious team turns on once,
in CI, and forgets — and it is *their* choice rather than everyone's.

### A departure from `project.md`

The spec writes grants as `"allow-net=db.internal:5432"`. That is a Deno
*command-line flag* transcribed into TOML, where the `allow-` prefix and the
`=` are doing work a table already does. `network = ["db.internal:5432"]` says
the same thing, and `[permissions.fs] read = [..] write = [..]` says a thing
the flag form could only say by encoding a second key inside a string.

`project.md`'s claim that the limits are "enforced at compile time" is also
narrowed here, to the half that can be. That is the whole of D4.

## The hole this closes, as of 10.2

None of it is worth much while a dependency can write:

```khora
extern fn fopen(path: Ptr, mode: Ptr) -> Ptr;
```

A foreign declaration's effect row is a promise the compiler takes on trust
(`ffi.md` §3). A package that simply declines to make the promise reaches the
operating system with nothing in its signature and nothing in yours.

The answer is an allow-list on `extern` itself:

```toml
[permissions]
extern = ["std"]
```

Only listed packages may declare a foreign function. Then nothing reaches
outside Khora except through the standard library, whose functions all carry
capability rows, and the compile-time gate above becomes a real guarantee
rather than a convention.

**It is implemented.** It could not be until 10.2, because it is a rule about
*which package* a declaration is in and there were no packages — one source
root and no package identity. There are packages now, so:

- `Permissions::may_declare_extern` answers the question, and `std` always may.
  That is the design rather than an exception to it: the point of the list is
  that everything reaching outside Khora goes through functions whose
  signatures carry capability rows, and those live in `std`. A `std` that could
  not declare `fopen` could not offer `Fs`.
- The check runs in `khora-cli` after resolution, because package identity
  exists in the resolver and nowhere else — the type checker sees a flat set of
  files. It reads the declarations out of the syntax tree rather than
  type-checking a package the build may be about to refuse.
- An absent key answers with `default`, like every other key in this table:
  with no `default` or `default = "allow"` every package may, and under
  `default = "deny"` only `std` may. Every file the build can compile is
  scanned -- the package's tree, its `src/bin` programs, and a file named on
  the command line. `extern = []` says the strict answer outright.
- **Only imports count in the package being built.** A `pub extern fn` with
  a body is a Khora function published under a C name -- a plugin's entry
  point, a `--lib` export -- held to its own signature, and it reaches
  nothing; counted, a plugin under `default = "deny"` had to write
  `extern = ["self"]`, which also let it bind a foreign function. **A
  dependency's definitions still count.** Outside a plugin a definition is
  global in the executable and takes the place of the C library's function of
  that name for every caller, the runtime included: a dependency defining
  `pub extern fn write(..) { n }` silenced a program's output, which a
  dependency the program does not trust with `extern` should not be able to
  do. `crates/khora-cli/tests/plugins.rs` holds both sides.

The refusal names the function, the file and the package, and prints the line
to add — because the alternative is somebody guessing at TOML.

`crates/khora-cli/tests/permissions.rs` holds it, including the two cases that
say the hole is no *wider* than documented: `std` is never refused, and a
project that has never thought about this -- no table, or `default = "allow"`
-- is not punished for it.

Two smaller things are still not done:

- A dependency's own `[permissions]` becomes a **declaration** — what it says it
  needs — that the resolver can show you before you install it. The root
  package's manifest stays the only **grant**. What exists instead is read
  from the code rather than declared: `khora.lock` records each dependency's
  reach (capabilities, raw network imports, `listen`, `extern`, `export`), and
  `khora tree` prints it.
- Whether a dependency may be granted more than the root has is a question with
  an obvious answer (no) and no way to ask it today.

## Where it is enforced

`khora-manifest` parses the table above and answers both questions:
`Permissions::denies_outright` and `Manifest::outright_denials` for the
compile-time half (`crates/khora-manifest/tests/denials.rs`), and
`granted_path`, `granted_host`, `granted_name` for the run-time half. The
matching rules have tests; `crates/khora-manifest/tests/permissions.rs`.

The compiler reads the root manifest and compiles the grants into the
program; the real handlers of `FsRead`, `FsWrite`, `Env`, `Process` and
`HttpClient`, and `connect_to`, `connect_by`, `listen_on` and the TLS
connects, check them at the point of use. `crates/khora-cli/tests/permissions.rs`
and `crates/khora-codegen-llvm/tests/permissions.rs` hold the two halves.

## A workspace caps its members

Everything above is a package speaking for itself. In a monorepo the root can
speak for all of them, and that is a different table:

```toml
[workspace.policy]
network = ["ledger_service", "link_shortener", "risk_analyzer"]
listen = ["ledger_service", "link_shortener", "risk_analyzer"]
env = ["ledger_service", "link_shortener", "risk_analyzer"]
fs = ["link_shortener", "risk_analyzer"]
extern = []
```

**A cap, not a default.** `[workspace.permissions]` is a table a member opts
into with `workspace = true`; `[workspace.policy]` is one a member cannot opt
out of. A fourth example deciding to reach the network is a build failure
rather than something a reviewer has to notice:

```
khora: bench/floor/khora.toml: `permissions.network`: `floor` is not allowed
to grant `network`. The workspace at .../khora.toml caps it to
ledger_service, link_shortener, risk_analyzer. Add `floor` to
`[workspace.policy] network` if it should be, or drop the grant
```

Four decisions inside that, each of which could have gone the other way:

**It caps which member may ask, not what it may ask for.** `network =
["gateway"]` says only `gateway` may have a `[permissions] network` entry at
all; it says nothing about which hosts. Capping the *values* — "no member may
reach anything outside `*.internal`" — is a real feature and a different one:
it needs a rule for what "narrower" means for a glob, and getting that subtly
wrong produces a cap that looks enforced and is not.

**Names, not the directory paths `members` uses.** A path in a policy stops
matching the day somebody moves a directory, and stops matching *silently* —
which for a cap means it quietly stops capping. For the same reason, a name
matching no member is refused rather than ignored: a typo in a cap fails open,
so it has to be loud.

**An absent category caps nothing.** The same "tightening is opt-in" rule the
per-package table follows. `[]` is the interesting value: nobody at all, which
is what this repository says about `extern`.

**An empty grant is not a request.** `network = []` in a member is a package
that has thought about the network and decided on none, and refusing that would
refuse a manifest for being careful.

Enforced in `Manifest::parse_at`, which every command that reads a manifest off
disk goes through — a cap that held for `khora build` and not for `khora check`
would be a convention with extra steps. The one exception is
`Manifest::load_for_resolution`, which reads a *sibling* member because one
lockfile needs every member's `[dependencies]`; a member's standing under the
policy is not a fact about the lockfile, and reporting it there would report a
violation in one member while somebody was building another.

No other monorepo tool can do this, because no other language has the grants in
the manifest and enforced by the compiler. Roadmap 14.19.

## Not decided here

- **What a denied access does at run time.** `Fs::real()` raising `IoError` is
  the obvious answer for the file system and probably wrong for a clock. Each
  capability's real implementation decides, and each is a small enough question
  to answer when the capability is written.
- **Whether a policy can narrow values and not only askers.** The section
  above says why it does not today. A root that could say "any host under
  `*.internal`" and have members narrow further is the shape a platform team
  will eventually want, and it needs a definition of "narrower" that is
  checkable rather than plausible.
- **Whether the wider compile-time rule would be a hard error or a lint.**
  What is built is a hard error, because what it refuses can do nothing.
  `[lints] unused-capabilities` already exists in the manifest, so there is
  a precedent for the other shape, and the two could coexist: denied is an
  error, *unnecessary* is a lint.
