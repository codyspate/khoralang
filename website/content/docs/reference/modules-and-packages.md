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
version = "0.5.0"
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

A bound needs no import. `json_text(origin())` asks whether `Point` implements
`Encode`, and the answer is the same whether or not this file imports `Point` or
`Encode`: a type implements a trait in the whole program or not at all.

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
# A release: the highest of the minimums anybody asks for, on the 1.x line.
colors = { git = "https://github.com/someone/colors", version = "1.2" }

# A package inside a larger repository, released as `packages/shapes/v0.3.0`.
shapes = { git = "https://github.com/someone/monorepo", subdir = "packages/shapes", version = "0.3" }

# One commit: a tag, a branch or a commit id.
scratch = { git = "https://github.com/someone/scratch", rev = "main" }

# From a directory on this machine, for a package you are also editing.
shared = { path = "../shared" }
```

`subdir` is for a repository holding more than one package — a git URL names a
repository, and the two are the same thing only in the simplest layout.

### Versions

A release of a package is a git tag: `v1.2.3` for a package at the root of its
repository, `<subdir>/v1.2.3` for one in a subdirectory. There is no registry
server; the repository is the source, and its tags are the versions. A
`version` requirement is a minimum: `"1.2"` means 1.2.0 or a later release on
the 1.x line, and before 1.0 each minor is a line of its own, so `"0.5"` never
selects 0.6.0. `=` and ranges (`">=0.5, <0.7"`) are written as in the
[manifest reference](/docs/reference/manifest/#dependencies--other-packages).

**The version built is the highest minimum anybody asks for, never the newest
release.** In this program

```text
app -> a, b
a   -> c  version = "^1.1"
b   -> c  version = "^1.3"
```

`c` 1.3.0 is built, even when 1.4.0 is out. The answer is a function of the
manifests, so it does not change because somebody published a release, and
the lockfile records it so that it does not change because a tag moved
either. **One program holds one version of each package**: if `a` asked for
`c` 1.x and `b` for 2.x, the build stops and names both. Only the versions
built are held to this: if `b` raises `a` from 1.0.0 to 1.2.0, what a 1.0.0
asked for can still raise another package's minimum, but it conflicts with
nothing. A package whose new major has to live beside its old one is
published under a new name.

The packages in Khora's own repository are released the same way, each under
a version of its own, tagged when a toolchain release changes it:

```toml
postgres = { git = "https://github.com/codyspate/khoralang", subdir = "packages/postgres", version = "0.2" }
```

[Packages](/docs/packages/) lists them with the version that goes with each
toolchain. Ask for the one released with yours: a release from a newer
toolchain may use `std` that yours lacks.

### Adding and updating

`khora build` resolves what it needs, so there is no fetch step to remember. To
add a dependency without editing the manifest by hand:

```bash
khora install postgres
khora install https://github.com/someone/colors
khora install https://github.com/someone/monorepo --subdir packages/shapes --version 0.3
khora install https://github.com/someone/scratch --rev main
```

A name is looked up in the [package index](#finding-packages) and written
exactly as its URL would be, `git`, `subdir` and `version`, so the manifest
names the repository and never the index. `--subdir` goes with a URL only; an
index entry already says where its package is.
With neither `--version` nor `--rev`, the entry asks for the newest release
that is not a pre-release, as its minimum; a repository with no version tags
is refused, and `--rev` names a commit, tag or branch instead. Either way the
package's real name and whether it offers itself at all are found out
*before* the entry is written — two things a line typed into `[dependencies]`
cannot check. With no URL or name, `khora install` fetches and locks whatever
the manifest already declares, which is the command to run after cloning a
project.

**The version given with `--version` is the version built**, older or newer
than the one in `khora.lock`: the lockfile moves to the lowest release the
requirement accepts. This is how to back out a release:

```bash
khora install https://github.com/someone/colors --version 1.2.0
```

Where another package needs a later release, the command fails and names it.
A dependency that cannot be resolved, for that reason or another, leaves
`khora.toml` and `khora.lock` as they were.

On a pre-release toolchain, installing by name says that the release it took
may have been made for the stable version before, and for a package from
Khora's own repository it gives the command that takes the one made for this
toolchain.

`khora update` raises requirements:

```bash
khora update          # every dependency in khora.toml
khora update colors   # one; a dependency of a dependency gains a requirement
```

Each requirement is raised in `khora.toml` to the newest release on its own
line, and the dependencies are resolved again. A newer release on another
line is named and not taken, since moving to it can break code:

```text
colors: version "1.2" -> "1.4.0" in khora.toml
colors: 2.0.0 is out, on another line; `khora update` stays on 1.x. Moving lines can break code: change the requirement to "2" in khora.toml when ready
  colors 1.2.0 -> 1.4.0
