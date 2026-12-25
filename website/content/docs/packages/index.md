---
title: Packages
description: What ships alongside the language, and how a manifest names it.
---

Khora's standard library holds the contracts that two pieces of software must
agree on: `Db`'s shape, the trace vocabulary, the row and cell types a result
set is made of. **The things that speak a protocol are packages**, because a
protocol is versioned by somebody else and a release schedule that is not
Khora's should not be able to hold up a compiler release.

That split is settled in [the ecosystem design
note](https://github.com/codyspate/khoralang/blob/main/docs/design/ecosystem.md),
and it means a real program reaches for packages early. These pages document
the ones maintained in the Khora repository.

## Naming one in a manifest

A dependency names where it lives — a repository, and the directory the
package's own manifest sits in — and which release to take; see
[versions](/docs/reference/modules-and-packages/#versions). Each package
below is released under a version of its own, tagged
`packages/<directory>/v<version>`, and listed in the package index, so its
name is enough:

```bash
khora install postgres
```

which writes

```toml
[dependencies]
postgres = { git = "https://github.com/codyspate/khoralang", version = "0.2.0", subdir = "packages/postgres" }
```

**Ask for the version released with your toolchain**, because a release made
with a newer toolchain may use `std` that yours lacks:

| Package | Directory | With Khora 0.5 | With Khora 0.4 |
| --- | --- | --- | --- |
| `ai` | `packages/ai` | `0.2` | `0.1` |
| `otlp` | `packages/otlp` | `0.2` | `0.1` |
| `postgres` | `packages/postgres` | `0.2` | `0.1` |
| `prometheus` | `packages/prometheus` | `0.1` | — |
| `plugin_host` | `packages/plugin-host` | `0.1` | — |

The 0.5 versions are tagged when Khora 0.5.0 is released. **Until then, with a
release candidate, install a package by the candidate's own tag**, here for a
`0.5.0-rc.5` toolchain:

```bash
khora install postgres --rev v0.5.0-rc.5
```

which writes `rev = "v0.5.0-rc.5"` in place of `version`. Without `--rev` it
takes the newest release, the one for Khora 0.4, which a candidate may be unable
to compile. `khora.lock`
records the commit each dependency resolved to, so a build stays reproducible
whatever is tagged later. The full set of dependency keys is in [the manifest
reference](/docs/reference/manifest/).

There is no registry server: a repository is the source, and its tags are the
versions. A monorepo of packages works because `subdir` exists, and its
packages' tags carry the directory.

## What is here

- **[`postgres`](/docs/packages/postgres/)** — a PostgreSQL client that speaks
  the wire protocol directly, with no `libpq` to install. Documented here.
- **`ai`** — the effect a caller names when it wants model inference, so the
  provider stays the caller's choice. It declares `LLMService` and `extract`
  and implements no provider: there is no HTTP and no tokenizer in it, and a
  handler supplies those. **No page here yet** — read
  [`packages/ai/src/llm.kh`](https://github.com/codyspate/khoralang/blob/main/packages/ai/src/llm.kh),
  whose module comment is the documentation.
- **`otlp`** — an exporter for the trace vocabulary in `std::trace`, over
  OTLP/HTTP JSON. **No page here yet** — read
  [`packages/otlp/README.md`](https://github.com/codyspate/khoralang/blob/main/packages/otlp/README.md).
- **[`plugin_host`](/docs/packages/plugin-host/)** — loads and calls
  sandboxed [plugins](/docs/deployment/plugins/), each under a grant of its
  own. Links a native library, published with each release, that the
  toolchain does not carry. Documented here.
- **[`prometheus`](/docs/packages/prometheus/)** — counters, gauges and
  histograms, served for Prometheus to scrape on a route of the service's own
  router. Documented here.

Each of the five is depended on the same way, with `git`, `subdir` and
`version`; not having a page here is a gap in this section rather than a
difference in how the package is used.

## These are not covered by the language's compatibility promise

[Compatibility](/docs/reference/compatibility/) is a statement about the
language and `std`. A package in this repository is versioned on its own:
its version says what changed in the package, by the same rule any
package's does, and a new line (`0.1` to `0.2`) can break code when the
protocol underneath it changes. Keeping it out of `std` is what lets it.

`postgres` has a page here, and the honest list of gaps is at the bottom of it.
For `ai` and `otlp` that list is in the source linked above.
