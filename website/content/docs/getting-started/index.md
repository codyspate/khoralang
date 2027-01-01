---
title: Getting Started
sidebar:
  order: 0
---

You can go from an empty directory to a checked, tested, native Khora executable in a few minutes.

Two things worth knowing before you start. `khora std search <query>` finds
anything in the standard library from the terminal — it reads the compiler's
own view of the `std` beside it, so it is never out of step with the toolchain
you have. And the compiler's error messages name the fix, not just the
problem; reading them is usually faster than searching these pages.

## 1. Install Khora

The installer selects the newest **published stable** version. These `next`
pages describe 0.5.0, and until 0.5.0 is on the release page the newest stable
release is 0.4.0. A few things below are not in 0.4.0, among them
`khora new --service` and the `[permissions]` and `[lints]` tables `khora new`
writes, and a project it creates pins `0.4.0` where these examples say `0.5.0`.
The v0.4 pages, in the version menu, describe 0.4.0 exactly. To try a 0.5.0 release candidate (`0.5.0-rc.7`) once one is on the
release page, use the [release-candidate installer](/docs/getting-started/installation/#release-candidates).

On macOS or Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh | sh
```

On Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/codyspate/khoralang/main/install.ps1 | iex
```

Verify the toolchain is available:

```bash
khora --version
```

If the installer asks for a system linker, follow the platform-specific instructions in [Installation](/docs/getting-started/installation/).

## 2. Create a package

```bash
khora new hello_khora
cd hello_khora
```

That writes the whole package:

```text
hello_khora/
├── .gitignore
├── khora.toml
└── src/
    └── main.kh
```

`khora.toml` names the package and pins the compiler that builds it:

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

`[package]` and `[toolchain]` are required. `[toolchain]` is what makes "this project builds the
same way on your machine" true by default rather than by convention, so a
project without one stops with the two lines to add. `khora new` writes it for
you with the version you are running, a release candidate's full name included
(`0.5.0-rc.7`).

`[permissions]` lists what the program may reach. With `default = "deny"` that
is nothing until you add an entry, such as `env = ["HOME"]`, and a refusal names
the entry to add. Leaving the table out allows everything; [the manifest
reference](/docs/reference/manifest/#permissions--what-the-code-may-reach) has
the keys.

`[lints]` is optional. The scaffold turns a dropped `Result`, and a `!` with nothing to
pass on, into an error, because a failure nobody looks at is a failure nobody hears about; [Lints](/docs/reference/lints/)
lists the others and their levels.

and `src/main.kh` is a program that compiles:

```khora
module hello_khora::main;

pub fn main() -> Int {
  0
}
```

A package name is a module path segment, so it is letters, digits and
underscores, and not a word of the language such as `match`. A directory may
have hyphens in its name: `khora new hello-khora` makes the directory
`hello-khora` and the package `hello_khora`, and says so. Any other name that is
not a package name is refused.

Add `khora new --lib` for a library, which writes `src/lib.kh` and no `main`, or
`khora new --service` for an HTTP service with tests, a CI workflow and a
Dockerfile, which [Build a service](/docs/getting-started/service/) walks through.

Make it print something:

```khora
module hello_khora::main;

import std::core::{print};

pub fn main() -> Int {
  print("Hello, Khora!");
  0
}
```

## 3. Run it

```bash
khora run .
```

```text
Hello, Khora!
```

`khora run` compiles and starts the program, and gives you its exit status as
its own — so it behaves in a script the way running the executable would. The
build is cached, so the second run starts immediately.

A `SIGTERM` or `SIGINT` sent to `khora run` goes to the program. `khora run`
waits until the program has stopped and ends as it did. A Ctrl-C in a terminal
reaches both and counts once. `khora test` and `khora bench` do the same.
Windows [has no such signal](/docs/limitations/#what-this-does-not-cover).

### Arguments

Anything after `--` goes to the program rather than to `khora`:

```bash
khora run . -- --quiet report.txt
```

Without the `--`, `khora` reads `--quiet` as one of its own options and stops
with `error: unexpected argument '--quiet' found`.

The program reads them through `Env`, which is a capability like any other:

```khora
module hello_khora::main;

import std::core::{Iterator, List, Step, print};
import std::env::{Env};

pub fn main() {
  let env = Env::real();

  match env.arguments() {
    List::Nil => print("no arguments"),
    List::Cons(program, rest) => {
      print("program: ${program}");
      for arg in rest {
        print("arg: ${arg}");
      }
    },
  }
}
```

```text
program: ./build/hello_khora
arg: --quiet
arg: report.txt
```

`arguments` is an operation on `Env`, so it is called through the capability —
`env.arguments()`, not an imported free function. The program's own name comes
first, the same convention C, Rust and Go follow, which is why the example
splits it off before walking the rest. Reading an environment *variable* needs
a grant in `khora.toml`; the argument list does not, because the person typing
the command is already the one who chose it.

To get an executable you can hand to somebody:

```bash
khora check .
khora build .
./build/hello_khora
```

A build writes into the package's own `build/` directory, named after the
package -- `build/hello_khora` here, and `build\hello_khora.exe` on Windows,
where the same two commands run it as `.\build\hello_khora.exe`. Nothing
lands among your sources, and `build/` is the one directory a package does not
track.

`--out` overrides the path, and adds the platform's extension if you did not
write one.

A single file that is in no package is built beside itself: `khora build
notes.kh` writes `notes`, or `notes.exe` on Windows.

The directory a file is in decides which package it belongs to, and never the
one you type the command in. Its permissions, dependencies, formatting and lints
come from the nearest `khora.toml` above the file, or are the defaults if there
is none.

`khora build` replaces what an earlier build wrote, and refuses to write over
any other file, naming it: a source, a script that has the program's name, an
object file or a header beside it, or a file called `build` where the directory
goes. `khora run`, `khora test` and `khora bench` build somewhere else then and
say where, so `khora run prog` works on a source called `prog`.

A program is put in place once it is whole, so a build you interrupt leaves the
previous one working. What it had written so far is in a directory called
`.khora-build-` and two numbers beside the output, and the next build there
removes it.

`khora check` is the fast feedback command: it parses and resolves your package, checks types and exhaustiveness, and reports diagnostics without producing an executable. `khora build` continues through native code generation and linking.

## 4. Format and test as you work

Khora ships the formatter and test runner in the same toolchain:

```bash
khora fmt .
khora test .
```

`khora fmt . --check` writes nothing and fails if anything is unformatted,
which is the form for CI.

`khora fmt` replaces a file whole, so a full disk or a Ctrl-C leaves the old text
or the new. It does not wait for the disk: a power cut within seconds of it can
leave a file it wrote empty or cut short, so commit before you format a lot. What
an interrupted `khora` command was writing in, a directory called `.khora-build-`
and two numbers, is one that git does not see and the next such command removes.

## 5. Depend on another package

A package that needs another names it under `[dependencies]`, by path:

```toml
[package]
name = "hello_khora"
version = "0.1.0"

[toolchain]
version = "0.5.0"

[dependencies]
postgres = { path = "../packages/postgres" }
```

The name on the left is what your `import` lines say — `import
postgres::pool::{Pool}` — and it need not match the directory. A dependency's
own dependencies come with it.

Continue with [Your first Khora project](/docs/getting-started/first-project/) to add a function and a test and learn the everyday check-format-test-build loop.

## 6. Set up your editor

Khora's language server is part of the compiler toolchain. Your editor starts `khora lsp` for you and gets compiler-backed diagnostics, navigation, formatting, and symbol information.

See [Editor setup](/docs/getting-started/editor/) for configuration and the compiler-backed MCP integration for coding agents.

## Where to go next

- [Installation](/docs/getting-started/installation/) — toolchains, version pinning, source builds, and optional release candidates.
- [Build a service](/docs/getting-started/service/) — an HTTP service, from `khora new --service` to a change of your own.
- [Your first Khora project](/docs/getting-started/first-project/) — work through the normal package workflow.
- [Language Reference](/docs/reference/) — every construct, one page per topic. Its first section is a reading order, from values and functions through effects and structured concurrency.
- [Standard Library](/docs/stdlib/) — find the APIs available once you start building real programs.
