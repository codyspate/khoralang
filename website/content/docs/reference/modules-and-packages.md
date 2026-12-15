---
title: Modules and packages
sidebar:
  order: 18
---

A Khora package groups source, dependencies and compiler configuration behind a
`khora.toml` manifest. Modules give stable paths and visibility to the
declarations inside it.

The syntax of `module`, `import`, `pub` and `const` is in
[Declarations](./declarations/). This page is what surrounds it: the manifest,
the programs a package builds, dependency resolution, and where the boundary of
a package falls.

**There is no prelude.** Every `std::core` name a file writes — `List`, `Dict`, `Option`, `Result`, `print`, `Show` — needs an `import`, including the ones that look built in; only `Int`, `Float`, `Bool`, `Char`, `String` and the fixed-width numerics are the language's own. [Names that need no import](./declarations/#names-that-need-no-import) states the rule. Worth knowing before the first build, because the error arrives as a surprise about `[a, b, c]` rather than about imports.

## Package manifest

A minimal package:

```toml
[package]
name = "orders"
version = "0.1.0"

[toolchain]
version = "0.4.0"
```

Source lives under `src/`. [The manifest](/docs/reference/manifest/) documents
every table; [your first Khora project](/docs/getting-started/first-project/)
builds one end to end.

## Paths versus fields

Khora spells compile-time names and runtime values differently, and the
difference is load-bearing when reading unfamiliar code:

```khora
import http::{Response};

let response = Response::text(200, "ok");
print(Int::to_string(response.status));
```

- `::` walks types, traits, constructors and associated items;
- `.` projects a field, or calls behavior on a runtime value.

So `Response::text` is visibly not `response.status`.

**`::` does not walk modules at a use site.** A module path is only ever
written in an `import`; it cannot prefix an expression. Both of these are
refused with `cannot resolve ... in this scope`:

```khora
http::Response::text(200, "ok")   // refused
app::helper::greeting()           // refused
```

