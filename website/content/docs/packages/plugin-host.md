---
title: plugin_host
description: Load and call sandboxed plugins from a Khora program.
---

Loads WebAssembly [plugins](/docs/deployment/plugins/) built with
`khora build --plugin` and calls their exports, each instance under a grant of
its own: a memory cap, a deadline, the directories it may read and the
variables it may see.

```toml
[dependencies]
plugin_host = { git = "https://github.com/codyspate/khoralang", subdir = "packages/plugin-host", version = "0.1" }

[build]
link = ["khora_plugin_host"]
link-search = ["vendor/khora-plugin-host"]
```

**The package needs a native library the toolchain does not carry.** The
sandbox is wasmtime, compiled into `libkhora_plugin_host.a`
(`khora_plugin_host.lib` on Windows). Each release attaches it per target as
`khora-plugin-host-<version>-<triple>.tar.gz`, with a `.sha256` beside it.
Unpack the one for your target into the `link-search` directory, and use
your toolchain's version for both the package and the download: the
library shares Rust's standard library with the toolchain's runtime at link
time, so one from another release can fail to link. Its `BUILD-INFO.txt`
names the Khora version and the rustc that built it, which is the rustc
that built that release's runtime. `link` is read from the
program being built
only, so a library that depends on `plugin_host` tells its users to add the
`[build]` lines. A program that does not depend on the package links nothing
of wasmtime.

[Plugins](/docs/deployment/plugins/#hosting-a-plugin) has a complete host
program, every error case, and the threat model. This page is the package
reference.

## The API

Everything is in `plugin_host::host`.

| item | what it is |
| --- | --- |
| `PluginHost` | the capability: an effect with `load`, `call`, `output` and `errors` |
| `PluginHost::real()` | the real host, which takes the `FsRead` and the `Foreign` in scope; made [where the program starts](/docs/reference/capabilities/#real-capabilities-are-made-where-the-program-starts) |
| `Grant::limited(memory, deadline)` | a grant of `memory` bytes and `deadline` milliseconds a call |
| `grant.read(name, dir)` | the same grant, letting the plugin read beneath `dir` as `name/...`; raises `NotHeld` for a directory the program cannot read all of itself |
| `grant.env(key, value)` | the same grant, showing the plugin `key` with `value` |
| `grant.pass_env(key)` | the same grant, showing the plugin `key` with the value the program reads for it; raises `NotHeld` for a variable the program may not read |
| `load(bytes, grant)` | compiles and instantiates a module; closed when the caller's scope ends |
| `call(plugin, export, args)` | calls an export taking and returning `Int`s |
| `output(plugin)`, `errors(plugin)` | what the plugin printed since last asked |
| `instances()` | how many instances the real host holds, for a test that nothing leaks; needs `with { foreign: Foreign }` |
| `PluginError` | every way a load or call fails; derives `Show` and `Eq` |

`load` needs `with { plugins: PluginHost, scope: Scope }`, `read` needs
`with { reads: FsRead }` and `pass_env` needs `with { env: Env }`: the
program's own capabilities, through which a directory or a variable is
checked against what the program itself may reach. The real host checks
every directory in a grant against the manifest again when it loads, so a
grant written as a record, or built under an `FsRead` handler of the
program's own, is held to the same `[permissions.fs] read`.

## Threat model

A plugin runs in wasmtime's sandbox with no imports but the plugin world's,
and reaches nothing the grant does not name. **Everything it returns is
untrusted input**: the numbers from `call` and the text from `output` and
`errors` are what a hostile plugin chose to send, and a host parses and
bounds them as it would a network peer's. Within its grant it can burn CPU
until its deadline, allocate up to its cap, and pass on anything it can
read. **Timing side channels are not a goal**: a plugin can measure time
through the host's latency and use cache and Spectre-class channels within
the process; a separate process is stronger isolation.
[Plugins](/docs/deployment/plugins/#threat-model) has the full model and
the trusted computing base.

## Testing a library that hosts plugins

`PluginHost` is an effect, so a library that hosts plugins is tested with a
handler of its own, with no WebAssembly and no native library linked. A
handler's `load` receives a `Region` to register the plugin's close with:

<!-- unchecked: imports the package, which the page checker does not load; the package's own test `a library that hosts plugins runs against a handler of its own` runs this handler -->
```khora
fn pretend(closed: Shared<Int>) -> PluginHost {
  handler for PluginHost {
    load: fn (_bytes, _grant, held) => {
      Region::defer(held, fn () => Shared::set(closed, Shared::get(closed) + 1));
      Plugin::pretend(7)
    },
    call: fn (_plugin, name, args) =>
    if name == "price" {
      match args {
        List::Cons(units, List::Cons(scale, List::Nil)) => units * scale,
        _ => raise PluginError::WrongShape("price takes two"),
      }
    } else {
      raise PluginError::NoSuchExport(name)
    },
    output: fn _ => "",
    errors: fn _ => "",
  }
}
```

A library function taking `with { plugins: PluginHost, ... }` then runs
inside `with { plugins: pretend(closed) } { ... }`, and the test can check
that every plugin it loaded was closed. A `read` in the grant asks the
`FsRead` in scope, so the test supplies a handler for that too.

## Calls and cancellation

Loads and calls run on the package's own pools of threads, apart from the
runtime's blocking pool that file reads use, so a plugin running for its
whole deadline holds one of those threads and neither a scheduler worker
nor a thread a file read needs. **Canceling the waiting fiber stops the
plugin** within about 10 ms of the cancel, whatever its deadline, and the
instance is spent: a later call on it raises `PluginError::Spent`. Ending
the plugin's scope stops a call another fiber is making on it, which raises
`PluginError::Closed`. Compiling a module cannot be stopped: a load
canceled while it compiles returns at once, and the compile finishes on its
own thread, which the next load waits for. The grant's module cap,
`Grant::allowing_module_bytes`, bounds how long that can be.

## What it costs

Measured on x86_64 Linux, release builds, on a shared machine under load:

- **Linking** the library adds about 14 MB of code and data to a hosting
  program (19 MB to the file as built, with its symbols). A program that
  does not depend on the package links none of it.
- **A call** to an export that adds two numbers took about 20 µs. Running
  the export itself is under 1 µs of that, and the C layer between Khora
  and the sandbox about 0.2 µs; the rest is handing the call to the
  call pool and waking the fiber when it ends. That is the price of a
  call that can run for its whole deadline without holding a scheduler
  worker, and of one a cancel can stop. A plugin call pays off for work
  well above that; for a function of a few instructions, make each call do
  more of the work.
- **Loading** a 2.5 MB plugin took about 0.2 s, compiling it.

## What is missing

- **Only `Int`s cross the boundary.** An export takes and returns `Int`s;
  strings and structured values are passed through granted files or the
  plugin's printed output.
- **One call at a time per instance.** A second fiber calling the same plugin
  waits, holding no thread, for the first call to end; load another
  instance to call in parallel.
- **The library is tested on Linux.** The release builds it for each target
  the toolchain ships for; the hosting tests run on Linux only.
