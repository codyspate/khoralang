---
title: Environment variables
sidebar:
  order: 24
---

Khora reads a handful of `KHORA_*` variables. This page is the complete list of the ones you may set: what each does, what it does when unset, what values it accepts, and what it costs where that is not obvious.

**A variable not on this page is not a knob.** The compiler and the runtime read a few more names — test scaffolding, and one or two things that reach a program by accident rather than by design. They are not listed here because setting them is not supported and they may change or disappear without notice. A check in the repository fails when a name read by shipped code is neither documented here nor recorded internally, so this page cannot quietly fall behind the source.

Every variable here is read once, when the thing that reads it starts. Changing one mid-run changes nothing.

## Where Khora keeps things

### `KHORA_HOME`

The one directory Khora owns on the machine. Everything that persists between builds lives under it:

| Under `KHORA_HOME` | What it holds |
| --- | --- |
| `toolchains/` | Installed compilers, one directory per version |
| `bin/` | The `khora` the installer puts on your `PATH` |
| `cache/` | Build artifacts, keyed on the inputs that produced them |
| `store/` | Extracted package sources |
| `tags/` | The last list of each package repository's version tags, which an offline resolve reads |
| `commits/` | Which extracted source in `store/` each fetched commit of a repository is, so a commit is fetched once |
| `index/` | The copy of the package index that `khora search` and `khora install <name>` read |

**Default:** `~/.khora` — `$HOME/.khora`, or `%USERPROFILE%\.khora` on Windows.

**Value:** an absolute path. It is used as given, and directories under it are created as needed; it does not have to exist beforehand.

```bash
export KHORA_HOME=/data/khora
khora build .
```

Moving it is an ordinary thing to do. The build cache is the part that grows — see `KHORA_CACHE_BUDGET` below — and a machine whose home directory is on a small root disk will want `KHORA_HOME` pointed somewhere with room. Everything above moves together: a toolchain installed under one `KHORA_HOME` is invisible under another, and so is every cache entry, so the first build after a move rebuilds from scratch.

**What it costs.** Setting it per-shell rather than per-machine is the way to get two of everything. `khora` resolves it at the moment it runs, so a build in a shell that exports it and a build in a shell that does not are using two different caches and possibly two different compilers.

Khora needs to know its home before it can do anything. If neither `KHORA_HOME` nor a home directory is set, it says so and stops rather than guessing.

### `KHORA_STD`

Where the standard library's sources are.

**Default:** unset, and the compiler looks beside its own executable and one directory up. A toolchain unpacked from a release archive, and a compiler built in its own source tree, are both found this way.

**Value:** a path to a directory. It is ignored if no directory is there, so a stale setting falls back to the search rather than failing.

Set it only for a layout the search does not cover — a standard library relocated away from the binary. It is not a way to substitute a modified `std`: the compiler is entitled to assume `std` matches the version it was built from.

### `KHORA_RT_LIB`

The runtime archive that generated executables are linked against.

**Default:** unset, and the same search as `KHORA_STD`: beside the executable, one directory up, then the compiler's own build tree.

**Value:** a path to the archive file itself, not the directory holding it. Ignored if no file is there.

The same caveat applies, and more sharply: the runtime archive and the compiler agree about object layout, so an archive from a different version produces a program that links and then misbehaves.

It names one archive for every build, so it has to be the one for the build's target. An archive records the target it was built for, and a build for another target — a musl archive in a glibc build, or the reverse — stops before linking and names both.

## Choosing what gets built

### `KHORA_PROFILE`

Which build profile to use.

**Default:** `debug`.

**Values:** `release` selects the optimized, reproducible profile. Anything else — including a typo — is `debug`. It is read in the middle of a build where there is nowhere to report an error, and a misspelling that silently optimized would be worse than one that silently did not.

```bash
KHORA_PROFILE=release khora test .
KHORA_PROFILE=release khora bench .
```

`khora build . --release` is the flag for the same thing and is what a build should use. The variable exists because `khora test` and `khora bench` have profiles too and a flag on every subcommand is three ways to say one thing.

### `KHORA_DEBUG`

Whether the build emits debug information, overriding what the profile would decide.

**Default:** unset — debug builds emit it, release builds do not.

**Values:** `1`, `on` or `true` to emit it; `0`, `off` or `false` to suppress it. Anything else is treated as unset.

```bash
KHORA_DEBUG=1 KHORA_PROFILE=release khora build .   # optimized, with line tables
KHORA_DEBUG=0 khora build .                         # unoptimized, without
```