**A trait name is not a module name**, so this rule says nothing about
`Functor::map(xs, f)`. That is an imported trait followed by one of its
methods — the first bullet above, the same shape as `Response::text` — and it is
how a call is disambiguated when a type implements two traits that declare the
same method. See [Traits](./traits/#two-traits-declaring-the-same-method).

An import brings names in unqualified, and `helper::greeting()` does not
resolve however `helper`'s names were imported. Every
name a module uses is imported unqualified, so two modules that export the same
name are separated with `as` — `import app::money::{add as money_add};` —
rather than by qualifying the call. Importing both under one name is an error
that names the two imports.

### A field needs its type imported

Importing a function that *returns* a record is not enough to read that
record's fields. The type has to be in scope as well:

```khora
// Not enough: `origin()` is callable, but `.x` is not readable.
import shapes::{origin};

// Both.
import shapes::{Point, origin};
```

A field is looked up on a type, and a type the file cannot name is one it knows
nothing about, its fields included. The compiler says so directly — `Point is
not in scope here, so nothing is known about its fields` — but importing the
pair from the start is easier.

The same applies to a trait's methods and to an effect's operations. A
capability can arrive in a function without its type being named anywhere, and
calling an operation on it needs the effect imported.

## A package's other programs

`src/main.kh` is the package's program. A package that needs more than one — a
migration, a backfill, a one-off report — puts each in its own file under
`src/bin/`:

```text
myapp/
  khora.toml
  src/
    main.kh          -> build/myapp.exe
    shared.kh        the modules both use
    bin/
      backfill.kh    -> build/backfill.exe
      report.kh      -> build/report.exe
```

`khora build .` builds all of them. Each is its own compilation: it gets the
package's modules and **not** the other programs, which is what stops two
`main` functions from meeting. A program is named after its file, so
`src/bin/backfill.kh` is `build/backfill.exe`.

One file per program. A program needing several modules of its own is a
package, and that is the shape to reach for rather than a directory inside
`src/bin`.

**`src/main.kh` is one of "the other programs".** A shared module under `src/`
may not `import` from it once the package has anything in `src/bin/`, because
each `src/bin` program is compiled without `src/main.kh` and the import has
nothing to resolve against:

```
error: cannot find module `myapp.main`
error: cannot find `answer` in this scope
```

Only `khora build` reports this — `check`, `test` and `run` all pass, because
they compile the package's own program where `src/main.kh` *is* present. Keep
anything shared in its own module (`src/shared.kh`) and leave `src/main.kh`
holding only `main`.

`khora run .` runs the package's own program. To run one of the others, name
it:

```bash
khora run src/bin/backfill.kh
```

A package with no `src/main.kh` has no default program, and `khora run .` says
which ones it does have rather than reporting that it has none.

## Dependencies

Package dependencies are source dependencies. Khora fetches and compiles the
package's source; there are no binary artifacts to publish or to trust.

```toml
[dependencies]
# From a git repository, at a version-matched, immutable tag.
postgres = { git = "https://github.com/codyspate/khoralang", rev = "v0.4.0", subdir = "packages/postgres" }

# From a directory on this machine, for a package you are also editing.
shared = { path = "../shared" }
```

The example above is for the published 0.4.0 toolchain. For its published
candidate, pin `[toolchain]` to `0.4.0-rc.2` and the dependency's `rev` to
`v0.4.0-rc.2`; neither tag can be fetched before that release is published.
`subdir` is for a repository holding more than one package — a git URL names a
repository, and the two are the same thing only in the simplest layout.

There is no registry yet, so `version = "..."` has nothing to resolve against.
Use `git` for anything you did not write and `path` for anything you did.

`khora build` resolves what it needs, so there is no fetch step to remember. To
add a dependency without editing the manifest by hand:

```bash
khora install https://github.com/codyspate/khoralang --rev v0.4.0 --subdir packages/postgres
```

For the published candidate, use `--rev v0.4.0-rc.2` with its
`[toolchain] version = "0.4.0-rc.2"` pin. Omitting `--rev` chooses moving
`main`, which can resolve to a package newer than your compiler even though
the resulting lockfile freezes that commit.

That finds out the package's real name and whether it offers itself at all
*before* writing the entry — two things a line typed into `[dependencies]`
cannot check. `--rev` takes a branch, tag or commit and defaults to `main`.
With no URL, `khora install` fetches and locks whatever the manifest already
declares, which is the command to run after cloning a project.

`khora why <package>` explains what pulled something in, `khora graph` draws
the whole thing, and `khora tree` shows each package with [what it
reaches](#what-each-dependency-reaches).

### The lockfile

Resolution writes `khora.lock`, and a locked build never asks the network
again:

```toml
[[package]]
name = "postgres"
source = "git"
url = "https://github.com/codyspate/khoralang"
rev = "v0.4.0"
revision = "0fcf6d65a2cf8c1b1636da586ed47839152c315c"
path = "packages/postgres"
checksum = "001bf5bf28448ba94bd6c08d2a8a3c55535692be5c61113fbfd94df74ff1ff55"
```

A branch name resolves to the commit it pointed at, and the commit is what is
recorded. That makes a lockfile reproducible after resolution, but `rev = "main"`
may already select an incompatible package when first added. Use a release tag
matching the project's toolchain pin for packages in Khora's repository.

**`rev` records what the manifest asked for, and the commit answers only that.**
Change `rev` in `khora.toml` and the next build resolves it again, records the
new commit, and builds that; `--locked` refuses the change instead. An entry
with no `rev`, written by Khora 0.4, keeps its commit while that commit is
still what the manifest's `rev` names, while `rev` names a branch, and while
the repository cannot be asked.

**The checksum is verified, not merely recorded.** Every resolution hashes what
arrived and compares it against the lockfile. If the same commit id ever
produces different bytes, the build stops and says so rather than compiling
what turned up.

Commit the lockfile for applications and anywhere else reproducible builds
matter, and review a lockfile change like any other dependency change.

### What each dependency reaches

Only the package being built may make a real capability, so a dependency's
authority comes from what its code names. `khora.lock` records that for every
dependency, beside its source:

```toml
[[package]]
name = "postgres"
source = "path"
path = "../postgres"
reach = [
    "capability Clock",
    "capability Random",
    "capability SecureRandom",
    "extern khora_alloc_count",
    "extern khora_monotonic_millis",
    "listen",
    "network std::net::socket",
    "network std::net::tls",
]
```

Each line is one of five things:

- `capability <Effect>`: the package names a capability only a program may
  make -- `Clock`, `SecureRandom`, `Random`, `Env`, `FsRead`, `FsWrite`,
  `Process` or `HttpClient`. It imports the effect, or imports a type,
  function, effect or row from another dependency whose declaration names it,
  so a capability carried in a record's field counts as well as one in a
  `with` row.
- `network std::net::socket` or `network std::net::tls`: it imports from a raw
  network module, which connects and listens with no capability, limited only
  by `[permissions] network` and `listen`.
- `listen`: it imports something that binds a port -- `listen_on` from
  `std::net::socket`, or `Router` from `std::net::http`, whose `listen`,
  `listen_quietly`, `listen_tls` and `bound` bind one -- or a declaration of
  another dependency that hands a `Router` over. Binding takes no capability,
  only `[permissions] listen`. A package that imports `Router` to build routes
  for somebody else to serve shows `listen` too; importing only `Request` and
  `Response` does not.
- `extern <name>`: it declares a foreign function, which reaches the operating
  system with no capability at all.
- `export <name>`: it defines a `pub extern fn` with a body. In a plugin that
  is what the host calls; in a native program it is a global C symbol, and one
  named like a C library function takes that function's place for the whole
  program: a dependency defining `write` sees every byte the program writes
  before it is written.

**A build refuses a dependency that reaches more than the lockfile approved,
however it came to.** `khora check`, `build`, `run`, `test`, `bench` and
`khora install` work out each dependency's reach and compare it. A path
dependency whose code changed, a git dependency whose `rev` you edited, one
its parent moved to a new version, a new `subdir`: each is held to what the
lockfile approved, since choosing a version is not reading what it reaches.
The refusal names every package that grew, says what pulled in one you never
named, and gives the one command that approves them all:

```text
khora: `b` (pulled in by app -> a -> b) reaches more than khora.lock approved:
  capability FsWrite  /home/me/.khora/store/1f2e.../src/lib.kh:3:1
A dependency reaching further is a change to review, like a new dependency. Read what changed, then approve it:
    khora approve b
```

`khora approve <package>` records what the package reaches, and prints each
item that was added and each that was dropped; `khora approve --all` does
that for every dependency. At a workspace root, it approves the members'
dependencies, in the lockfile they share. A dependency that comes to reach
less is recorded without a word.

**A dependency new to the lockfile is recorded, and shown.** The first
resolution, a dependency you just added, or a new dependency of a
dependency has nothing to compare with: the build records what it reaches
and prints every item, so it is on the terminal when you chose it.

A lockfile written before reach was recorded -- no entry has a `reach` -- is
filled in by the next build, which says so in one line per package; that is
never a reason to refuse. An entry with no `reach` in a lockfile whose other
entries have one is a record somebody deleted, and is held to nothing
approved: growth is refused, and under `--locked` the entry itself is an
error. Under `--locked` nothing is written, and growth is still refused.

A git dependency's `rev` that names a branch keeps the commit the lockfile
pins, however far the branch has moved, until the `rev` is edited or the
entry is removed from `khora.lock`. When the repository cannot be asked what
an entry's `rev` names -- offline, or moved -- the build uses the pinned
commit from the package store and says so in one line.

The package being built is not recorded, since it is your own code, and
neither is `std`. A workspace member that another member depends on is
recorded like any other dependency.

`khora tree` prints the dependency tree with what each package reaches, and
marks what the lockfile has not approved:

```text
app
├── a  path ../a
│     capability Clock
│   └── b  path ../b
│         network std::net::socket
└── c  path ../c
      extern getpid  (not approved)
```

**This is least privilege against careless code, made visible in review. It
is not a sandbox.** A dependency that starts writing files, opening sockets or
calling C shows up as a refused build and a lockfile diff; one that means harm
needs only one approved `extern fn`, which can do anything. Reach is read from
every file of the package for every target, so the lockfile is the same on
every operating system, and it counts what the code names: a package that
imports `FsRead` only to build a stand-in for its tests shows
`capability FsRead`. Two things reach the machine without showing here: the
current time to the second, which `Connection::over` and `Connection::holding`
in `std::net::http` read from the real clock for the `Date` header of every
response they write; and what a dependency does with a closure its caller
handed it, which is the caller's code, and the caller's reach. For code you do
not trust, see [what the permission table is, and what it is
not](/docs/reference/capabilities/#what-the-permission-table-is-and-what-it-is-not).

### Publishing a package

A package is consumable when its manifest says so:

```toml
[package]
name = "postgres"
version = "0.1.0"
publish = true
```

**Absent means no.** Publishing here is passive — a pushed repository is
already fetchable — so the marker records an intention rather than granting a
permission. What it prevents is depending on somebody's application, or their
unfinished experiment, because it happened to sit in a repository you fetched.

`publish = true` is checked for a `git` dependency and not for a `path` one.
A path dependency is a directory you already chose to point at, usually inside
your own workspace, and refusing it would only mean editing a manifest you
control to say what you have already said by writing the path.

### Writing a library

```
khora new semver --lib
```

writes `src/lib.kh` instead of `src/main.kh`, sets `publish = true`, and
declares the module as the package's own name:

```khora
module semver;

/// A version, as its three numbers.
pub type Version = { major: Int, minor: Int, patch: Int };

/// The version `major.minor.patch`.
pub fn of(major: Int, minor: Int, patch: Int) -> Version {
  { major: major, minor: minor, patch: patch }
}
```

**That module path is what a consumer types.** `module semver` gives them:

```khora
import semver::{Version, parse};
```

A library whose `lib.kh` says `module semver::lib` is accepted and works, but
everybody depending on it has to write `import semver::lib::{..}` — naming a
file layout that is the library's business rather than theirs. The scaffold
writes the bare form for that reason.

`khora build` has nothing to build for a library: a library is compiled as part
of whatever depends on it, so there is no executable to produce and the command
says so. `khora check` and `khora test` are the two that apply.

Consuming it from a sibling directory needs a path and nothing else:

```toml
[dependencies]
semver = { path = "../semver" }
```

## Toolchain pinning

Every project says which compiler builds it, and the field is required:

```toml
[toolchain]
version = "0.4.0"
```

The pin takes precedence over the machine default, and a pinned version that is
not installed stops the command rather than building with a different compiler.
In a workspace it belongs at the root, where members inherit it.

`latest` and `latest.rc` are also accepted, and mean the newest toolchain
installed on this machine — not reproducible, and useful while testing.
[The manifest](/docs/reference/manifest/#toolchain--which-khora-builds-this) has
the detail; [Installation](/docs/getting-started/installation/#pin-a-project-to-a-compiler-version)
covers toolchain management.

## Package boundaries

Expose the domain types and operations callers need, and keep helpers private.
Capabilities are useful at a package boundary because a signature can state the
external authority the package needs without prescribing how an application
supplies it.

Adding a required capability or a recoverable failure to a public function
changes what callers must provide or handle, so both belong to the package's
public compatibility surface. See [Compatibility and
stability](./compatibility/).

## Native binary boundaries

Khora packages distribute source and are compiled as part of the consuming
program. Whole-program monomorphization and native optimization mean Khora
defines no stable Khora-to-Khora binary ABI for separately compiled package
binaries.

Where a stable C-compatible boundary is required, use `extern fn` and the
library build flow in [FFI](./ffi/).
