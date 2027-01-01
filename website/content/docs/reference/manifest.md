---
title: The manifest
sidebar:
  order: 19
---

Every Khora project has a `khora.toml` at its root. It names the package, says which compiler builds it, and declares what the code is allowed to reach. `khora new` writes one:

```toml
[package]
name = "hello_khora"
version = "0.1.0"

# Which Khora builds this project. Required.
[toolchain]
version = "0.5.0"

# What the program may reach: no file, host, port, variable or other program until it is listed here.
[permissions]
default = "deny"

# A `Result` nobody looks at hides its failure. `let _ =` says it was considered.
# A `!` on a call that cannot raise checks nothing.
[lints]
discarded-result = "deny"
unused-mark = "deny"
```

Tables may appear in any order. A key the compiler does not recognize is a warning rather than an error, so a manifest written for a newer Khora still builds with an older one — you are told what was ignored instead of being stopped.

## `[toolchain]` — which Khora builds this

**Required.** Without it, every command stops and tells you what to add.

```toml
[toolchain]
version = "0.5.0"
```

| Key | Value |
| --- | --- |
| `version` | An exact version, or `latest`, or `latest.rc`. Required. |

The version selects the compiler. Run `khora build` in a project pinned to `0.4.0` while `0.5.0` is on your path, and `0.5.0` hands the whole command over to the `0.4.0` you have installed — the build, the tests, the formatter and the editor's language server all follow the pin. A pinned version that is not installed stops the command and names it, rather than quietly building with something else.

There are no ranges. A range needs a resolver, and a resolver reintroduces the thing a pin exists to remove: two machines agreeing on a constraint and disagreeing on a compiler.

### The two channels

`latest` means the newest release installed on this machine; `latest.rc` includes release candidates.

**They are deliberately not reproducible.** They resolve when they are read, so the same commit builds under a different compiler the moment anything new is installed, and under a different one again on a colleague's machine. Write a version for a project you want built the same way twice; the channels are for testing against whatever you have.

Both resolve against installed toolchains and never over the network. Asking a server which release is newest would put a request in front of every command, including the ones your editor makes while you type. `khora toolchain update` is what makes a new toolchain available; a channel only decides which of the ones already present to run.

### How the pin is found

**From the project the command works on, and not from where you typed it.** That is the file or directory you name, or the value of `--path` for the commands that take one, and the working directory when you name neither. `khora build app` and `cd app && khora build .` are run by the same version.

From there Khora walks up to the nearest manifest that has a pin, so in a workspace it belongs at the root and members inherit it. Two members of one workspace pinning different compilers is not a thing anybody means, and a member that repeats the root's pin has written the same answer twice in two places that can drift apart. `khora toolchain which app` prints the version `app` gets, and why.

- `khora check`, `khora fmt` and `khora doc` take several paths. If those need different versions the command is refused, naming two that disagree; run it once for each.
- A file or directory with no `khora.toml` above it has no pin, and gets your default toolchain.
- An option that your `khora` does not know is an error, unless the working directory's pin names a version that does know it: a command line that cannot be read is handed to that version. To use an option that only the pinned version has, run the command inside the project.
- The language server takes the pin of the directory the editor starts it in. In VS Code that is the folder you open.
- `khora new`, `khora toolchain` and `khora update --pre` ignore pins.

## `[package]` — what this is

```toml
[package]
name = "orders"
version = "0.1.0"
authors = ["A Name <a@example.com>"]
publish = true
```

| Key | Value |
| --- | --- |
| `name` | Required. The package's name, and the first segment of every module path in it, so it is an identifier: letters, digits and underscores, not starting with a digit. Not hyphens: `khora new my-api` makes the directory `my-api` and the package `my_api`. Not a keyword (`match`), a word held for a later Khora (`yield`), `std` or `khora`. |
| `version` | Required. A semantic version, such as `0.1.0`. |
| `authors` | A list. Defaults to empty. |
| `publish` | Whether the package is offered for others to depend on. Absent means no. |