It overrides in both directions on purpose: profiling wants an optimized build it can attribute to source lines. It is part of the build cache key, so switching it does not hand you the other build's artifact. [Debugging a program](/docs/reference/debugging/) has what the debug information is good for and what it is not.

### `KHORA_TARGET`

What to generate code for, instead of the machine you are on.

**Default:** unset — the host.

**Values:** one of `linux`, `macos`, `windows`, `wasm`, or a full target triple such as `aarch64-unknown-linux-gnu`. A triple selects its own family, so one setting moves both halves of a cross build: which platform's `std` files are read, and which target the code generator emits for. Any other value is rejected with a message naming what is accepted. `khora build --target <triple>` sets it for one build.

**What it links.** A **static musl executable** — `x86_64-unknown-linux-musl` or `aarch64-unknown-linux-musl`, from a Linux toolchain — links and runs anywhere that architecture's Linux kernel does; [Static executables](/docs/deployment/supported-targets/#static-executables-musl) has what it needs. For any other triple but one, this does not produce a runnable program for another platform, because the link needs that platform's C library and nothing supplies it. What it is for there is checking that a combination *compiles* — a `std` surface that only one platform selects, a calling convention only one platform uses — from whichever machine you have.

**The exception is a WebAssembly library**: `KHORA_TARGET=wasm32-unknown-unknown` with `khora build --lib` links a module with `wasm-ld`, which needs no sysroot. It links the Khora runtime built for WebAssembly, which every release archive carries in `targets/wasm32-unknown-unknown/`; the compiler finds it there with nothing set. `wasm-ld` is looked for in the LLVM installation the compiler was built against, then on `PATH`; install LLVM's `lld`, which provides it (on macOS with Homebrew, `lld@22`). One found on `PATH` must be LLVM 22's, as the compiler is, and another version is refused, naming both. Without it the link fails, naming both places it looked. From a source checkout, build the runtime with `cargo build -p khora-rt --target wasm32-unknown-unknown`, which the compiler finds in its own cargo target directory. A native runtime named by [`KHORA_RT_LIB`](#khora_rt_lib) is refused, naming the target it was built for. The bare family name `wasm` selects WebAssembly's `std` files but generates for the host, so it checks a build and does not produce a module.

[Supported targets](/docs/deployment/supported-targets/) is what is actually shipped.

### `KHORA_RC_LOCAL`

Count references to objects that only one fiber can reach without a locked instruction.

**Default:** on. Every reference count in a program that starts a fiber is, unless the object is shared, an ordinary load and store rather than a locked read-modify-write.

**Value:** `0` turns it off, so every count is locked whether or not the object is shared. Anything else, including unset, leaves it on. Read when a program is compiled, and part of the build cache's key, so a cached build made the other way is not reused.

A program that never calls `Fiber::spawn` counts every reference with plain arithmetic whatever this says. For one that does, an object is local to the fiber that made it until the runtime hands it to another fiber — a spawn's captures, a channel send, a `Shared` cell, a fiber's answer or error — and marks it shared. With the default, a local object's count is an ordinary load and store and a shared object's is locked. On a handler that does real work, the locked instructions are a large part of the CPU a request costs; against every count locked, this was measured never slower and up to 8% faster on a realistic web workload.

Turn it off to compare against every count locked, or to rule this out while chasing a bug that might be a lost update on a shared reference count.

**What it does not change.** Two programs the compiler accepts can reach a value with a mutable field from two fibers: a record captured by `Fiber::spawn` through a variable whose type is only settled after the spawn, and a record with a mutable field raised as a fiber's error and joined by two fibers. With every count locked, a write to that field from one fiber while another reads it is a race on the field. With the default, it is also a race on the reference counts of what the field holds, which can crash the program or free memory still in use. A debug build stops such a program the first time the second fiber counts the value, with `object made on fiber N was counted on fiber M without being shared`, whether or not this is set.

### `KHORA_UNBOXED` — not a knob

It changes how values are laid out across the whole program and is not a supported setting. [Variables that are not knobs](#variables-that-are-not-knobs) says why it is reachable at all.

## Dependencies

### `KHORA_LOCKED`

Refuse to change the lockfile — resolve exactly what it pins, and fail rather than update it.

**Default:** unset, and a resolve may update the lockfile.

**Values:** any value, including the empty string. This is a present-or-absent switch; `KHORA_LOCKED=0` turns it **on**, because what is read is whether the name is set at all.

`khora update`, `khora approve` and `khora install <name>`, whose work is changing the lockfile, fail while it is set and change nothing.

The [`--locked`](/docs/reference/modules-and-packages/#--locked) flag does the same thing for one command. Setting the variable is for CI, where every command in the job should behave that way and adding a flag to each is how one gets forgotten.

### `KHORA_OFFLINE`

Resolve dependencies without the network: version tags come from the listings an earlier resolution cached, and commits from the package store. A dependency that needs something neither has is an error naming it, not a download.

**Default:** unset, and a resolve may ask each dependency's repository for its tags and fetch commits it doesn't have.

**Values:** any value except `0` turns it on; `KHORA_OFFLINE=0` and unset leave it off.

The global `--offline` flag does the same thing for one command. Offline, `khora search` and `khora install <name>` read the copy of the package index kept in `KHORA_HOME` and nothing else.

### `KHORA_INDEX`

Where `khora search` and `khora install <name>` find the package index: a git repository of one file per package. Builds never read it; `khora install <name>` writes the package's repository into the manifest, never the index.

**Default:** `https://github.com/codyspate/khora-index`.

**Value:** a git URL, or the path of a local git repository, in the forms [`git`](/docs/reference/manifest/#dependencies--other-packages) takes in a manifest. A copy is kept under `KHORA_HOME/index`, one per location, and fetched again when it is a day old or when `khora search --refresh` asks.

### `KHORA_RELEASE_REPO`

Where `khora toolchain install` looks for releases.

**Default:** `codyspate/khoralang`.

**Value:** a GitHub `owner/repository`.

For an organization publishing its own toolchain builds. Checksums are verified against the release regardless of where it came from.

### `KHORA_INSTALL_TARGET`

Which Linux build `khora toolchain install` and `khora toolchain update` fetch, and which one `install.sh` installs.

**Default:** unset — the one that [runs on this machine's C library](/docs/getting-started/installation/#linux-system-requirements).

**Value:** one of `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-unknown-linux-musl` or `aarch64-unknown-linux-musl`. Any other value is refused with that list, and so is a glibc build on a glibc older than it needs. `khora` reads it on Linux only.

## The build cache

### `KHORA_CACHE_BUDGET`

How large the build cache may grow before the least recently used entries are evicted.

**Default:** 2 GiB (`2147483648`).

**Value:** a size in bytes, as a plain integer. A value that is not an integer is ignored and the default stands.

The default is chosen against the disk rather than the workload: small enough that a build loop left running cannot fill a modest disk, large enough to hold many builds of a large project. Raise it on a machine with room and several large projects; lower it on a small disk. A cache below the size of one build's output evicts on every build and costs you the cache entirely.

### `KHORA_CACHE_EXPLAIN`

Print the cache key and why a lookup missed.

**Default:** unset — a build says whether it reused an artifact, not why it did not.

**Values:** any value except `0` turns it on. `KHORA_CACHE_EXPLAIN=0` is off.

```bash
KHORA_CACHE_EXPLAIN=1 khora build .
```

Reach for it when a build rebuilds something you expected it to reuse. The interesting answer is that the key *moved*: a tree that has not changed should produce the key it produced last time, so a key that moved anyway means an input moved that nobody meant to move, and this names it.

## Watching the compiler work

### `KHORA_TIMINGS`

Print one line per compilation phase to standard error, and a total.

**Default:** unset.

**Values:** any value except `0` turns it on.

It measures phases of the compiler, not of your program. There is no sampling profiler for Khora code; [Profiling your program](/docs/performance/your-program/) is what that question has instead.

Whether it is on is part of the [build cache](/docs/internals/build/#the-build-cache)'s key. The first timed build after an untimed one compiles and prints its phases; a timed build with nothing changed since the last timed one is served from the cache and prints none, because nothing was compiled.

### `KHORA_EMIT_LLVM`

Write the generated LLVM IR beside the executable.

**Default:** unset.

**Values:** any value, including the empty string — present or absent is what is read.

The module is written as `.ll` *before* verification, so a module that fails to verify is still there to be read, which is exactly when it is wanted. A release build writes the optimized module as well, as `.opt.ll`, so the two can be diffed.

A build with it set always compiles, as `--no-cache` does: the `.ll` is written while compiling, so a build served from the cache would have none to write. The result is filed in the cache as usual.

This is for reporting a compiler bug. The IR is not an interface and its shape changes freely.

## The runtime, inside a compiled program

These are read by the program Khora builds, not by `khora`. Setting them changes how *your* executable behaves.

### `KHORA_BACKTRACE`

Print a backtrace when a trap happens, whether it ends the program or a [`contain`](/docs/reference/traps/#containing-a-trap-with-contain) takes it.

**Default:** unset — a trap prints what failed, without where, and says to re-run with this set:

```text
khora: Int division by zero
note: re-run with KHORA_BACKTRACE=1 to see where
```

**Values:** any value. `RUST_BACKTRACE` is honored identically, so a machine that already exports it for everything is not asked twice.

```bash
KHORA_BACKTRACE=1 ./build/myapp
```

Off by default because capturing a backtrace costs every well-behaved program a page of stack on the way out, and the first thing anybody does with a bug is run it again. A debug build names each function with its file and line. A release build names functions only, and leaves out those the optimizer inlined; an executable whose symbols were stripped prints `<unknown>` for each frame. [Backtraces](/docs/reference/debugging/#backtraces) shows both.

Of the traps that `contain` or `Router` takes, ten in any 60 seconds say where they happened, so that a client able to cause one per request cannot keep the server busy describing them. The tenth says that it is the last; the ones after it print what failed and nothing more.

[Traps](/docs/reference/traps/) is the list of what counts as one; a failed `assert` does not.

### `KHORA_TRAP_BUDGET`

How many traps `contain` may take before the next one ends the program.

**Default:** 1,000 in any 60 seconds, across the whole process.

**Values:** `N`, a count per 60 seconds, or `N/SECONDS`, a count per window of that many seconds. Both are whole numbers, and the window is at least one second. `0` contains nothing, so every trap ends the program. Anything else stands for the default, and the program says so on stderr, once, the first time the budget is needed:

```
khora: KHORA_TRAP_BUDGET="3/0" is not a count (`N`) or a count over seconds (`N/SECONDS`), so the default stands: 1000 traps in any 60 s
```

```bash
KHORA_TRAP_BUDGET=100/10 ./build/myapp
```

Past the budget, a trap that a [`contain`](/docs/reference/traps/#containing-a-trap-with-contain) would have taken ends the program with status 134 instead, after saying that the budget was spent. This includes a trap in a `Router` handler. A bug a client can reach over and over is a bug a supervisor should see, and without the budget it would be a stream of 500s instead.

Under `khora test`, a trap in a test's body that fails the test is not counted and is never refused: a test run is finite, and each such trap ends one test. A `contain` the test writes itself counts as in a program, against a budget of the test's own: one test past the budget ends the run, and no test spends another's. See [Testing](/docs/reference/testing/#a-trap-fails-its-test).

### `KHORA_FIBERS`

Which fiber backend the program runs on.

**Default:** unset — a fiber is an operating-system thread.

**Values:** `scheduler` selects the M:N scheduler, stackful coroutines on a pool of workers. Any other value, including `threads`, is the default.

```bash
KHORA_FIBERS=scheduler ./build/myapp
```

**This is a supported setting, and it is the one to think hardest about.** The two backends answer alike under cancellation and run the same operations, but they schedule differently, so a program that depends on an order the language does not promise can tell which it is on ([Known limitations](/docs/limitations/#the-two-fiber-backends-are-distinguishable)). They are also not equally exercised. Threads are the default because they are faster at the connection counts a service actually runs at, and because they are the better-traveled path. The scheduler's advantage is density: on x86-64 Linux a sleeping fiber was measured at about 10 KB against a thread's 150 KB, and an open, idle HTTP connection at about 80 KB against 0.65 to 0.8 MB, which matters when tens of thousands of fibers are waiting rather than working. [What a fiber is made of](/docs/reference/concurrency/#what-a-fiber-is-made-of) has the figures and what they depend on.

**What it costs.** On Linux each fiber's stack and guard page are two memory mappings, so a process with more than about 32,000 fibers needs `vm.max_map_count` above the 65,530 many distributions set, and each fiber reserves eight megabytes of address space, which a host with `vm.overcommit_memory=2` runs out of first ([The fiber scheduler](/docs/limitations/#the-fiber-scheduler)). The scheduler is also the less-exercised path and therefore the likelier home of the next runtime bug. It is a real choice with real evidence on one side of it, not a flag to set for luck. [Concurrency](/docs/reference/concurrency/) has what a fiber is either way.

It is also useful the other direction: running a suspected runtime bug under both backends separates a bug in one of them from a bug in what they share.

### `KHORA_BLOCKING_THREADS`

How many threads the pool that runs blocking work may hold.

**Default:** twice the number of cores, and never fewer than four.

**Value:** a positive integer. A value that is not an integer is ignored and the default stands.

Blocking work — anything that would otherwise stall a worker — goes to this pool. The bound exists so the pool does not become one thread per fiber. When a program wants more concurrent blocking work than the pool has room for, the extra waits rather than growing the pool, and the runtime counts how often that happened; a count that climbs with load is what says this is the number to raise. The default is a starting point, not a measurement.

### `KHORA_LOOKUP_THREADS`

How many host-name lookups may run at once.

**Default:** 32.

**Value:** a positive integer, written as digits only. Anything else, `0`, `-1` and `+4` included, is ignored and the default stands. A number above 1024 is taken as 1024.

`connect_to`, `std::net::tls::connect` and the HTTP client resolve a name on a pool of their own, apart from `KHORA_BLOCKING_THREADS`, so that lookups against a resolver that never answers hold up only other lookups and never a file read or a process wait. The threads are started as lookups need them and stop after ten seconds without work, so a program that never resolves a name has none, and the number is the most there can be at once. A lookup cannot be interrupted once it starts. A canceled caller stops waiting for it at once, but the thread stays busy until the resolver gives up, which takes seconds. A lookup canceled before a thread reaches it does not run. With every thread waiting on a dead resolver, the next lookup waits for one of them to finish, and its own cancel or deadline ends that wait, however many other lookups are waiting with it.

### `KHORA_SCHEDULER_REPORT`

Print the scheduler's counters to standard error on an interval.

**Default:** unset.

**Value:** an interval in milliseconds, as a plain integer. A value that is not an integer is ignored, and the interval is at least 1 ms.

```bash
KHORA_FIBERS=scheduler KHORA_SCHEDULER_REPORT=500 ./build/myapp
```

This is how counters get out of a program that does not end: a server runs until it is killed, so there is no moment to print them at. The difference between two lines is the interesting part. It does nothing without `KHORA_FIBERS=scheduler` — there is no scheduler to report on — and each line is a write to standard error, so a short interval on a busy program is itself load.

Each line ends with `turns=[...]`, how many times each worker has run a fiber so far. The differences between two lines say how the work was shared out over that interval.

### `KHORA_WAKE_LOCAL`

Where a fiber goes when another fiber wakes it, under `KHORA_FIBERS=scheduler`.

**Default:** on.

**Value:** `0` turns it off. Any other value, or none, leaves it on.

```bash
KHORA_FIBERS=scheduler KHORA_WAKE_LOCAL=0 ./build/myapp
```

A fiber woken by another fiber — a channel receive released by a send, a pooled connection handed back — goes to the queue of the worker the waking fiber is running on, and that worker runs it as soon as the waking fiber waits. Nothing else is signaled. A socket that a worker finds ready goes the same way: workers check their sockets between fibers, and whatever a worker finds ready it puts on its own queue and runs. A wake from anywhere else — a timer expiring, a thread that is not a fiber, or a socket found ready by the scheduler's own watcher thread, which checks only when no worker has checked for 2 ms, as when every worker is held by a long-running fiber — goes to the shared queue and wakes an idle worker. So does a local wake when the worker's queue already holds 512 fibers, so that no one worker's queue grows without limit from wakes. Idle workers take work from a busy worker's queue by stealing half of it.

With the value `0`, every wake goes to the shared queue. That costs a signal to an idle worker for every handoff, which on a server whose requests pass through channels is most of its system time. It is there to rule the local path in or out of a problem, the way `KHORA_FIBERS=threads` rules the scheduler in or out. The value is read once, when the scheduler starts, and does nothing under the thread backend.

## Variables that are not knobs

`khora` sets **`KHORA_TOOLCHAIN`** and **`KHORA_TOOLCHAIN_FINAL`** itself, on the toolchain it hands a command to, so that a command is handed over twice at most. They do not choose a version: the project's [pin](/docs/reference/manifest/#how-the-pin-is-found) does. With `KHORA_TOOLCHAIN` set by hand, a pin is followed as usual, by `khora --version` too, and your default toolchain is not; with both set, `khora` runs the command itself whatever the project pins. `khora` removes both from its environment when it starts, so a task, or a program under `khora run`, `khora test` or `khora bench`, does not see them.

`khora run`, `khora test` and `khora bench` set **`KHORA_PASSED_ON_SIGNALS`** on the program they start, to pass a `SIGTERM` or `SIGINT` on to it. The program's runtime removes it before `main` begins.

Two more names reach a compiled program and are deliberately not documented above, because setting them is not supported:

- **`KHORA_UNBOXED`** turns off flat layout for small values, across the whole program. Whether a value is laid out inline or behind a header is a compiler decision; it is reachable this way because separating a miscompile from the change that exposed it needed a switch, not because anybody should set it.
- **`KHORA_NO_SIGNALS`** stops the signal watcher from installing. A program running with it set does not shut down gracefully on `SIGTERM` or `SIGINT`, and nothing reports that it did not.

These two are recorded as decisions still to be made rather than as settings. The rest of the `KHORA_*` names in the source are test and packaging scaffolding — they configure the repository's own soak tests and release builds, and do nothing in a shell.