```

The manifest is what changes, not only the lockfile, because a library's
manifest is what the programs that depend on it read: raising a minimum there
is how a fix reaches them. An exact requirement, `"=1.2.0"`, stays where it
is, and the newer release is named. If the result cannot be resolved, the
command fails and puts `khora.toml` and `khora.lock` back as they were. A
`rev` that names a branch moves to the branch's head. A project pinned to a toolchain older than 0.5 has `khora update`
refused, since there `update` meant the toolchain's own update; move the pin
to update its dependencies. **Updating is not approving**: a dependency already in `khora.lock`
whose new version [reaches more](#what-each-dependency-reaches) is refused,
and the refusal gives the `khora approve` to run. The new version stays in
`khora.toml` and `khora.lock` for that command to approve.

`khora why <package>` explains what pulled something in, `khora graph` draws
the whole thing, and `khora tree` shows each package, its version, and [what
it reaches](#what-each-dependency-reaches). At a workspace root, `why` and
`graph` answer for every member.

### Finding packages

The package index is a git repository listing packages by name, with where
each one lives and what it is for. `khora search` reads it:

```text
$ khora search database
postgres  PostgreSQL driver and connection pool, providing std::db's Db capability
    khora install postgres
```

A match on the name ranks first, then a keyword, then the description.
`--versions` also asks each package's repository for its newest release.

**Builds never read the index.** `khora install postgres` writes what
`khora install https://github.com/codyspate/khoralang --subdir packages/postgres`
writes, so the index being down, or changed, cannot change what an existing
project builds. The index holds no versions either: a package's releases are
its tags, and releasing one needs no change to the index.