`publish` is an intent marker rather than a permission: anybody can write a `[dependencies]` entry by hand whatever it says, and a `path` dependency ignores it because that is your own working copy. What it prevents is depending on somebody's application, or their half-finished experiment, by accident.

A manifest with no `[package]` is a workspace root, which is a normal thing to be — see below.

:::note[There is no `edition` key]
[`[toolchain]`](#toolchain--which-khora-builds-this) says which compiler builds
the project. A manifest that still has an `edition` line gets a warning and
builds.
:::

## `[workspace]` — several packages, built together

A root manifest with no `[package]` of its own:

```toml
[workspace]
members = ["packages/*", "examples/*"]
exclude = ["packages/scratch"]

[workspace.package]
version = "0.4.0"
authors = ["A Name <a@example.com>"]

[toolchain]
version = "0.5.0"
```

| Key | Value |
| --- | --- |
| `members` | Member directories, each a path or a pattern whose last character is `*`. A pattern matches the directories that have a `khora.toml`, and may match none. A path with no `khora.toml` in it is an error, so a misspelled member is not skipped. |
| `exclude` | Globs removed from what `members` matched. |
| `package` | Values members may inherit — `version`, `authors`, `publish`. |
| `permissions` | A grants table members may take whole. |
| `fmt`, `lints` | Shared formatting and lint settings. |
| `lint-groups` | Lint group files, for `lints` to switch on. See [`[lint-groups]`](#lint-groups--this-projects-own-lint-groups). |
| `policy` | A cap on what any member may grant. See below. |

A root does not have to declare a package, and forcing it to would mean inventing a name for something that does not exist — a name that then turns up in error messages.

### Inheriting

Nothing is inherited implicitly. A member that wants a shared value says so:

```toml
[package]
name = "alpha"
version.workspace = true

[fmt]
workspace = true
```

`workspace = true` on a whole table takes that table entire, and grants written beside it are an error rather than being silently dropped. A member that asks to inherit something the root does not define is an error too, naming the field and the table it should be in.

### `[workspace.policy]` — a cap on grants

**The values are member names.** A policy says which members may ask for a
category at all, not which hosts or paths they may reach:

```toml
[workspace.policy]
network = ["gateway"]
listen = ["gateway"]
fs = ["reports"]
env = ["gateway", "reports"]
process = ["reports"]
extern = ["sqlite"]
```

Only `gateway` may write a `[permissions] network` or `listen` entry; only
`reports` may write `[permissions.fs]` or `[permissions] process`. Neither is told anything about *which*
host, port, path or program —
`network = ["*.internal:5432"]` here is not a narrower cap, it is a member name
that does not exist, and the root is refused with `` `*.internal:5432` is not a
member of the workspace ``. A typo in a cap is a cap that does not apply, so it
fails loudly at the root rather than quietly wherever it should have bitten.

A member that asks for a capped category without being named is refused, and
the message says where the cap is and what to do about it:

```text
`cli` is not allowed to grant `fs`. The workspace at .../khora.toml caps it to
reports. Add `cli` to `[workspace.policy] fs` if it should be, or drop the grant
```

A category the policy does not mention is uncapped. Every list key of
`[permissions]` can be capped: `network`, `listen`, `fs`, `env`, `process` and
`extern`. This is the one place a workspace overrules a member rather than
offering it something.

Capping the *values* — "no member may reach anything outside `*.internal`" — is
a different feature and is not here: it needs a rule for when one glob is
narrower than another, and a version of that rule that is subtly wrong is a cap
that looks enforced and is not.

### `--since` — building only what changed

`khora check`, `khora fmt` and `khora task` take `--since <REV>` at a workspace
root, and `khora release` requires it:

```bash
khora check --since main
khora task test --since origin/main
khora release --since v0.3.0
```

`<REV>` is anything `git diff` takes — a branch, a tag or a commit — and git has
to be 2.24 or later. The
selection is exact rather than heuristic: the resolver already knows which
packages each member compiles, so it takes the changed files, finds the members
they belong to, and adds every member that depends on one of those. A workspace
of thirty packages where two changed checks two.

A changed file that belongs to no member, and to nothing a member depends on —
the root `khora.toml`, a CI script — selects *everything*, and the output says
which file did it. That is the safe direction: a build tool that guesses a file
does not matter is a build tool that skips the check that would have caught it.

## `[permissions]` — what the code may reach

Khora has no ambient authority: a function that touches the network says so in its type, and this table is where a package's grants are written down. Only the root package's table is read, and it limits the whole program; it is not a sandbox for untrusted code. [Capabilities](/docs/reference/capabilities/#what-the-permission-table-is-and-what-it-is-not) says what it does and does not stop.

```toml
[permissions]
default = "deny"
network = ["api.example.com:443", "*.internal:5432"]
listen = ["8080", "127.0.0.1:9090"]
env = ["HOME", "DATABASE_URL"]
process = ["git", "docker"]
extern = ["sqlite_sys"]

[permissions.fs]
read = ["data/**", "logs/*.log"]
write = ["logs/**"]
```

| Key | Value |
| --- | --- |
| `workspace` | `true` to take the root's table whole. |
| `default` | What a category nobody wrote down grants: `allow` or `deny`. `allow` is the default, so a program that has never heard of permissions compiles; `khora new` writes `deny`. `deny` is the strict posture: one line, set once, and every capability after it is a deliberate edit. |
| `network` | Hosts the program may **connect out to**, as `name` or `name:port`, checked by `HttpClient::send`, `std::net::socket::connect_to` and `connect_by`, and `std::net::tls::connect` and `connect_by`, each of which refuses a host it does not grant with its own error's `Denied` case: `CallError::Denied`, `SocketError::Denied`, `TlsError::Denied`. `*` spans dots, so `*.internal` covers `db.eu.internal`; a grant with no port covers every port. An IPv6 address goes in brackets, as in a URL: `[::1]:5432`, `[::1]:*`, `[::1]`. **Outbound only**: a port the program *binds* is not a host it reaches, and `listen` is that grant. |
| `listen` | Addresses and ports the program may **listen on**, checked by `std::net::socket::listen_on` before anything is bound, and so by `Router::listen`, `Router::listen_quietly`, `Router::listen_tls` and `Router::bound`, which all bind through it. A refusal is `SocketError::Denied` from `listen_on` and `HttpError::Denied` from a `Router`, naming the address as bound: `127.0.0.1:8080`, `[::1]:8080`, `0.0.0.0:8080`, with `localhost` as `127.0.0.1`. An entry is a port (`8080`), a range (`8000-8099`, starting at 1), `0`, or `*`, **alone or after an address**: `127.0.0.1:8080`, `127.0.0.1:8000-8099`, `127.0.0.1:*`, and an IPv6 address in brackets, as for `network`: `[::1]:9000`, `[::]:*`. An entry with no address covers every address; an entry with one covers that address only. The address is compared as an address, so `[::1]` and `[0:0::1]` are one entry, and an entry whose address is not exactly one -- a name such as `localhost`, `127.0.0.1.nip.io`, `0.0.0.00`, an IPv4 address in brackets, a zone -- is refused when the manifest loads, as is any other entry that is none of these shapes, naming it. **Binding every interface takes a grant for every interface**: `0.0.0.0` and `::` are covered by an entry naming that wildcard or by one with no address, never by an entry for one address, and `0.0.0.0` and `::` do not cover each other. **A listener on `::` answers IPv4 as well only when IPv4 on every interface is granted too**: by an entry with no address or one naming `0.0.0.0`, for that port. Under `[::]:8080` alone it answers IPv6 only, which is all that entry names; with `0.0.0.0:8080` or `8080` beside it, or with no `listen` check at all, it answers both families. An entry naming an IPv4-mapped address (`[::ffff:127.0.0.1]:8080`) is refused when the manifest loads, with the IPv4 entry to write instead: a listener on such an address is bound IPv6 only, so the entry could never be used. **Port `0`**, which lets the operating system choose, is granted by `0` or by `*` and never by a specific port or a range. A program whose port is the operator's choice grants the range they may choose from, such as `1024-65535`. |
| `fs` | **A table, not a list**: `[permissions.fs]` with `read` and `write`. `*` stops at a separator and `**` crosses one, and neither covers the directory being described. `["."]` alone names the working directory and no file in it, so `khora check` and every command that builds refuse it: `"./**"` covers every file below it. A path is checked where its symbolic links lead as well as as written. |
| `env` | Environment variable names. `*` spans everything, since a name has no segments. |
| `process` | Program names, as written at the call: `run("git", ..)` names `git`. `*` spans everything, so `git*` covers `git` and `gitk`. |
| `extern` | **Package names**, not library names: which packages may declare `extern fn`. `std` always may. Left out, it takes `default`: every package under `allow`, `std` alone under `deny`, so a program under `deny` with its own `extern fn` lists its own package. A `pub extern fn` with a body in the package being built -- a plugin's entry point, a C export -- needs no entry; one in a dependency does, since it replaces the C library's function of that name for the whole program. |

**`fs` is the one key that is a table**, because reading and writing are not the
same grant and a single list cannot say which one it is. The rest are lists. `[workspace.policy]` above takes `fs` as a *list*, because there it names
which members may grant filesystem access at all rather than which paths they
may reach.

**`process` is what stops the rest of the table being advisory.** A program
that may run another program can ask it to do anything the program itself may
not: with `read = ["data/**"]` and no `process` grant, both
`read_text("/etc/hostname")` and `checked_output("cat", ["/etc/hostname"])` are
refused. A refused program raises `ProcessError::Denied`, which is a separate
case from `NotStarted` for the reason `IoError::Denied` is separate from
`Failed`: one sends the reader to their `PATH` and the other to a line in a
file they own.

**A shell line is checked on its first word, which is a weaker promise** and is
said here rather than left to be found. `Process`'s `shell` runs a string
nobody has parsed, so `sh -c 'a; b'` runs two programs and the grant sees one.
That is the bound; `run` is the operation for a command built out of anything
that came from outside the program, and it takes its arguments as a list so
nothing re-parses them.

**`default` applies to a category you did not write down, not to one you wrote
down empty.** `network = []` grants no host; leaving `network` out entirely
takes `default`. So `default = "deny"` on its own denies every category, and
`default = "deny"` beside one `[permissions.fs]` grant allows exactly that grant
and nothing else.

**A real capability whose category grants nothing does not build.**
`FsRead::real()` under a manifest with no `[permissions.fs] read` grant, and
likewise `FsWrite`, `HttpClient` and `Process` against `write`, `network` and
`process`, is an error at check, naming the manifest's line and the grant to
add; [Capabilities](/docs/reference/capabilities/#manifest-permissions) has the
table.

## `[dependencies]` — other packages

```toml
[dependencies]
colors = { git = "https://example.com/colors.git", version = "1.2" }
shared = { path = "../shared" }
tools = { git = "https://example.com/tools.kh", tag = "v1.4.0", subdir = "core" }
```

A dependency comes from a `path` or from `git`. A `path` is resolved relative to this manifest and needs nothing else, because the source is right there. A `git` dependency takes exactly one of `version`, `rev` or `tag`, and `subdir` when the package is not at the repository root.

**`git` is a repository git can be pointed at**: an `https`, `ssh`, `http`,
`git` or `file` URL, `user@host:path`, or the absolute path of a repository on
this machine. An address over any other transport is refused, as is one that git
would read as an option, and git is allowed those five transports and no
others whatever its own configuration says. `rev` and `tag` are the whole
name of a branch or a tag, or a full commit id. `subdir` is a relative path inside the repository,
and may not be a symbolic link that leads out of it. All of this holds for the
manifests of dependencies, and for `khora.lock`, as it does for yours; a
refusal names the manifest and the key.

**A `path` in a package fetched with `git` stays inside that package's
repository.** Two packages of one repository can depend on each other by
`path`; one that points anywhere else is refused, because the directory it
names is on the machine of whoever wrote it. Its `git` may be a `file` URL or a
local path, as yours may, and is then read on the machine that resolves it.

**Symbolic links in a package fetched with `git` stay inside its repository
too**, where a build would read through them: a directory, a `.kh` file or a
`khora.toml`. One that leads out, a file that leads nowhere, or one that leads
back to a directory above it is refused, naming the package and the link; so
are directories more than 256 deep, counting the ones links lead through. In a
package your own manifest names by `path` no link is refused. In every package,
a link to a directory outside the package itself, other than its `src`, is
[not followed](/docs/getting-started/first-project/).

**`version` is a requirement, resolved against the repository's version
tags.** A package at the root of its repository is released as a tag
`v1.2.3`; one in a subdirectory as `<subdir>/v1.2.3`, so
`packages/postgres/v0.5.0`. The forms:

| `version` | accepts |
| --- | --- |
| `"1.2"`, `"^1.2"` | 1.2.0 or a later release on the 1.x line |
| `"0.5"` | 0.5.0 or a later 0.5.x; before 1.0, each minor is its own line |
| `"1.3.0-rc.1"` | that pre-release, a later one of 1.3.0, or 1.3.0 and later 1.x |
| `"=1.2.3"` | 1.2.3 only |
| `">=0.5, <0.7"` | anything in the range, across lines |

`~`, `*`, a range with no minimum and a strict `>` are refused, each with
what to write instead, and so is a `+build` suffix. A pre-release is chosen
only when a requirement names one of the same release. Tags with build
metadata, and tags that are not `<prefix>v<version>`, are ignored.

**The version chosen is the highest minimum anybody in the program asks
for**, never the newest release (Minimal Version Selection). If `app` asks
for `colors` 1.0 and a dependency of `app` asks for 1.1, `colors` 1.1.0 is
built, even when 1.4.0 exists: a release published tomorrow changes nothing
until somebody raises a requirement, which is what [`khora
update`](/docs/reference/modules-and-packages/#versions) does. A program holds
one version of each package, so requirements on two lines (`1.x` and `2.x`)
are an error naming who asked for which; so is a version some asker's `=` or
range does not accept.

`version` together with `rev`, `tag` or `path` is refused, and so is a
`version` with no `git`. `package = "..."`, naming a dependency differently
from the package it is, is reserved and refused.

**`std` and `khora` are not dependency names**, and neither is a dotted name
that starts with one (`"std.net"`). A package owns the modules under its name,
`std` is the standard library every program already has, and `khora` is held
back for the toolchain; the manifest is refused when it loads, naming the
entry.

`khora.lock` records the exact source each dependency resolved to -- for a
`version`, the version, its commit and the hash of its contents -- and [what
each one's code
reaches](/docs/reference/modules-and-packages/#what-each-dependency-reaches):
the capabilities it names, raw sockets and `extern fn`. A build refuses a
dependency that comes to reach more than the lockfile approved, until
`khora approve` records it.

## `[fmt]` — how `khora fmt` writes

```toml
[fmt]
indent-style = "space"
indent-width = 2
```

| Key | Value |
| --- | --- |
| `workspace` | `true` to take the root's table whole. |
| `indent-style` | `space` or `tab`. |
| `indent-width` | A number. |

## `[lints]` — turning findings up and down

```toml
[lints]
undocumented-export = "deny"
unused-import = "allow"
```

Each key is a lint name or a lint group, and a lint's value is `allow`, `warn` or `deny`. A group is always a table, `[lints.<group>]`, with an optional `level`. The names, and how groups combine with lints, are in [Lints](/docs/reference/lints/). `workspace = true` takes the root's table whole, together with the root's `[workspace.lint-groups]`.

`[lints]` and `[lint-groups]` are read by `khora check`, `build`, `run`, `test` and `bench`, and by the language server. `khora fmt` and `khora doc` do not read them, so a lint setting that stops `check` does not stop those two.

## `[lint-groups]` — this project's own lint groups

```toml
[lint-groups]
strict = "lints/strict.toml"

[lints.strict]
```

Each key is a group name and each value is the path of the group's file, relative to this manifest. Declaring a group does not switch it on; the `[lints.strict]` table does. The file's format is under [Groups](/docs/reference/lints/#groups).

A name here cannot be a lint's name or a built-in group's name, and cannot contain `::`. A file that is missing, does not parse or names a lint that does not exist is an error naming the file and the key, and `khora check` and `khora build` stop until it is fixed.

In a workspace root the table is `[workspace.lint-groups]`, with paths relative to the root. A member with `lints.workspace = true` takes it along with `[workspace.lints]`, and a `[lint-groups]` table of its own beside that flag is an error.

## `[build]` — what to produce

```toml
[build]
target = "x86_64-unknown-linux-gnu"
```

| Key | Value |
| --- | --- |
| `target` | The triple to compile for. **Not read yet** — see below. |
| `plugin` | A build plugin, named and versioned — `protobuf-compiler@2.1`. It names a plugin rather than pointing at a script. **Not read yet** — see below. |
| `link` | Native libraries to link, named as the linker names them: `link = ["pq"]` becomes `-lpq`. |
| `link-search` | Directories to search for those libraries, relative to this manifest. |

**`link` is read from the root package only.** A dependency may ship an archive
and declare `extern fn` against it, but it cannot add a flag to your link line —
see [Foreign function interface](/docs/reference/ffi/#a-dependency-ships-the-library-the-root-package-links-it).
Both keys need the package to hold the `extern` permission, because linking a
native library is how an `extern fn` is satisfied.

**Neither `target` nor `plugin` does anything today, and the toolchain says so.** Both are
recognized, both are documented here because the decisions behind them are
made, and setting either gets you a warning rather than silence:

```
warning: khora.toml: 6:1: nothing reads `build.target`: the target is chosen
per build, with `khora build --target <triple>`, and this key selects nothing
```

`target` selects nothing because the target is a property of one build rather
than of the package: `khora test` and `khora run` have to build for the machine
they run on whatever a manifest says. Choose it on the command line with
`khora build --target`, and see [Supported targets](/docs/deployment/supported-targets/)
for which triples link. `plugin` names a *build-step* plugin, a tool run
while building, such as a code generator. That is not the run-time
[plugin](/docs/deployment/plugins/) that `khora build --plugin` produces, and
nothing reads the key yet. Until something does,
[`[tasks]`](#tasks--project-commands) is the thing that runs commands, and it
runs only what you wrote in a manifest you are standing in.

## `[tasks]` — project commands

```toml
[tasks.migrate]
description = "Bring the development database up to date"
run = "khora run src/bin/migrate.kh"

[tasks.ci]
description = "What the pipeline runs"
depends_on = ["fmt", "check", "test"]
```

`khora task migrate` runs one; `khora task` with no argument lists them with their descriptions.

At a workspace root, `khora task build` builds each member that has a program and names the libraries it passes over, which `khora check` compiles.

A task with no `run` is a grouping, which is what `ci` above is — unless its name is one of the toolchain's own verbs, in which case it runs that. So `depends_on = ["fmt", "check", "test"]` works without declaring three tasks that only say what `khora fmt`, `khora check` and `khora test` already do.

**This is not a build script.** A task runs only when somebody types `khora task <name>` in a manifest they are standing in. Nothing reaches it during resolution, fetching or building, and a dependency's tasks are never even read.

| Key | Value |
| --- | --- |
| `description` | Shown in the listing. |
| `run` | The command line. |
| `depends_on` | Tasks to run first, in order. |
