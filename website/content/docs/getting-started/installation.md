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
the release page. If you have 0.4.0 installed, start with
[Upgrading from 0.4.0](#upgrading-from-040).

Reading this as an AI agent? [llms.txt](/llms.txt) is the index and [llms-full.txt](/llms-full.txt) is the whole documentation in one file.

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

If it answers that `khora` is not found, the installer had nowhere to put it on
your `PATH`: it adds a line to whichever of `~/.profile`, `~/.bashrc` and
`~/.zshrc` exist, and creates none of them. It then prints the line to add
yourself.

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
so it describes what a build here would use. A dependency taken by `version`
is listed under that version, with its commit in the package URL; one taken by
`rev` is listed under the commit. Pass
[`--locked`](/docs/reference/modules-and-packages/#--locked) to refuse a stale
lockfile instead of absorbing the difference.

## Linux system requirements

There are two Linux builds, and the installer picks the one that runs on your
machine:

- **glibc** — for distributions with glibc 2.39 or newer. It is dynamically
  linked, and so are the programs it builds.
- **musl** — for Alpine and anything else built on musl, and for a glibc older
  than 2.39. It is a single static executable that needs no C library, and it
  builds static programs.

| distribution | C library | the build it gets |
| --- | --- | --- |
| Ubuntu 24.04 LTS | glibc 2.39 | glibc |
| Debian 13 (trixie) | glibc 2.41 | glibc |
| Debian 12 (bookworm) | glibc 2.36 | musl |
| Ubuntu 22.04 LTS | glibc 2.35 | musl |
| RHEL 9 and rebuilds | glibc 2.34 | musl |
| Alpine | musl | musl |

The installer reads `ldd --version` to choose: glibc's names its version, and
musl's names musl. On a machine with no `ldd`, it looks for the C library's own
loader instead. When a glibc is too old, one line of its output says that it
took the musl build. `khora toolchain install` and `khora toolchain update`
apply the same rule, so the toolchain a project pins runs wherever the
installer's did. A `khora` that is itself the musl build keeps fetching musl
builds, on any glibc.

To choose a build yourself, name it:

```bash
curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh | sh -s -- --target x86_64-unknown-linux-musl
```

`--target` names one of the published builds and skips detection; anything else
is refused with the list. The `KHORA_INSTALL_TARGET` variable does the same, for
the installer and for `khora toolchain install`. The glibc build is refused
where the glibc is too old for it, named or not. Run the installer with
`--print-target` to see what it would choose.

### Why the glibc build needs glibc 2.39

A glibc program cannot run against a library older than the one it was compiled
against. The release is built on Ubuntu 24.04, so the published
`x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu` builds require
**glibc 2.39 or newer**. Check yours with:

```bash
ldd --version | head -1
```

The dynamically linked programs that build makes follow the same rule: one
built on Ubuntu 24.04 does not start on Debian 12. A [static
executable](/docs/deployment/supported-targets/#static-executables-musl) runs on
both.

### Debian 12, Ubuntu 22.04 and RHEL 9

With the musl build on these systems, `khora build`, `run`, `check`, `test` and
the language server work as they do elsewhere. A build needs `gcc` and nothing
else: the C library it links is in the toolchain. What differs from the glibc
build:

- **Programs are static executables**, linked against musl. They run on any
  Linux of the same architecture, this one included.
- **No shared libraries.** `khora build --lib` is refused, because the library
  would hold a second C library in the process that loads it. For one, use a
  machine with glibc 2.39 or newer, or [build the compiler from
  source](#build-the-compiler-from-source) here.
- **Native libraries have to be built for musl.** The ones the distribution
  packages are built against its glibc and are not used.
- **Names are resolved from `/etc/hosts` and DNS only.** `nsswitch.conf` is not
  read, so a name that only LDAP or mDNS knows is not found.

Outbound TLS uses the machine's certificates, as the glibc build does. The
memory allocator is the same one in both builds, and so is speed, to within
about a tenth in compiling a package and in running programs that allocate
heavily. [Static executables](/docs/deployment/supported-targets/#static-executables-musl)
has each of these in full.

Khora 0.4.0 and earlier have no musl build, so the installer and `khora
toolchain install` refuse those versions on a glibc older than 2.39, before
downloading anything.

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
| Debian / Ubuntu | `sudo apt install gcc libc6-dev` |
| Fedora / RHEL | `sudo dnf install gcc` |
| Arch | `sudo pacman -S gcc` |
| openSUSE | `sudo zypper install gcc` |
| Alpine | `apk add clang lld` |
| Windows | [LLVM](https://releases.llvm.org) with the Visual Studio Build Tools, or the Build Tools with their **C++ Clang Compiler for Windows** component, below |

On Linux and macOS any of `clang`, `cc` or `gcc` will do as the driver; on Alpine the driver also needs a linker beside it, which `lld` is.

Windows needs `clang` specifically: the **Desktop development with C++** workload does not install it by itself, and MSVC's own `cl.exe` is not a substitute, because the driver is what locates the C runtime and system libraries. This installs the workload and its Clang component:

```powershell
winget install Microsoft.VisualStudio.2022.BuildTools --override "--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended --add Microsoft.VisualStudio.Component.VC.Llvm.Clang"
```

If the Build Tools are already installed, add the **C++ Clang Compiler for Windows** component in the Visual Studio Installer instead. Either way, build from the **x64 Native Tools Command Prompt for VS 2022**, which has that `clang` on its `PATH`. The other developer prompts set up 32-bit tools by default, and Khora builds 64-bit programs.

The installer installs none of this. When there is no linker, the last thing it prints is the command for your system, and `khora build` prints the same one. On a distribution neither knows, they ask for `clang` or `gcc` from your package manager.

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
release candidates are left out.

`khora toolchain` and `khora new` are always answered by the `khora` on your
`PATH`, whichever toolchain is your default and whatever the project pins. No
`khora` command replaces that one: a toolchain it installs goes beside it. The
installer does.

### Running the installer again

The installer replaces the `khora` on your `PATH`, together with the `std` and
the other files of its release, and nothing else:

- **Every other toolchain stays**, and so do the package store and the build
  cache.
- **The version it replaces is kept as a toolchain**, so a project pinned to it
  still builds. `khora toolchain remove <version>` deletes it. This applies in
  the directory Khora keeps its toolchains in; with `--to` naming another one,
  the installer prints the `khora toolchain install` that fetches the version
  it replaced.
- **Your default is cleared**, so `khora --version` outside a pinned project is
  the version the installer printed. If you had another default, it prints the
  `khora toolchain default` command that selects it again.

If any step fails, what was installed before is put back. A run that is killed
outright cannot do that; run the installer again, and it repairs the install and
names the directory that was left.

### Upgrading from 0.4.0

**Run the installer first**, before changing a project's pin. A toolchain
installed any other way goes beside 0.4.0, and the `khora` on your `PATH` stays
0.4.0:

```bash
curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh | sh
khora --version
```

For a release candidate, use the [`--pre` form](#release-candidates) of the same
command. 0.4.0 is kept as a toolchain, and projects that pin it still build
with it.

Until the installer has run, 0.4.0 answers these commands itself, even in a
project pinned to a newer version:

| Command | With 0.4.0 on the `PATH` |
| --- | --- |
| `khora update` | Installs the newest stable release and makes it the default. In a project pinned to a 0.5.0 candidate, that moves every unpinned directory to 0.4.0; it does not touch the project's dependencies |
| `khora new` | Writes a pin for 0.4.0, whatever your default is |
| `khora toolchain update` | `error: unrecognized subcommand 'update'` |
| `khora build app`, and any command given a project's path | Goes to the version the directory you are in pins, or else to your default, and that version hands it on to the one `app/khora.toml` pins if it is 0.5.0-rc.4 or later. If it is older, or there is neither a pin nor a default, `app`'s pin is ignored |

If `khora update` has moved your default, running the installer clears that
too. Then move the project's `[toolchain] version`, and the `rev` or `version`
of any [package from the Khora repository](/docs/packages/).

**To go back to 0.4.0**, restore the pin, the sources and `khora.lock` from
version control. 0.4.0 refuses a lockfile that a newer toolchain has written.
A command that fails does not rewrite one whose dependencies you have not
changed; see [the lockfile](/docs/reference/modules-and-packages/#the-lockfile).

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

The pin that counts is the one of the project you name: `khora build app` uses `app`'s, from whichever directory you run it. A command that names no project uses the working directory's. [How the pin is found](/docs/reference/manifest/#how-the-pin-is-found) has the details.

`latest` and `latest.rc` are accepted in place of a version, and mean the newest toolchain installed on this machine, release candidates excluded or included. They resolve whenever they are read, so they are not reproducible — write a version for a project you want built the same way twice.

That makes the compiler version part of the reproducible project configuration:

```bash
khora toolchain which
```

shows which version the current directory selects, and `khora toolchain which app` which one `app` does. It exits with status 1 when that version is not installed.

## Uninstall

Two steps, which the installer also prints when it finishes:

1. Delete the directory it installed into, `~/.khora` by default. It holds every
   toolchain, the package store and the build cache.
2. Delete the `PATH` line it added. In `~/.profile`, `~/.bashrc` and `~/.zshrc`
   it ends in `# added by the Khora installer`; one written by an older
   installer has the comment `# Added by the Khora installer` on the line above
   it.

```bash
rm -rf ~/.khora
grep -in "added by the Khora installer" ~/.profile ~/.bashrc ~/.zshrc
```

On Windows the entry is in your user `PATH`, and the installer prints the
PowerShell command that takes it out.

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
curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh | sh -s -- --version 0.5.0-rc.4
```

A candidate has its own version and pin, such as `0.5.0-rc.4`: use it in an
application manifest's `[toolchain] version` for candidate testing, and pin
packages from the same release tag.
`--version` takes the version without the leading `v`, and works for any published release, candidate or not.

On Windows PowerShell, `installrc.ps1` is `install.ps1` with prereleases allowed — PowerShell cannot pass an argument to a script piped into `iex`, so the option is a second file rather than a flag:

```powershell
irm https://raw.githubusercontent.com/codyspate/khoralang/main/installrc.ps1 | iex
```

With Khora 0.5 or later on your `PATH`, the toolchain commands can also include prereleases. From 0.4.0, run the installer as above instead; see [Upgrading from 0.4.0](#upgrading-from-040):

```bash
khora toolchain install --pre
khora toolchain update --pre
```

`--pre` means prereleases are eligible; it does not prevent the tool from selecting a newer stable release. Release candidates have their own immutable version numbers such as `0.2.0-rc.1` and are not promoted in place.

A project built with a candidate pins it by its full name. `khora new` writes the pin for the `khora` on your `PATH`, which is the one the installer put there and not your default toolchain:

```toml
[toolchain]
version = "0.5.0-rc.4"
```

When you are ready to write code, continue with [Your first Khora project](/docs/getting-started/first-project/).