A copy of the index is kept in `KHORA_HOME` and fetched again once it is a
day old, or with `khora search --refresh`. Offline, the copy is read and its
age is said; a fetch that fails falls back on the copy, saying so.
[`KHORA_INDEX`](/docs/reference/environment/#khora_index) names another
index. The same list is on the website at [/packages](/packages/), and
[Publishing a package](/docs/reference/publishing/#listing-the-package-in-the-index)
says how a package gets into it.

### The lockfile

Resolution writes `khora.lock`:

```toml
version = 2

[[package]]
name = "colors"
version = "1.4.0"
source = "git"
url = "https://github.com/someone/colors"
revision = "0fcf6d65a2cf8c1b1636da586ed47839152c315c"
checksum = "001bf5bf28448ba94bd6c08d2a8a3c55535692be5c61113fbfd94df74ff1ff55"
reach = []
```

**A lockfile that still meets every requirement is used as it is**: no tag is
listed, and nothing is fetched while the package store holds what it names. On
a machine whose store does not hold it yet (a fresh clone, a CI runner), the
commits the lockfile records are fetched by id and checked against its
checksums, so `--locked` works there too. When a requirement is raised or a
dependency is added, versions are selected again, and the versions the
lockfile records are kept as floors, so nothing moves down unless a
requirement moved away from it. Lowering a requirement by hand from `"1.4"` to
`"1.2"` therefore goes on building the locked 1.4.0; the build says so, and
gives the `khora install --version` that moves it.

**A moved tag stops the resolution.** If a tag the lockfile recorded now
points at another commit, a build from the lockfile keeps using the recorded
commit; a resolution that reads the tag again stops, names both commits, and
says how to accept the new one.

A branch or tag name resolves to the commit it points at, and the commit is
what is recorded, for an annotated tag too. That makes a lockfile reproducible
after resolution, but `rev = "main"`
may already select an incompatible package when first added.

The name has to be written whole: `main` is not `feature/main`. If a tag and a
branch share a name, `rev` means the tag, which does not move; write
`refs/heads/<name>` for the branch.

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

**`--offline`** (or `KHORA_OFFLINE=1`) resolves without the network: version
tags from the listings an earlier resolution kept, commits from the package
store. With a lockfile that needs nothing new, a build is offline anyway; with
no lockfile, `--offline` works when this machine has resolved the same
requirements before, and otherwise says what is missing. When a repository
cannot be reached without `--offline`, the last listing of its tags is used,
with a warning.

#### `--locked`

`--locked` refuses to change `khora.lock`: a command that would have to write
one, or change the one there, fails and says so. It is what CI wants, since a
build that needs a new resolution is a build whose lockfile was not committed.

```bash
khora build . --locked
khora test . --locked
```

Every command that resolves dependencies takes it: `check`, `build`, `run`,
`test`, `bench`, `sbom`, `tree`, `why`, `graph`, `task`, `publish`, `fmt` and
`release` (for `--since`), and `install` with no name or URL. `doc` takes it
too and has nothing to refuse, since it reads only your sources. `khora task`
passes it on to the commands the task runs. `khora update`, `khora approve` and
`khora install <name>` do not take it, because changing the lockfile is what
they do; with `KHORA_LOCKED` set they fail and change nothing.

An argument after `--` belongs to the program: `khora run . -- --locked` does
not lock the build.

[`KHORA_LOCKED`](/docs/reference/environment/#khora_locked) says the same for
every command in a job. In a project pinned to a toolchain older than 0.5, use
the variable: there the flag exists only on `khora sbom`.

#### Lockfile format

The lockfile format is `version = 2`. Format 1, written by Khora 0.4, still
reads. It becomes format 2, with nothing dropped, when a dependency changes or
when a `check`, `build`, `run`, `test`, `bench`, `install`, `update` or
`approve` that uses it succeeds. **A command that fails leaves it in
format 1**, and so do `tree`, `why`, `graph`, `sbom` and `publish`, so trying
a newer toolchain on a project does not by itself stop the older one building
it. A toolchain that reads only format 1
refuses format 2 rather than reading it and losing the versions and reach it
does not know.

Commit the lockfile for applications and anywhere else reproducible builds
matter, and review a lockfile change like any other dependency change.

### What each dependency reaches

Only the program's entry points may make a real capability, so a dependency's
authority comes from what its code names. `khora.lock` records that for every
dependency, beside its source:

```toml
[[package]]
name = "postgres"
source = "path"
path = "../postgres"
reach = [
    "capability Clock",
    "capability Foreign",
    "capability Net",
    "capability Random",
    "capability SecureRandom",
    "extern khora_alloc_count",
    "listen",
    "network std::net::socket",
    "network std::net::tls",
]
```

Each line is one of five things:

- `capability <Effect>`: the package names a capability only a program may
  make -- `Clock`, `SecureRandom`, `Random`, `Env`, `FsRead`, `FsWrite`,
  `Stdin`, `Process`, `HttpClient`, `Net` or `Foreign`. It imports the effect, or imports a type,
  function, effect or row from another dependency whose declaration names it,
  so a capability carried in a record's field counts as well as one in a
  `with` row.
- `network std::net::socket` or `network std::net::tls`: it imports from a raw
  network module, where `net: Net` lets a function connect and listen, limited
  by `[permissions] network` and `listen`.
- `listen`: it imports something that binds a port -- `listen_on` from
  `std::net::socket`, or `Router` from `std::net::http`, whose `listen`,
  `listen_quietly`, `listen_tls` and `bound` bind one -- or a declaration of
  another dependency that hands a `Router` over. `Net` covers dialing and
  listening alike, so this line is what tells a package that may listen from one
  that only dials. A package that imports `Router` to build routes
  for somebody else to serve shows `listen` too; importing only `Request` and
  `Response` does not.
- `extern <name>`: it declares a foreign function, which can do anything the
  process can. The functions that call it say `foreign: Foreign`.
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
filled in by the next build that succeeds, which says so in one line per
package; that is never a reason to refuse. An entry with no `reach` in a lockfile whose other
entries have one is a record somebody deleted, and is held to nothing
approved: growth is refused, and under `--locked` the entry itself is an
error. Under `--locked` nothing is written, and growth is still refused.

A git dependency's `rev` that names a branch keeps the commit the lockfile
pins, however far the branch has moved, until `khora update` moves it, the
`rev` is edited, or the entry is removed from `khora.lock`. A `rev` naming a
tag is not moved by `khora update`: if the tag now names another commit than
the one recorded, the update stops and names both. When the
repository cannot be asked what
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

**Releasing a version is tagging it**: `v<version>` on the commit whose
`[package]` says that version, or `<subdir>/v<version>` for a package in a
subdirectory. `khora publish` checks the release and makes the tag:

```bash
khora publish --dry-run   # report, tag nothing
khora publish             # tag the commit and push the tag
```

It refuses a version the commit's manifest does not say, uncommitted changes,
a commit the remote does not have, a version already released or older than
its line, a `path` dependency, a failing check, test or format, a package that
cannot be imported by its name, and a version
bump smaller than the public API's change since the previous release, naming
each removed or changed item. The checks run on a copy of the commit, so a file
git ignores does not count. [Publishing a package](/docs/reference/publishing/)
has every check, the API comparison in full, and how to release workspace
members that depend on each other.

The tag and the manifest have to agree: a resolution that finds a tag whose
commit's `khora.toml` says another version refuses it. A published tag is not
moved; a dependent whose lockfile recorded the old commit has its next
resolution stopped, by design. Release a new version instead.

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
version = "0.5.0"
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
