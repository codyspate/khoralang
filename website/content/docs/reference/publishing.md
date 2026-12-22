---
title: Publishing a package
sidebar:
  order: 18
---

There is no registry server to upload to. **A release of a package is a git
tag** in the package's own repository, `v<version>` for a package at the
repository's root or `<subdir>/v<version>` for one in a subdirectory, on a
commit whose `khora.toml` says that version. Dependents' `version = ".."`
requirements resolve against those tags, as [Versions](/docs/reference/modules-and-packages/#versions)
describes. `khora publish` checks a release and makes the tag.

## Before the first release

The manifest says the package is offered, and which version this commit is:

```toml
[package]
name = "shapes"
version = "0.3.0"
publish = true
```

`publish = true` is required: a resolver refuses a `git` dependency whose
package does not say it. The `name` is the root a dependent imports from and
the key their `[dependencies]` entry is written under, so choose it as the
name you mean to keep. A package that is released on its own schedule gives
its own `version` rather than inheriting a workspace's.

## `khora publish`

Run it in the package, on the commit to release, with git 2.24 or later:

```bash
khora publish --dry-run   # every check, and nothing tagged
khora publish             # the same checks, then tag and push
```

It reads the version from the manifest **at the commit being tagged**, after
workspace inheritance, because that is what a resolver reads. Then it checks,
and lists every problem it finds rather than stopping at the first:

- the manifest says `publish = true`, and the version has no build metadata
  (`1.2.0+x`), which is not part of a version's order and which resolvers
  ignore;
- the package and every manifest it inherits from have no uncommitted
  changes, and the version on disk is the version committed: an uncommitted
  bump would tag a commit whose manifest says the old version, a tag every
  resolver refuses;
- the repository's `origin` has a branch containing the commit, so the tag
  never names a commit dependents cannot fetch;
- the tag does not exist yet, the version is newer than every release on its
  line, and the first release on a line is `x.0.0` (`0.y.0` before 1.0);
- no dependency is a `path` one, which no dependent could follow. A `rev`
  dependency is allowed, with a warning;
- the public API, compared with the previous release (below);
- `khora check`, `khora fmt --check` and `khora test` pass, and every source
  file reads as `khora doc` needs.

When everything passes, it runs `git tag -a <tag>` on the commit and
`git push origin <tag>`. A dry run prints those two commands instead. A tag
that fails to push is deleted again, so a tag never exists only on your
machine.

## The API check

The previous release is the newest tag on the new version's line that is not
newer than it (for the first release of a line, the newest before it). Its
public API and the commit's are read the way `khora doc` reads them, and
compared item by item:

```text
  public API since 1.2.0 (`packages/shapes/v1.2.0`):
    - removed  shapes::lib::function name
               was: pub fn name() -> String
    + added    shapes::lib::function perimeter
  the smallest version these changes allow: 2.0.0
  refused: 1.3.0 is too small a step: it breaks code written against 1.2.0: removed `shapes::lib::function name`. The smallest version that allows it is 2.0.0
```

**What breaks code written against the previous release:** a public item
removed, a signature changed (a parameter, a return type, a `raises` row, a
capability in a `with` row), a capability added to or removed from a public
`row` (every function written `with` it requires the new set), a case added
to a variant type (a `match` without a catch-all stops being exhaustive),
and an operation added to an effect or a function added to a trait (every
handler or implementor has to write it). Anything else added breaks nothing.

A pre-release is compared with the release before it, never with an earlier
pre-release: `1.3.0-rc.2` is held to what `1.2.0` offered, as `1.3.0` is, and
not to what `1.3.0-rc.1` offered, which promised nothing.

The smallest version allowed follows the rule a requirement reads by. From
1.0 on, a breaking change needs a new major and an addition a new minor.
Before 1.0 everything moves down one place: a breaking change needs a new
`0.minor`, and an addition is allowed in a patch. A release on the same line
smaller than that is refused, naming each breaking item. There is no
override: the fix is the right version number. A release that starts a new
line may change anything.

What the check cannot see:

- **A behavior change behind an unchanged signature.** That is yours to
  judge, and a bug fix that changes what a reasonable program observes is
  still a breaking change.
- **A signature only written differently**, such as an alias swapped for
  what it names, or a record that gained a field: the text changed, so it is
  reported as a change. Each of these errors asks for a larger bump than
  needed, never a smaller one.

## Listing the package in the index

`khora search` and `khora install <name>` find packages through the package
index, a repository of one file per package at
[codyspate/khora-index](https://github.com/codyspate/khora-index). A release
does not need the index, and the index holds no versions; listing a package
is done once, by a pull request adding `packages/<name>.toml`:

```toml
name = "shapes"
git = "https://github.com/someone/monorepo"
subdir = "packages/shapes"
description = "Shapes, their areas and their perimeters"
license = "MIT"
keywords = ["geometry"]
owners = ["someone"]
```

`khora publish` prints a starting entry for a package the index does not list
yet. The index's checks hold an entry to the rules: the name is the package's
own `[package] name` and a valid module name, not `std` or `khora`, and not
confusable with a listed name; the repository answers; and at least one
version tag carries a manifest with that name, `publish = true`, and the
tag's version. Its `POLICY.md` covers names, ownership and transfers.

## Moved and deleted tags

A published tag is never moved. A dependent's lockfile recorded the commit,
so its builds keep using the old commit, and the next resolution that reads
the tag stops and says the tag moved. Release a new version instead. A
deleted tag leaves locked builds working while the commit can still be
fetched; a new resolution that needs it fails and lists the versions that
remain.
