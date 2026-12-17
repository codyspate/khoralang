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
package's own manifest sits in — and which release or commit to take. A
package released with version tags is named by `version`; see
[versions](/docs/reference/modules-and-packages/#versions). The packages
below carry no version tags, so they are named by `rev`, at the tag of the
toolchain release they came with:

```toml
[dependencies]
postgres = { git = "https://github.com/codyspate/khoralang", rev = "v0.4.0", subdir = "packages/postgres" }
```

`khora.lock` records the commit each dependency resolved to, so a build stays
reproducible even when the revision is a branch name. **Pin the tag of your
toolchain's release** — `rev = "v0.4.0"` for a published 0.4.0 toolchain, or
`rev = "v0.4.0-rc.2"` for that published candidate — because `main` moves
ahead of the compiler you have, and a package from a newer commit may use
`std` that yours lacks. These tags must exist on the release page before the
corresponding example can be installed. `khora install <url> --rev <tag>
--subdir <dir>` writes the line for you. The full set of dependency keys is in
[the manifest reference](/docs/reference/manifest/).

There is no registry server: a repository is the source, and its tags are the
versions. A monorepo of packages works because `subdir` exists.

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

Each of the five is depended on the same way, with `git` and `subdir`; not
having a page here is a gap in this section rather than a difference in how the
package is used.

## These are not covered by the language's compatibility promise

[Compatibility](/docs/reference/compatibility/) is a statement about the
language and `std`. A package in this repository is versioned with the
compiler for convenience, not as a promise: it can break between releases when
the protocol underneath it changes, and the reason to keep it out of `std` is
exactly that it might need to.

`postgres` has a page here, and the honest list of gaps is at the bottom of it.
For `ai` and `otlp` that list is in the source linked above.
