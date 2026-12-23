---
title: Compatibility and stability
sidebar:
  order: 23
---

Khora is `0.x`. It may break. This page says when, how you find out, and what 1.0 is waiting for — because "pre-1.0, anything can change" is not a policy, it is the absence of one.

## What `0.x` promises

**Within one release, everything.** A program that compiles with one `khora 0.5.0` build compiles with every `0.5.0` build, and the lockfile resolves the same way. Pin the toolchain and a build is reproducible.

```toml
[toolchain]
version = "0.5.0"
```

A pin that cannot be satisfied fails loudly. It never silently runs a different compiler — `khora` hands the command to the version that [the project it names](/docs/reference/manifest/#how-the-pin-is-found) pins, before doing any of it, and `khora toolchain which` tells you which build answers and why.

**Between releases, nothing is guaranteed** — but nothing breaks silently either:

- Every breaking change is in the [changelog](https://github.com/codyspate/khoralang/blob/main/CHANGELOG.md), under a **Breaking** heading, before anything else.
- A change that made a program *silently wrong* is listed under Breaking as well as Fixed, because code written around the old behavior will behave differently now.
- Where a mechanical fix exists, the entry names it.

## What counts as breaking

| Surface | Breaking? |
| --- | --- |
| Language syntax and semantics | Yes |
| Making a `pub` field of a `pub` type private, or closing an open wrapper (`= pub T` to `= T`) | Yes |
| Adding a private field to a type that already has one | No: nothing outside the module could build it before either |
| Adding any field to a type whose fields are all `pub` | Yes: literals outside the module stop compiling |
| A `std` signature, type or behavior | Yes |
| A `std` item's removal or rename | Yes |
| A change to a `std` item marked `unstable`, removal included | No: see [preview items](#preview-items) |
| Renaming a parameter of a public function, in `std` or a package | Yes. A caller may have [labeled the argument](./expressions/#labeled-arguments) with the name |
| Lockfile format | Yes |
| Manifest keys the toolchain requires | Yes |
| CLI flags and their meanings | Yes |
| Diagnostic *wording* | No |
| A new lint, or a lint's default level | No |
| Compiler internals, IR, symbol names | No |
| Which fiber implementation is the default | **Yes, today.** It is meant to be unobservable and is not — see below |
| Anything under `docs/` in the repository | No |

A new lint can make `khora check` report something it did not report before. That is deliberate and is not treated as breaking: a lint tells you about code that was already wrong. Set its level in `[lints]` if you disagree.

### For a package

A package's version makes the same promise to its dependents, by the rule a
`version` requirement reads: from 1.0 a breaking change needs a new major,
and before 1.0 a new `0.minor`. `khora publish` holds a release to it for
the public signatures: it compares them with the previous release and
refuses a version too small for what was removed or changed ([the API
check](/docs/reference/publishing/#the-api-check)). A behavior change behind
an unchanged signature is the author's to judge.

### The fiber backend is observable

The two backends answer cancellation alike: a fiber in `clock.sleep`, on a
channel, on a socket or on another fiber is woken by a cancellation under
either one. They schedule differently — which fiber runs when, and how many run
at once — so a program that depends on an order the language does not promise
can see which backend it has.

So the backend is not an implementation detail, and **the default cannot change
without a breaking-change note.** [Known
limitations](/docs/limitations/#the-two-fiber-backends-are-distinguishable) has
the detail.

## Preview items

Some `std` items ship before their shape is settled, so that they can be used and then corrected without waiting for a major version. Each is declared `pub unstable`:

<!-- unchecked: a declaration only the standard library may write, refused in a program -->
```khora
pub unstable fn race<A: Share, 'er>(branches: List<SharedFn<(), A, 'er>>) -> A raises 'er
```

**A preview item is outside the compatibility promise.** Its signature, its behavior or its existence may change in a minor release, and that change is not listed as breaking. Everything else on this page holds for every other item. An item that is not a preview does not become one later: that would withdraw a promise, which is itself a breaking change.

**Using one is allowed, and reported.** The `preview-api` lint warns at each place a program names one: an import, a call, a value, a type, a case, a method call. A method of a preview type counts, though the call does not name the type. A program that has decided to take the risk says so once, in its manifest:

```toml
# Serves HTTP with `Router`, a preview in 0.5.
[lints]
preview-api = "allow"
```

In a workspace, each member that uses previews says so in its own manifest, or takes the root's `[workspace.lints]` with `lints.workspace = true` (see [`[lints]`](/docs/reference/manifest/#lints--turning-findings-up-and-down)). A dependency's setting never reaches the package that depends on it. A single use can be accepted instead with `// @klint allow preview-api` on the line before it.

No manifest key turns previews on: a program that uses one compiles, with a warning.

**Where you see it.** The [standard library reference](/docs/stdlib/) shows a **Preview** badge on the entry of every preview item, and the editor's hover says the same under the signature.

**How an item graduates.** The `unstable` is deleted from its declaration and the changelog says so under **Changed**. Nothing changes for a program that uses it: the item keeps its path and its name, and the warning stops. An item that does not graduate changes or goes away, and the changelog says that too.

**Only `std` marks items.** A package says what is settled with its own version number, so `unstable` anywhere else is refused, as is `unstable` on an item no other module can name (a private one, or a method of a trait implementation, whose mark belongs on the trait).

## Editions

There is no editions mechanism, and there will not be one until something needs it. An edition is a promise to maintain two languages at once, and a `0.x` with four releases has no evidence that it is the right shape of promise.

`khora.toml` has no `edition` key. The question it looks like it would answer — *which Khora builds this?* — is answered by [the `toolchain` table](/docs/reference/manifest/#toolchain--which-khora-builds-this), which names a version that exists and selects the binary that runs.

## What 1.0 is waiting for

1.0 means the surfaces in the table above stop changing without a major version. It is waiting on four things, none of which is a feature:

1. **A bug-discovery rate that has flattened.** The honest signal is not a feature list; it is how often a session aimed at known issues turns up something new. Recent sessions have still produced silent-wrongness bugs in trait dispatch and structured concurrency. Until that stops, a stability promise would be a promise to keep bugs.
2. **The formal soundness review finished.** Every `unsafe` block names the invariant that makes it sound, and a gate step keeps it that way. What is missing is the other half: which *test* protects each invariant. The load-bearing ones say so; most do not. [The soundness design note](https://github.com/codyspate/khoralang/blob/main/docs/design/soundness.md) is where that lives.
3. **The scheduler measured on Linux.** Fibers are OS threads by default and the M:N scheduler is opt-in; that choice is written up in [the fibers design note](https://github.com/codyspate/khoralang/blob/main/docs/design/fibers.md). What is not settled is whether it should stay that way. The density the scheduler exists for has been measured on Linux as on Windows, about 4 KB a waiting fiber, and on Linux it meets `vm.max_map_count` past about 32,000 fibers ([The fiber scheduler](/docs/limitations/#the-fiber-scheduler)). The I/O backends underneath it are the other half of that question, and Linux has `epoll` -- a backend rather than a rewrite, with a `poll` fallback where the kernel will not open one. macOS wants `kqueue`, which is the same shape; Windows wants IOCP, which is not a backend swap because it is completion-based.
4. **Use by people who did not write it.** Nothing else substitutes for it, and it has not happened yet.

The [known limitations](/docs/limitations/) page tracks the shorter-term version of the same list.

## How language changes are decided

In the open, in an issue, before the code. Changes that alter what a program means are recorded in the roadmap or in a [design note](https://github.com/codyspate/khoralang/tree/main/docs/design), with the argument rather than only the conclusion. [`CONTRIBUTING.md`](https://github.com/codyspate/khoralang/blob/main/CONTRIBUTING.md) has the process.

One maintainer has final say. That is stated plainly rather than dressed as a committee, so you can judge the project's bus factor for yourself.

## Reporting a break

If an upgrade breaks a program and the changelog does not say it would, that is a bug in the changelog and worth reporting on its own. Include `khora --version` — it carries the commit and the target triple, which is usually enough to find the change that did it.
