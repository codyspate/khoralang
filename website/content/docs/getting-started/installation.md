---
title: Installation
sidebar:
  order: 1
---

Install the Khora toolchain once, then use `khora` to manage compiler versions for all of your projects. There is no separate version manager to install.

These `next` pages describe 0.5.0. Until 0.5.0 is on the release page, the
installer selects 0.4.0, the newest stable release, and the v0.4 pages, in the
version menu, describe 0.4.0 exactly. To test a 0.5.0 release candidate, use the
[release-candidate instructions](#release-candidates) once the candidate is on
the release page.

Reading this as an AI agent? [/llms.txt](/llms.txt) is the index and [/llms-full.txt](/llms-full.txt) is the whole documentation in one file.

## Install Khora

On macOS or Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh | sh
```

The script needs `curl` or `wget`, `tar`, and CA certificates. A desktop or a
CI runner has them; a slim container image often does not — on
`debian:*-slim`, `apt-get install -y curl ca-certificates` first.

Running it as `root`, in a `Dockerfile` or a CI step, is supported.

On Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/codyspate/khoralang/main/install.ps1 | iex
```

The installer downloads the build for your platform, verifies it against the published checksum, and installs it under `~/.khora` — or under `$KHORA_HOME` when that variable is set, which is also where every later `khora` command looks for toolchains. The installer prints the directory it used. It does not compile Khora from source and does not require administrator access.

Verify the installation:

```bash
khora --version
```

Then continue with [Getting Started](/docs/getting-started/) or [Your first Khora project](/docs/getting-started/first-project/).

## Verify what you downloaded

Every archive is published with a `.sha256` beside it, and the installer checks
it. If you fetched an archive by hand, the release page lists both, at

```text
https://github.com/codyspate/khoralang/releases/download/v<version>/khora-<version>-<target>.tar.gz
https://github.com/codyspate/khoralang/releases/download/v<version>/khora-<version>-<target>.tar.gz.sha256
```

(`.zip` on Windows), and you check it the same way:

```bash
sha256sum -c khora-0.5.0-x86_64-unknown-linux-gnu.tar.gz.sha256
```

A checksum says the bytes are the ones that were published. It does not say who
published them, and anybody who can replace the archive can replace the
checksum next to it. For that, every archive also carries **build provenance**:
a signed statement, made by GitHub during the release run, of which workflow in
which repository at which commit produced that exact file. Checking it needs
the GitHub CLI signed in to any account (`gh auth login`):

```bash
gh attestation verify khora-0.5.0-x86_64-unknown-linux-gnu.tar.gz   --repo codyspate/khoralang
```

There is no maintainer key to trust and none to leak. The signing identity is
the release workflow's own, which is also why nothing is published from
anybody's workstation.

## What is in the toolchain

Each release includes a **bill of materials** as `khora-<version>.cdx.json`, in
CycloneDX 1.5, listing every Rust crate compiled into the toolchain with its
version and license, the pinned LLVM, and the Rust toolchain that built it.
Dependency scanners read it directly.

That document is about the *compiler*. For the other question — what does the
program I am building pull in — `khora sbom` renders the same format from your
package's own resolution:

```bash
khora sbom --out my-app.cdx.json
```

It is rendered from the resolution rather than from a lockfile read off disk,
so it describes what a build here would use. Pass `--locked` to refuse a stale
lockfile instead of absorbing the difference.

## Linux system requirements

There are two Linux builds, and the installer picks the one for your C
library:

- **glibc** — Ubuntu, Debian, Fedora, RHEL and most other distributions. This
  build is dynamically linked against glibc and needs a recent one, below.
- **musl** — Alpine, and anything else built on musl. This build is a single
  static executable that needs no C library at all, so it has no version
  floor.

The installer reads `ldd --version` to tell them apart: glibc's names glibc,
and musl's names musl. On a machine with no `ldd`, it looks for the C
library's own loader instead. To choose a build yourself, name it:

```bash
curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh | sh -s -- --target x86_64-unknown-linux-musl
```

`--target` (or the `KHORA_INSTALL_TARGET` variable) names one of the published
builds and skips detection; anything else is refused with the list. Run the
installer with `--print-target` to see what it would choose.

### The glibc build needs glibc 2.39

A glibc program cannot run against a library older than the one it was
compiled against. The release is built on Ubuntu 24.04, so the published
`x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu` builds require
**glibc 2.39 or newer**.

That is a real constraint and not a rounding error. Distributions in wide use
today are on both sides of it:

| distribution | glibc | the published build |
| --- | --- | --- |
| Ubuntu 24.04 LTS | 2.39 | runs |
| Debian 13 (trixie) | 2.41 | runs |
| Debian 12 (bookworm) | 2.36 | does not run |
| Ubuntu 22.04 LTS | 2.35 | does not run |
| RHEL 9 and rebuilds | 2.34 | does not run |
| Alpine, and anything on musl | not glibc | gets the musl build instead |

`install.sh` checks this before it downloads anything, and refuses with the two
numbers rather than installing a toolchain that cannot start. If you are on a
distribution below the line, there are three ways forward:

- **install the musl build**, with `--target x86_64-unknown-linux-musl` (or
  `aarch64-…`) as above. It needs no C library, so it runs on any glibc. The
  programs it builds are static executables linked against musl rather than
  your glibc, with the [costs and
  exclusions](/docs/deployment/supported-targets/#static-executables-musl)
  that brings, and `--lib` is not available from it: a library from the musl
  build would need a musl machine to be loaded by;
- a newer distribution, including a container built on one;
- [building from source](#build-the-compiler-from-source), which links the
  compiler against the glibc you have.

This is about the toolchain. The programs it builds can avoid the question
entirely: a [static executable](/docs/deployment/supported-targets/#static-executables-musl)
runs on Alpine and older distributions alike.

Check yours with:

```bash
ldd --version | head -1
```

This is a property of the *toolchain*, not of the programs you compile with it:
a program built by Khora is linked against the machine that built it, so
building on Ubuntu 24.04 and deploying to Debian 12 has the same problem for
the same reason. [Containers](/docs/deployment/containers/) says to use the
same base image in both stages, which is that advice.

### Alpine

The musl toolchain is published from Khora 0.5.0. The same command installs
it:

```bash
apk add curl clang lld
curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh | sh
```

`clang` and `lld` are the [linker requirement](#system-linker-requirement);
Alpine's `clang` package brings no linker of its own, so `lld` is needed too.

On Alpine, **`khora build` with no `--target` produces a static executable**:
the program, the Khora runtime and musl's C library in one file, which runs in
a plain `alpine` image or an empty `scratch` one with nothing installed. It is
position-independent, so the kernel loads it at a random address, as it does a
glibc program. It is the same build as `--target x86_64-unknown-linux-musl`
(or `aarch64-…`) from any other Linux toolchain, and it has the same [costs
and exclusions](/docs/deployment/supported-targets/#static-executables-musl).

`khora build --lib` on Alpine builds a shared library linked against Alpine's
own musl, for a host process on the same machine: a C program can link it, or
open it at run time with `dlopen`. That
link is a dynamic one and needs gcc's start files and `libgcc_s` as well:
`apk add build-base`, without which the build stops and says so.
`--target x86_64-unknown-linux-gnu` from Alpine is not supported: that link
needs glibc's start files and libraries, which an Alpine machine does not have.

## System linker requirement

Khora compiles to native object code, so producing an executable requires the platform's linker, C runtime, and system libraries. You do **not** need to install LLVM separately; LLVM is linked into the Khora compiler rather than invoked as an external program.

| Platform | Linker/toolchain |
| --- | --- |
| macOS | `xcode-select --install` |
| Debian / Ubuntu | `apt install clang` or `apt install build-essential` |
| Fedora / RHEL | `dnf install clang` or `dnf install gcc` |
| Alpine | `apk add clang lld` |
| Windows | [LLVM](https://releases.llvm.org), or the Visual Studio Build Tools with the **C++ Clang tools for Windows** component |

On Linux and macOS any of `clang`, `cc` or `gcc` will do as the driver; on Alpine the driver also needs a linker beside it, which `lld` is. Windows needs `clang` specifically: the **Desktop development with C++** workload does not install it by itself — its **C++ Clang tools for Windows** component is separate — and MSVC's own `cl.exe` is not a substitute, because the driver is what locates the C runtime and system libraries. Installing LLVM is the shorter route.

The installer checks for a usable linker and tells you if one is missing.

## Update and manage toolchains

Use `khora` itself to install and switch compiler versions:

```bash
khora toolchain update            # install the newest release and use it
khora toolchain install 0.5.0     # install a particular release
khora toolchain default 0.1.0     # select an installed release as the default
khora toolchain list              # list installed toolchains
khora toolchain which             # show the version selected here and why
```

Updating does not remove the version it replaces, so rolling back is a toolchain selection rather than a reinstall.

"Newest" means the highest version number among the published releases, not the
one published most recently, so a fix released for an older line never
replaces a newer release; the installers choose the same way. Without `--pre`,
release candidates are left out. `khora toolchain update` is run by the
`khora` the installer put on your path, whichever toolchain is your default,
so if that came from an installer older than this release, which took the
release listed first, run the installer again.

`khora toolchain install` makes the release it installs your default when you
have none yet, unless that release is older than the toolchain you are running:
`khora toolchain install` on a release candidate fetches the newest stable
release, which is older, and leaves the candidate in charge of unpinned
directories. It prints the `khora toolchain default` command that selects it.

`khora update` on its own updates a project's dependencies, not the toolchain;
see [adding and updating](/docs/reference/modules-and-packages/#adding-and-updating).
Run with `--pre`, or outside any project, it updates the toolchain and
prints a note naming `khora toolchain update`. In a project pinned to a
toolchain older than 0.5, where `update` meant the toolchain's update,
`khora update` is refused rather than handed to that toolchain: run
`khora toolchain update`, or move the pin to 0.5 or later to update
dependencies.

## Pin a project to a compiler version

Every project says which compiler builds it, in `khora.toml`:

```toml
[toolchain]
version = "0.5.0"
```

**The field is required.** A project without it stops with a message carrying the two lines to add — the version, the quoting and the table name are not things anybody should have to guess.

A project pin takes precedence over your machine default. If the pinned version is not installed, Khora stops rather than silently building the project with a different compiler.

`latest` and `latest.rc` are accepted in place of a version, and mean the newest toolchain installed on this machine, release candidates excluded or included. They resolve whenever they are read, so they are not reproducible — write a version for a project you want built the same way twice.

That makes the compiler version part of the reproducible project configuration:

```bash
khora toolchain which
```

shows which version the current directory selects.

## Uninstall

The default installation lives under `~/.khora`. If you no longer want Khora installed, remove that directory and remove any Khora path entry you added manually.

## Build the compiler from source

Building from source is for contributing to Khora itself, testing compiler changes, or working on a platform without a published toolchain artifact. Application developers normally use the installer above.

Requirements are Git, Rust 1.97 or later, and LLVM 22.1.8 for native code generation.

```bash
git clone https://github.com/codyspate/khoralang.git
cd khoralang
sh scripts/setup-llvm.sh
cargo build -p khora-cli --features llvm
cargo build -p khora-rt
```

`scripts/setup-llvm.sh` installs or locates the pinned LLVM version and writes the machine-specific Cargo configuration needed by the backend.

You can register a compiler you built locally as a Khora toolchain:

```bash
khora toolchain link 0.5.0 target/debug/khora
```

## Release candidates

If you intentionally want to test a release candidate, opt into prerelease versions explicitly. **A candidate can be installed only once the release page lists it.** Check that page for the current candidate before using a pinned command.

On macOS or Linux, choose the newest published version including candidates, or select a candidate by name:

```bash
curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh | sh -s -- --pre
curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh | sh -s -- --version 0.5.0-rc.1
```

A candidate has its own version and pin, such as `0.5.0-rc.1`: use it in an
application manifest's `[toolchain] version` for candidate testing, and pin
packages from the same release tag.
`--version` takes the version without the leading `v`, and works for any published release, candidate or not.

On Windows PowerShell, `installrc.ps1` is `install.ps1` with prereleases allowed — PowerShell cannot pass an argument to a script piped into `iex`, so the option is a second file rather than a flag:

```powershell
irm https://raw.githubusercontent.com/codyspate/khoralang/main/installrc.ps1 | iex
```

After a Khora toolchain is installed, the normal toolchain commands can also include prereleases:

```bash
khora toolchain install --pre
khora toolchain update --pre
```

`--pre` means prereleases are eligible; it does not prevent the tool from selecting a newer stable release. Release candidates have their own immutable version numbers such as `0.2.0-rc.1` and are not promoted in place.

A project built with a candidate pins it by its full name — `khora new` writes the pin for whichever compiler ran it:

```toml
[toolchain]
version = "0.5.0-rc.1"
```

When you are ready to write code, continue with [Your first Khora project](/docs/getting-started/first-project/).
