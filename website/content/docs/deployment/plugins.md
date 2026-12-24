---
title: Plugins
sidebar:
  order: 5
---

A **plugin** is Khora code that a host program loads and runs without trusting
it. The plugin is compiled to a WebAssembly module. The host runs the module
inside a sandbox and gives each loaded instance its own grant: the directories
it may read, the environment variables it may see, a memory cap and a
deadline. Anything outside the grant does not exist for the plugin.

**State: experimental.** Building a plugin and hosting one from a Khora
program both work and are tested on Linux. A Khora program hosts plugins
through the [`plugin_host`](/docs/packages/plugin-host/) package, linked
against a native library published with each release; see
[Hosting a plugin](#hosting-a-plugin). A Rust program can use the same host
as a Rust library.

## Writing a plugin

A plugin is a library package. A host calls its `pub extern fn`s by name,
passing `Int`s and getting an `Int` back (or nothing, which arrives as `0`):

```khora
module price::lib;

pub extern fn price(units: Int, scale: Int) -> Int { units * scale }
```

`khora build --plugin` writes `build/<name>.wasm`. The flag is short for
`--target wasm32-khora-plugin`, which you can also select with
`KHORA_TARGET=wasm32-khora-plugin`. Only the package's own `pub extern fn`s
are exported; a dependency's are linked in and callable from the plugin, but
not by the host.

Nothing in a package's manifest says it is a plugin, so `khora check` and the
editor check it as a native library unless `KHORA_TARGET` says otherwise. Set
`KHORA_TARGET=plugin` (or the full triple) for them to use the plugin's
standard library and its forging rule, which are what `khora build --plugin`
applies.

A plugin uses the ordinary capabilities. `FsRead`, `Env` and `Log` are the
same types as in a native build, so a library that takes them as
capabilities builds as a plugin. Two things it may call are missing or behave
differently: `Log::json` and `Log::json_using` do not exist, because a plugin
has no clock to stamp lines with, and `read_dir` and `is_dir` compile but
raise `Failed` when called:

```khora
module reader::lib;

import std::core::{print};
import std::fs::{FsRead, IoError, read_text};

fn first_line(path: String) -> String
  with { reads: FsRead }
{
  let text = read_text(path)! catch {
    IoError::Denied(p) => return "not granted: ${p}",
    IoError::NotFound(p) => return "no such file: ${p}",
    IoError::Failed(p) => return "could not read ${p}",
  };
  text
}

pub extern fn show() -> Int {
  with { reads: FsRead::real() } { print(first_line("config/settings.txt")) };
  0
}
```

What is different inside a plugin:

- **`FsRead::real()` and `Env::real()` ask the host.** They carry no
  authority of their own. A path is readable only if it lies beneath a
  directory the host granted to *this instance*, and is named starting with
  the name the host gave that directory (`config/` above). A variable is
  visible only if the host put it into this instance's map. Anything else
  raises `Denied`.
- **Only an export may make a capability.** A plugin has no `main`, so its
  `pub extern fn`s are its entry points, and only they may call
  `FsRead::real()` and the like. A helper takes the capability from its
  caller, so its signature says what it reaches, as in any dependency.
  An export is an entry point only when the host calls it. Calling an
  export that makes a capability from inside the plugin, whether from a
  helper or from another export, is refused, because the caller would reach
  the capability with no row saying so. Importing it under another name
  (`import p::exports::{reader as harmless}`) is the same function and is
  refused the same way. An export that makes none may be called from
  anywhere. A `const` holding a constructor, such as
  `const MAKE = FsRead::real;`, is refused even if only an export uses it,
  because a constant is checked as code outside every function. Write
  `FsRead::real()` in the export itself.
- **Reading only.** `FsWrite::real()` refuses every write with `Denied`.
  Listing a directory and asking whether a path is a directory raise
  `Failed`. A plugin has no command-line arguments.
- **No network and no processes.** `std::net`, `std::net::http`, `std::net::socket`,
  `std::net::tls` and `std::process` do not exist on this target, so a plugin
  that imports them does not build. An `extern fn` of a plugin's own, such as
  `open`, does not link. Only the standard library declares the functions
  through which a plugin reaches its host.
- **`print` and a trap's message go to the host**, which decides where they
  end up.
- One thread of control, as for any WebAssembly module: no `Fiber::spawn`,
  and nothing can be canceled from inside.

## What the host enforces

Each refusal happens in a different place, and none depends on the plugin's
author:

- **At build:** a module that has no plugin version, such as `std::net::http`,
  cannot be imported.
- **At link:** the only undefined symbols the linker allows are the host's
  functions.
- **When the host loads the module:** an import that is not one of the host's
  functions, or that has a different signature, is refused before any plugin
  code runs. This covers modules built by hand without the Khora toolchain,
  including ones that import WASI. A module with a 64-bit memory is refused
  too, so every plugin's memory is bounded at 4 GiB by its type.
- **On every call into the host:** the grant is checked. A path is opened
  beneath the granted directory, so `..`, an absolute path, and a symbolic
  link that leads out are all refused because of where the file actually is,
  not how its name is spelled. An absolute symbolic link is refused even
  when it points back inside the grant. Only a regular file is read: a FIFO,
  device or directory under a granted name answers `Failed` at once, without
  waiting for a writer. Every pointer and length the plugin passes is
  checked against the plugin's own memory before anything is read or written.
- **For resources:** a memory cap and a wall-clock deadline are required in
  every grant. A plugin that exceeds either is stopped, and the host gets an
  error. The deadline holds for as long as the plugin lives, even after the
  host that loaded it is dropped. A table, the other memory a plugin can ask
  for, is held to 10,000 entries: a larger initial table is refused when the
  plugin is loaded, and growing past that answers the plugin with a failure.
  A loaded plugin reserves address space for the memory it has and 64 MiB
  more, not for all it may grow to, so many fit in a process with an
  address-space limit. When this process cannot provide the memory a plugin
  starts with, loading it fails with an error that says so, as distinct
  from the plugin being refused. Running out partway through a call is
  different: the plugin is told its memory could not grow, as at its cap,
  and the host sees whatever the plugin does next, which is usually a trap.

**A trap in a plugin is an error for the host to handle; it does not end the
host process.** An out-of-bounds index, for example, ends a native Khora
program with status 134. In a plugin, the call returns an error that carries
the trap's message. The instance is then spent and refuses further calls,
because the trapped call's objects were never freed. Load a fresh instance.

## Hosting a plugin

A Khora program hosts plugins with the `plugin_host` package. The package is
Khora; the sandbox under it is native code, wasmtime, in a static library
attached to each release as a separate download. The toolchain does not carry
it, so a program that hosts nothing links none of it.

**1. Download the library for your target** from the
[release](https://github.com/codyspate/khoralang/releases):
`khora-plugin-host-<version>-<triple>.tar.gz`, beside its `.sha256`. It holds
`libkhora_plugin_host.a` (`khora_plugin_host.lib` on Windows). Unpack it
somewhere in your project, `vendor/khora-plugin-host/` below; the archive's
top directory carries the version and triple, so drop it:

```sh
mkdir -p vendor/khora-plugin-host
tar xzf khora-plugin-host-<version>-<triple>.tar.gz --strip-components=1 -C vendor/khora-plugin-host
```

**2. Depend on the package and link the library**, in your program's own
`khora.toml`:

```toml
[dependencies]
plugin_host = { git = "https://github.com/codyspate/khoralang", subdir = "packages/plugin-host", version = "0.1" }

[build]
link = ["khora_plugin_host"]
link-search = ["vendor/khora-plugin-host"]
```

`link` is read from the program being built only, as for any package that
binds a native library, so a library that hosts plugins tells its users to
add these two lines. Use the version of your toolchain for both the package
and the download: the library and the toolchain's runtime share Rust's
standard library at link time, and one from another release can fail to
link with symbols defined twice.
Under `[permissions] default = "deny"`, list `plugin_host` under `extern`.

**3. Load and call.** The `price` plugin above, built into
`plugins/price.wasm`, asked for the price of 7 units:

<!-- unchecked: imports the package, which the page checker does not load; plugin_hosting::the_documented_host_runs_as_documented builds and runs it -->
```khora
module shop::main;

import std::core::{Array, List, Raised, Result, Show, attempt, print, scoped};
import std::foreign::{Foreign};
import std::fs::{FsRead, IoError};
import plugin_host::host::{Grant, PluginError, PluginHost, call, load};

/// Asks the pricing plugin in `bytes` for the price of `units`.
fn priced(bytes: Array<U8>, units: Int) -> Int
  with { plugins: PluginHost, reads: FsRead }
  raises PluginError
{
  let grant = Grant::limited(16 * 1024 * 1024, 500).read("config", "plugins/config")!;
  scoped(fn () => call(load(bytes, grant)!, "price", [units, 3])!)!
}

pub fn main() -> Int raises IoError {
  with { foreign: Foreign::real(), reads: FsRead::real(), plugins: PluginHost::real() } {
    let bytes = reads.read("plugins/price.wasm")!;
    match attempt(fn () => priced(bytes, 7)!) {
      Result::Ok(total) => print("price: ${Int::to_string(total)}"),
      Result::Err(failure) => print("the plugin failed: ${Show::show(Raised::only(failure))}"),
    }
  };
  0
}
```

It prints `price: 21`.

**`PluginHost` is a capability**, like `HttpClient` and `Clock`: loading a
plugin runs somebody else's code in your process, so a function that does it
says `with { plugins: PluginHost }`, and only `main` and the other places a
program starts may make the real one with `PluginHost::real()`. A library takes one from its
caller, and its tests hand it a `handler for PluginHost` that answers what
the test needs without running any WebAssembly. The
[package page](/docs/packages/plugin-host/) shows one.

`PluginHost::real()` takes the `Foreign` and the `FsRead` in scope, so `main`
above makes them first, in the same `with`. The host calls C, which is what
`Foreign` says; `priced`, which uses the host, does not have to. And the real host opens the directories a
grant names, and before it does it asks `std::fs::real_path` whether the
manifest's `[permissions.fs] read` covers them.

### Grants

`Grant::limited(memory, deadline)` starts every grant: the most memory the
plugin may hold, in bytes (at least one 64 KiB page), and how long one call
may run, in milliseconds (at least 10). Then:

- `read(name, dir)` lets the plugin read beneath `dir`, as paths starting
  `name/`. **A program cannot grant what it does not hold**: the directory is
  checked through the program's own `FsRead`, so with the real one the
  manifest's `[permissions.fs] read` has to cover the whole tree, `dir/**`.
  A directory outside it is refused with `PluginError::NotHeld` while the
  grant is built, before any plugin loads, whether it is named directly, by
  `..`, or through a symbolic link that leads out of a granted directory.
  The real host checks every directory against the manifest again when it
  loads, so a grant written as a record, or built under an `FsRead` handler
  of the program's own, is refused the same way.
- `env(key, value)` shows the plugin one variable with exactly that value.
  The plugin never sees the program's own environment.
- `pass_env(key)` shows the plugin one variable with the value the program
  reads for it when the grant is built, through the program's own `Env`.
  With the real one, a
  variable outside the manifest's `[permissions] env` is refused with
  `PluginError::NotHeld` while the grant is built. A variable that is not set
  is not shown.
- `allowing_module_bytes(bytes)` sets the largest module the grant lets the
  host compile: 16 MiB unless set, at most 256 MiB. A larger module is
  refused with `PluginError::TooLarge(size, allowed)` before any of it is
  compiled, because compiling cannot be interrupted and takes time with the
  module's size.

### Errors

Every way a load or a call can fail is a case of `PluginError`, which derives
`Show` and `Eq`:

| case | when |
| --- | --- |
| `BadGrant(why)` | a grant the host cannot enforce: memory under a page, a deadline under 10 ms, a module cap outside 1 byte to 256 MiB, a directory it cannot open, a name that is not one path segment |
| `NotHeld(what)` | a directory or variable the program's own grant does not cover |
| `NotAModule(why)` | the bytes are not a WebAssembly module the host runs |
| `Refused(why)` | the module imports something outside the plugin world |
| `HostRefused(why)` | the plugin passed the host memory it does not have |
| `Deadline` | the call ran past its deadline |
| `MemoryLimit` | the plugin's memory would have grown past its cap |
| `TableLimit` | the module declares a table larger than a host allows |
| `OutOfResources(why)` | this process could not provide what the grant allows |
| `Trapped(said)` | the plugin trapped; `said` is what it printed to standard error, the trap's sentence included |
| `NoSuchExport(name)` | no export by that name |
| `WrongShape(why)` | the export does not take and return `Int`s, or got the wrong number |
| `Spent` | an earlier call stopped partway and left the instance unusable |
| `Stopped` | the load or call was stopped because the fiber waiting for it was canceled |
| `Closed` | the plugin's scope ended, before the call or during it |
| `NotLoaded` | the plugin was made by `Plugin::pretend` for a test's handler, not loaded by the real host |
| `TooLarge(size, allowed)` | the module is larger than the grant allows compiling |
| `BadArgument` | a module or text past the host's size limits, or text that is not UTF-8 |
| `Internal(code)` | a failure inside the native library, caught before it reached your program |

`output(plugin)` and `errors(plugin)` take what the plugin has printed to
standard output and standard error since they were last asked.

### Closing and cancellation

**A plugin is closed when the scope it was loaded in ends**, by the same
mechanism that closes a file or a socket. A fiber canceled while it loads or
calls a plugin still closes it. A call another fiber is making on the plugin
when its scope ends is stopped within about 10 ms and raises
`PluginError::Closed`.

**Plugins run on threads of their own.** Compiling runs on one pool, one
thread unless `KHORA_PLUGIN_COMPILE_THREADS` says otherwise; starting and
calling plugins run on another, as many threads as the machine has cores
unless `KHORA_PLUGIN_CALL_THREADS` says otherwise (each from 1 to 256).
Neither is the blocking pool file reads use, and no load or call holds a
scheduler worker. A plugin runs one call at a time: a fiber calling a
plugin that is busy waits as a fiber, holding no thread, and the callers
are served in the order they came.

**Canceling the caller stops the plugin.** A call is a cancellation point:
when the waiting fiber is canceled, by `timeout` for example, the plugin is
stopped within about 10 ms, whatever its deadline, and the instance is spent.
A load is one too: a start function the module has is stopped the same way.
Compiling cannot be interrupted, so a load canceled while it compiles
returns at once and leaves the compile to finish on its thread, where what
it made is dropped. The compile pool's next load waits for that thread.

### What hosting costs

- **The library** is about 125 MB as an archive. What the linker keeps of
  it adds about 14 MB of code and data to a program that hosts plugins,
  19 MB to the file as built. A program that does not depend on
  `plugin_host` links none of it.
- **Loading** compiles the module, which takes time with its size: about
  0.2 s for a 2.5 MB plugin, about 2 s for a 29 MB one.
- **A call** costs a handoff to the call pool and back, on top of
  the plugin's own work. See the
  [package page](/docs/packages/plugin-host/#what-it-costs) for the measured
  figure.

## Threat model

**What was measured.** A plugin that forges every capability it can was run
against the host, beside the same source built natively. The native build,
with its manifest granting everything, read a secret file by `..`, by an
absolute path and through a symbolic link, and read a secret environment
variable. As a plugin, every one of those was refused: at build (a module the
plugin target does not have), at link (an `extern fn` outside the plugin
world), when the host loaded the module (a hand-built import outside the
world, or one with a forged signature), or on the host call (the grant, and
the bounds of every pointer). A loop was stopped at its deadline, an
allocation at its cap, and a trap ended its instance, not the host.

**What a host author takes from it:** a grant is preopened directories, a map
of variables, a memory cap and a deadline, and **everything a plugin returns
is untrusted input**. Plugin authors write the same `FsRead` and `Env` code
and the same `pub extern fn`s as anywhere else.

An adversarial plugin runs inside wasmtime's linear-memory sandbox with no
ambient imports. It can corrupt only its own memory. It reaches the outside
world only through the host functions, and every pointer it passes is
bounds-checked against its own memory.

**What it can still do:**

- **Burn CPU until its deadline.** The deadline is checked every 10 ms, so a
  call given a deadline of `D` runs for at least `D` and can overshoot it by
  up to one tick: at most `D` plus 10 ms.
- **Allocate up to its memory cap**, plus up to four tables of 10,000
  entries (80 KB each) outside it.
- **Make as many granted host calls as it likes within its deadline.** This
  includes reading large granted files over and over. Time spent inside a host
  call is not interrupted, so each host call is bounded on its own. It opens
  without blocking, reads at most what the buffer holds, straight into the
  plugin's own memory, and touches nothing but the grant's directories and
  map. So one call can run past the deadline by as long as reading one
  buffer-full takes, about a millisecond per MiB from a local disk. A slow
  file system, such as a hung network mount under a granted directory,
  holds the call for as long as the file system does.
- **Cost the host its compile time.** Compiling a module happens when the
  host loads it, before the grant applies: neither the memory cap nor the
  deadline covers it, and Cranelift's time and memory grow with the module's
  size (about 2 s and 120 MiB for a 29 MiB module). The grant's module cap,
  16 MiB unless raised, refuses a larger module before compiling it; a load
  canceled while it compiles returns at once, but the compile still holds
  its thread until it ends.
- **Observe timing.** It can measure wall-clock time through the host's own
  latency, and use cache and Spectre-class side channels within the process.
  The sandbox mitigates these and does not exclude them; a separate process is
  stronger isolation.
- **Return wrong or hostile answers.** The host must treat everything a
  plugin returns as untrusted input.
- **Do anything its grant allows**, including passing on what it can read: a
  granted file is a file it can leak through its return value.

The trusted computing base is:
- wasmtime and Cranelift;
- the host's grant checks and pointer checks;
- cap-std's beneath-the-directory path resolution.

**Not goals:**

- protection against timing side channels;
- a limit on host-call I/O within a deadline;
- any guarantee about what a plugin returns.

## Costs

- **A plugin module is large.** It carries the Khora runtime, so a debug
  build of a one-function plugin is about 2.4 MB.
- **Every access a plugin makes to its own memory is bounds-checked
  explicitly.** The host installs no signal handlers. A Khora program uses
  those handlers for its fibers' stack guard pages, so the sandbox leaves
  them alone and checks each access instead. As a result, Cranelift's
  Spectre mitigation on memory accesses is off. Loading a plugin and
  calling it leave the thread's alternate signal stack as they found it.
- **A plugin's memory moves when it grows past 64 MiB beyond its last
  move.** Growth within that room is free. Past it, growth maps a new region
  with another 64 MiB of room and copies the old memory, once per 64 MiB of
  growth.
- **A host carries wasmtime**, which is many megabytes of machine code. A
  program that hosts no plugins does not include it.
