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

It reads the manifest **at the commit being tagged**, after workspace
inheritance, because that is what a resolver reads. Then it checks, and lists
every problem it finds rather than stopping at the first:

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
  line, and the first release on a line is `x.0.0` (`0.y.0` before 1.0). At
  `0.0.z`, where every version is a line of its own, it is newer than every
  `0.0` release;
- no dependency is a `path` one; [Members that depend on each
  other](#members-that-depend-on-each-other) has what to do instead. A `rev`
  dependency is allowed, with a warning;
- the public API and the dependencies, compared with the previous release
  (below);
- `khora check`, `khora fmt --check` and `khora test` pass, and every source
  file reads as `khora doc` needs;
- the package can be imported by its name: every module under `src` that
  exports something is `module <name>` or `module <name>::...`. A dependent
  compiles only those, so after renaming a package its `module` lines have to
  follow. `khora check` warns about the same thing in a package that says
  `publish = true`;
- a program that does nothing but depend on the package compiles.

When everything passes, it runs `git tag -a <tag>` on the commit and
`git push origin <tag>`. A dry run prints those two commands instead. A tag
that fails to push is deleted again. If a run is interrupted between the two,
the tag is only on your machine: the next run says so, and to delete it with
`git tag -d <tag>`.

### What is checked is the commit

The last three run on a copy of the commit, made in the temporary directory
and removed afterwards, not on your working tree. A run that is interrupted
leaves it there, as `khora-publish-<number>`. The copy is what a dependent
fetches, so:

- **A file git ignores is not in it.** A generated source file has to be
  committed for the package to compile, and so does data a test reads. When a
  check fails, the refusal names the `.kh` files in the package that git ignores.
- **Tests run inside the copy of the package**, so a relative path in a test is
  relative to the package's directory. What they build is not left in yours.
- **The rest of the repository is in it**, and nothing outside the repository
  is, submodules included.

The program that depends on the package is resolved without your `khora.lock`,
as a new dependent's would be: with the lowest versions your requirements
allow. If the package calls something its dependency added in 1.3 and asks for
`"1.1"`, this is the check that fails; raise the requirement. It also leaves
out `src/bin`, which a library module cannot import from.

The copy is a checkout of one commit of the whole repository, and the tests are
compiled afresh in it, so a publish takes longer than running the same checks
in the working tree.

## Members that depend on each other

A `path` dependency is refused, also one on another member of the same
workspace. To release two members where `report` uses `core`:

1. Release `core`: `khora publish --path packages/core`.
2. In `packages/report/khora.toml`, depend on that release rather than on the
   directory:

   ```toml
   [dependencies]
   core = { git = "https://github.com/someone/monorepo", subdir = "packages/core", version = "0.3" }
   ```

3. Run `khora check`, commit the manifest and `khora.lock`, push, and release
   `report`.

This has two consequences in the workspace. `report` is built against the
released `core` and not the one beside it, so a change to `core` reaches
`report` when it is released and the requirement is raised. And a workspace is
one dependency graph, where a name means one package: every member that uses
`core` has to ask for it the same way, or the workspace stops resolving, naming
the two that disagree.

To change both together, put `path` back in every member that uses `core` while
you work. Before releasing, release `core` first and return to `version`. Two
packages that always change together may be better as one package with two
modules.

## The API check

The previous release is the newest tag on the new version's line that is not
newer than it (for the first release of a line, the newest before it). Its
public API and the commit's are read the way `khora doc` reads them, from every
file a dependent compiles on any platform: each module under the package's
name, inside `src` or beside it, except programs in `src/bin`. They are
compared item by item:

```text
  public API since 1.2.0 (`packages/shapes/v1.2.0`):
    - removed  shapes::lib::function name
               was: pub fn name() -> String
    + added    shapes::lib::function perimeter
  the smallest version these changes allow: 2.0.0
  refused: 1.3.0 is too small a step: it breaks code written against 1.2.0: removed `shapes::lib::function name`. The smallest version that allows it is 2.0.0
```

**What breaks code written against the previous release:** a public item or a
trait implementation removed, a signature changed (a parameter, a return type, a `raises` row, a
capability in a `with` row), a name in a signature that means another
declaration (`Length` imported from `feet` rather than from `meters`), a
capability added to or removed from a `row` that is public or that a public
signature names (every function written `with` it requires the new set), an
item that becomes `unstable`, a case added
to a variant type (a `match` without a catch-all stops being exhaustive),
an operation added to an effect or a function added to a trait (every
handler or implementor has to write it), and a trait function that loses its
default body (an implementor that relied on it has to write it). Anything else
added breaks nothing, a whole new type, trait or effect included, and neither
does renaming an import, moving an `impl` to another file, or taking `unstable`
off an item.

**So does a dependency that moves to another line**, from `"1.1"` to `"2.0"`,
to another repository, between a `version` and a `rev`, or from one `rev` to
another. A program holds one
version of each package, so one that also uses the dependency's 1.x stops
resolving when it takes your release, whether or not your own API mentions the
dependency. Raising a minimum on the same line breaks nothing, and neither does
removing a dependency.

A pre-release is compared with the release before it, never with an earlier
pre-release: `1.3.0-rc.2` is held to what `1.2.0` offered, as `1.3.0` is, and
not to what `1.3.0-rc.1` offered, which promised nothing.

The smallest version allowed follows the rule a requirement reads by. From
1.0 on, a breaking change needs a new major and an addition a new minor.
Before 1.0 everything moves down one place: a breaking change needs a new
`0.minor`, and an addition is allowed in a patch. A release on the same line
smaller than that is refused, naming each breaking item. There is no
override: the fix is the right version number. A release that starts a new
line may change anything. If this toolchain cannot read the previous release's
source, only a release that starts a new line is allowed.

What the check cannot see:

- **A behavior change behind an unchanged signature.** That is yours to
  judge, and a bug fix that changes what a reasonable program observes is
  still a breaking change.
- **A dependency added.** A program that already uses another line of that
  package cannot take your release. Nothing in your package says whether there
  is one.
- **Another platform's build.** `khora check` and `khora test` run for the
  platform you publish from. The API comparison covers the files of all of
  them (`socket_windows.kh`), but nothing compiles the others.
- **A public constant with no type.** `pub const LIMIT = 7;` passes, and no
  other module can use it. Write the type: `pub const LIMIT: Int = 7;`.
- **A signature only written differently**, such as a parameter renamed or a
  row reordered, a record that gained a field, and a public constant given
  another value: the text changed, so it is reported as a change. Each of
  these errors asks for a larger bump than needed, never a smaller one.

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
