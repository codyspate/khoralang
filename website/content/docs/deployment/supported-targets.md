---
title: Supported targets
sidebar:
  order: 1
---

A platform is in one of three states here, and the words mean this:

- **supported** — the toolchain builds, links, tests, and releases artifacts for the target;
- **experimental** — important pieces work, but production support is not yet promised;
- **emission-only** — LLVM can emit the object/module format, but the runtime/linker/deployment path is incomplete.

The website must never describe emission-only support as deployable platform support.

## What is supported

Six toolchains, and they are exactly the ones the release workflow builds, packages, and then uses to compile a program before publishing:

| triple | state | |
| --- | --- | --- |
| `x86_64-unknown-linux-gnu` | supported | on glibc 2.39 or newer — [see below](#the-linux-build-needs-glibc-239) |
| `aarch64-unknown-linux-gnu` | supported | on glibc 2.39 or newer — Graviton, Ampere, arm64 containers |
| `x86_64-unknown-linux-musl` | supported | [Alpine](#the-toolchain-on-alpine), and any glibc older than 2.39 |
| `aarch64-unknown-linux-musl` | supported | the same, on arm64 |
| `x86_64-pc-windows-msvc` | supported | |
| `aarch64-apple-darwin` | supported | |

A release is not published unless each of them has produced an artifact, unpacked it somewhere else, and built and run a program with it. That test is the reason this list is short: it is what has actually been done, not what is expected to work.

Every Linux toolchain also builds **static executables** for two targets, wherever it runs:

| triple | state | |
| --- | --- | --- |
| `x86_64-unknown-linux-musl` | supported | `khora build --target x86_64-unknown-linux-musl` |
| `aarch64-unknown-linux-musl` | supported | `khora build --target aarch64-unknown-linux-musl` |

[Static executables](#static-executables-musl) below says what one is and what it costs.

**Everything else is out of scope for this release**, which is a statement about what is promised rather than a prediction about what would happen if you tried:

- **A glibc program from the Alpine toolchain** (`--target x86_64-unknown-linux-gnu` on Alpine). The link needs glibc's start files and libraries, and an Alpine machine has none.
- **Windows on arm64**, and **Linux on arm64 from a Windows or macOS toolchain**, are not built or tested.
- **Cross-compiling a dynamically linked program** — `aarch64-unknown-linux-gnu` from an x86-64 machine, or anything for Linux from a Mac — is not supported. The compiler can emit for another target, and `KHORA_TARGET` will verify its code generation, but the link needs that target's glibc and nothing supplies it. Static musl executables are the exception: either Linux toolchain builds them for either architecture.
- **WebAssembly, and Cloudflare Workers with it**, are not a target of this release. See below.

## Static executables (musl)

`khora build --target <arch>-unknown-linux-musl` links the program, the Khora
runtime and the musl C library into one statically linked executable. It has
no dynamic loader and needs no C library on the machine that runs it, so it
runs on any Linux kernel of that architecture: Alpine, a distroless `static`
image, or an empty `scratch` container — [Containers](/docs/deployment/containers/#a-static-binary-in-a-scratch-image)
has a Dockerfile. It is a static PIE: position-independent, and relocated by
its own start code, so the kernel loads it at a random address as it does a
dynamically linked program.

What a build needs:

- **A Linux toolchain.** It carries the musl runtime and C library for both
  architectures in its `targets/` directory, so nothing is downloaded.
- **A C compiler driver**, as for any build. For the machine's own
  architecture `clang` or `gcc` will do. On Alpine, `clang` and `lld`: the
  `clang` package there has no linker of its own.
- **For the other architecture, `clang` and `ld.lld`** (`apt install clang
  lld`): gcc cannot be told another target, and the system linker reads only
  its own machine's objects. Without them the build stops and says which is
  missing.

What it costs and what it excludes:

- **Size.** Everything the program uses is inside it. A release hello world
  is about 9 MB static against about 10 MB dynamic; the runtime both carry is
  most of either.
- **No `--lib`.** A shared library is loaded into a process that already has
  a C library, and a musl one inside a glibc process is two C libraries with
  different ideas of the same state. The build refuses and says so.
- **Name resolution** is musl's: `/etc/hosts`, then the servers in
  `/etc/resolv.conf`. There is no NSS, so an `nsswitch.conf` module (LDAP,
  mDNS, `systemd-resolved` over D-Bus) is not consulted. Docker writes both
  files into every container.
- **Outbound TLS** verifies against the trust store at the usual paths, as
  the dynamic build does. In an image with none — `scratch` — `client()`
  raises `TlsError::BadCertificate` before it connects; copy in a CA bundle
  (`/etc/ssl/certs/ca-certificates.crt`) or name one with `SSL_CERT_FILE`.
- **Other programs.** `std::process` runs programs that are in the image. In
  `scratch` there are none and no `/bin/sh`, so `run`, `output` and
  `checked_output` raise `ProcessError` for anything not copied in, and
  `shell` always does. A program that shells out needs a base that has the
  programs: `gcr.io/distroless/static` plus them, or `busybox`.
- **Native libraries** in `[build] link` come only from `[build]
  link-search`, as `lib<name>.a` built for musl. The machine's own library
  directories are not searched — their archives are built against its glibc
  — and a name found nowhere stops the build saying so. `m`, `pthread`, `dl`,
  `rt` and `util` are part of musl's C library and need no file.

Fibers on both backends, sockets, TLS client and server, and the standard
library's own test suite run in a static build, and the release workflow
builds and runs one with each packaged Linux toolchain before publishing.

## The toolchain on Alpine

The `*-unknown-linux-musl` toolchains run on Alpine, and `install.sh` chooses
them there. The compiler is one statically linked executable: it needs no C
library, so it also starts on any other Linux of its architecture, and
`install.sh` chooses it on [a glibc too old for the glibc
toolchain](#the-linux-build-needs-glibc-239) as well.

On Alpine, `khora build` with no `--target` builds a
[static executable](#static-executables-musl) — that is the program an Alpine
machine can run with nothing installed, and the one a `FROM alpine` image
wants. `khora check`, `test`, `run`, `fmt` and the language server behave as on
any other platform.

What a build needs is `clang` and `lld`:

```bash
apk add clang lld
```

Alpine's `clang` package brings the driver and no linker; without `lld` (or
gcc's `binutils`) the build stops and says to install it.

The compiler walks a program on a 512 MB stack on Alpine as everywhere else.
Measured with the release compiler on Alpine, a list literal of 100,000
elements checks and one of 2,000,000 does not: past the limit the compiler
stops with `thread 'khora' has overflowed its stack` and exit status 134,
which is what the glibc compiler does with the same file.

## The Linux build needs glibc 2.39

**Both `-gnu` triples mean a recent one.** The published Linux
toolchains are compiled on GitHub's Ubuntu 24.04 runners, x86-64 and arm64,
and a glibc program carries the symbol versions of the machine that
built it. The published binary asks for `GLIBC_2.39` and will not start against
anything older — not with a degraded feature, but with
`libc.so.6: version 'GLIBC_2.39' not found` on every command.

So a machine with an older glibc gets the musl toolchain, which needs no C
library:

| distribution | glibc | the toolchain `install.sh` installs |
| --- | --- | --- |
| Ubuntu 24.04 LTS | 2.39 | glibc |
| Debian 13 (trixie) | 2.41 | glibc |
| Debian 12 (bookworm) | 2.36 | musl |
| Ubuntu 22.04 LTS | 2.35 | musl |
| RHEL 9 and rebuilds | 2.34 | musl |
| Alpine, and anything on musl | not glibc | [musl](#the-toolchain-on-alpine) |

`khora toolchain install` chooses the same way, so the toolchain a project pins
is one that starts here. A release with no musl toolchain, which is 0.4.0 and
earlier, is refused on an older glibc before anything is downloaded, and an
install stops with the error if the unpacked compiler cannot run anyway.

On an older glibc the musl toolchain builds [static
executables](#static-executables-musl) with nothing but `gcc` installed, and it
builds no `--lib`: a shared library would be musl's runtime inside a glibc
process. A program that needs a shared library built from Khora, or a native
library linked from the distribution's own packages, needs a machine with glibc
2.39 or newer, or a compiler built from source on the older one.

The number is the toolchain's, and not that of the programs *you* compile. An
executable from the glibc toolchain links against the machine that built it, so
its floor is that machine's glibc —
which is why [Containers](/docs/deployment/containers/) builds and runs in the
same base image. A [static executable](#static-executables-musl) has no floor.

## The artifacts, and checking one

A published release provides one archive per triple and a checksum
beside it, named for the tag. For a release candidate, replace both `0.5.0`
strings with its full version, such as `0.5.0-rc.4`:

```text
https://github.com/codyspate/khoralang/releases/download/v0.5.0/khora-0.5.0-x86_64-unknown-linux-gnu.tar.gz
https://github.com/codyspate/khoralang/releases/download/v0.5.0/khora-0.5.0-x86_64-unknown-linux-gnu.tar.gz.sha256
```

`install.sh` and `install.ps1` fetch exactly that pair and refuse the archive if
the digest does not match. To do it by hand — in a build image that should not
pipe a script into a shell, say:

```bash
version=0.5.0
triple=x86_64-unknown-linux-gnu
base=https://github.com/codyspate/khoralang/releases/download/v$version
curl -fsSLO "$base/khora-$version-$triple.tar.gz"
curl -fsSLO "$base/khora-$version-$triple.tar.gz.sha256"
sha256sum -c "khora-$version-$triple.tar.gz.sha256"
tar xzf "khora-$version-$triple.tar.gz" -C /opt
/opt/khora-$version-$triple/bin/khora --version
```

Windows ships the same layout as a `.zip` rather than a `.tar.gz`.
The archive unpacks to `khora-<version>-<triple>/` holding `bin/khora`, the
runtime archive beside it, `std/` as source, the licenses, and `targets/`.
`targets/` holds the [WebAssembly](#webassembly) runtime in every archive, and
in every Linux archive, glibc or musl, the runtime and musl C library for each
[static target](#static-executables-musl). Nothing needs
configuring after unpacking: the compiler finds `std/` and the runtime beside
its own binary, and `KHORA_STD` and `KHORA_RT_LIB` exist only as overrides for
an unusual layout.

A release also carries `khora-<version>.cdx.json`, a CycloneDX bill of
materials for the toolchain itself, with its own checksum.

## WebAssembly

WebAssembly is a distinct runtime environment, not Linux with a different object format. A wasm target must use a std/platform surface appropriate to its host and must not expose filesystem or socket APIs the host does not provide.

**No wasm target is advertised.** What exists is a WebAssembly *library*: `khora build --lib --target wasm32-unknown-unknown` produces a module that exports your `pub extern fn`s and imports nothing. Every release archive carries the runtime it links, in `targets/wasm32-unknown-unknown/`, and the compiler finds it there. The link is done by `wasm-ld`, which the compiler looks for in the LLVM installation it was built against and then on `PATH`; it comes with LLVM's `lld` (Homebrew's `lld@22` on macOS), and one on `PATH` must be LLVM 22's. Without it the build fails, naming both places it looked. Inside the module, arrays, strings, loops, `!`, and regions with their finalizers work as they do natively, and the compiler's own tests run such modules and check what they return. It has one thread of control: nothing can be canceled from inside the module, a long loop runs until the host stops it, and `Fiber::spawn` is not available. **`print` and the text of a trap go nowhere** — the module has no standard output or error, and imports nothing that could carry them — so return what the host needs to see. **After a trap, discard the instance** and make a new one rather than calling it again: the trapped call's objects are never freed and its finalizers never run, so the instance that survives it is not in a state anything promises.

What is missing is everything a deployment needs. `std` has no Worker-shaped platform surface, and no host-provided networking or storage capabilities are modeled. That is the difference between a module that runs and a deployment path, and only the first exists.

**A plugin** is the other kind of WebAssembly module: `khora build --plugin` (target `wasm32-khora-plugin`) builds a library that a host program loads in a sandbox and grants files, environment variables, a memory cap and a deadline, one instance at a time. It is **experimental**: building a plugin and hosting one from a Khora program both work and are tested on Linux. A Khora program hosts plugins through the [`plugin_host`](/docs/packages/plugin-host/) package, which links a native library published with each release. Unlike a Worker module, a plugin imports the host's functions, and `print` and a trap's message reach the host. [Plugins](/docs/deployment/plugins/) has the model and what the sandbox does not cover.

Cloudflare Workers is the motivating first wasm deployment target, and its host-provided networking model and single-threaded isolate mean its runtime contract will differ intentionally from native server targets. [Cloudflare Workers](/docs/deployment/cloudflare/) says what would have to exist, and tells you not to choose it in the meantime.

## Release rule

A target enters the supported table only when a fresh CI environment can produce the release artifact and a deployment/conformance test executes it in the environment users are being told to target.
