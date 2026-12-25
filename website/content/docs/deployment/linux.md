---
title: Linux
sidebar:
  order: 3
---

Linux is a primary native deployment target for Khora services.
`x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu` are two of the
triples the release workflow builds, packages, and then uses to compile and run
a program before publishing — see [Supported targets](/docs/deployment/supported-targets/) for the whole
list and for what is deliberately not on it.

## Install the toolchain on the build machine

```bash
curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh | sh
```

That downloads the release for this platform, checks it against the published
`.sha256`, unpacks it into `~/.khora`, and appends a `PATH` line to whichever of
`~/.profile`, `~/.bashrc` and `~/.zshrc` already exist. Nothing is compiled,
nothing needs root. To undo it, `rm -rf ~/.khora` and delete that line, which is
marked `# added by the Khora installer`.

For a build machine, pin the version and leave the shell profiles alone. For a
published candidate, substitute its full version (`0.5.0-rc.5`) in both this
command and your project's pin:

```bash
curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh \
  | sh -s -- --version 0.5.0 --to /opt/khora --no-modify-path
export PATH="/opt/khora/bin:$PATH"
```

`sh -s --` is how arguments reach a script that is being piped. `--pre` adds
release candidates to what a plain run would take; a plain run never reaches
one, because candidates are published as GitHub pre-releases.

**One thing is not in the download and cannot be: a linker.** A Khora program
is a native object that has to be linked against this platform's C runtime, and
the driver that knows where those live belongs to the platform. Install
`clang` or `gcc` from the package manager. The installer checks before
downloading anything and warns rather than refusing, so a missing linker shows
up at `khora build` if you skip it.

## Build

```bash
khora install                # only if the project has dependencies; needs git
khora check .
khora test .
khora build . --release
```

The executable is `build/<package>`. Run it:

```bash
./build/myservice
```

Nothing else is copied to the target host. The binary carries the Khora runtime
and does not need `std/`, the compiler, or a language VM beside it. What it does
need is the system libraries it was linked against — a default build with the
glibc toolchain is dynamically linked against glibc and gcc's `libgcc_s.so.1`,
which a minimal image may lack (Debian has it in `libgcc-s1`), and one with the
musl toolchain, which is what Alpine, Debian 12 and Ubuntu 22.04 get, is
static — and `ca-certificates`, if the service opens outbound TLS
connections, because a `TlsClient` verifies against the machine's own trust
store. To need no C library at all, build a static executable with
`--target x86_64-unknown-linux-musl` (or `aarch64-unknown-linux-musl`); see
[Static executables](/docs/deployment/supported-targets/#static-executables-musl).

**Strip the debug information before you ship it.** A release build emits none
for your Khora code, but the runtime linked into every program carries its own
— most of a release binary's size. `strip --strip-debug` removes that and
nothing else, so a program behaves the same and a trap's backtrace is what it
was: the names of the functions the optimizer did not inline, without lines.

```bash
strip --strip-debug build/myservice
```

A bare `strip` saves a little more by removing the symbol table too, and then
every backtrace frame reads `<unknown>`. Keep an unstripped copy if you want a
debugger to see the runtime's frames.

**Build on the architecture you deploy to, or build static.** A dynamically
linked program for another architecture is not supported: `KHORA_TARGET` makes
the compiler emit for another triple, but the link needs that triple's glibc.
A static musl executable is the exception — every Linux toolchain builds one
for either architecture, given `clang` and `ld.lld`.

## Running it under systemd

Khora contributes nothing special here — the unit is the ordinary one for a
native binary, which is the point:

```ini
[Unit]
Description=myservice
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=/usr/local/bin/myservice
WorkingDirectory=/var/lib/myservice
User=myservice
Group=myservice
Restart=on-failure
# A clean stop after SIGTERM exits 130; without this, systemd records it as a failure.
SuccessExitStatus=130
# Longer than the router's eight seconds for requests in flight, with room for finalizers.
TimeoutStopSec=30

[Install]
WantedBy=multi-user.target
```

```bash
sudo install -m 0755 build/myservice /usr/local/bin/myservice
sudo systemctl daemon-reload
sudo systemctl enable --now myservice
journalctl -u myservice -f
```

`WorkingDirectory` is worth setting deliberately, because it decides what a
relative path names **and what a relative grant covers**. Both are resolved
against the directory the process was started in, and neither against the
one that held `khora.toml`. Under the unit above, an `[permissions.fs]` grant
of `./data/**` is `/var/lib/myservice/data`; the same binary started from
`/srv/other` may read `/srv/other/data` and is refused its own files.

To grant one place wherever the service is started, write the grant as an
absolute path, `/var/lib/myservice/data/**`, and open the files by absolute
path too. An absolute grant does not cover `data/x.txt`, and `./data/**` does
not cover `/var/lib/myservice/data/x.txt`, even when that is the same file.
[Capabilities](/docs/reference/capabilities/) has the rules.

**The port is part of the manifest under `default = "deny"`.** A service that
reads its port from the environment can only bind the ones `[permissions]
listen` grants, so the port in the unit file and the grant have to agree:

```toml
[permissions]
default = "deny"
listen = ["8080"]          # or a range the operator may choose from: "8000-8099"
network = ["127.0.0.1:5432"]
env = ["PORT", "DATABASE_URL"]
```

A port the grant does not cover is refused before anything is bound, with
`HttpError::Denied` naming the address, rather than served. `network` is what
the service dials; it grants no port to listen on.

**Behind a reverse proxy on the same machine, bind loopback.** A service that
only nginx or Caddy should reach listens on `127.0.0.1` and grants that
address alone, so neither a typo in the program nor a firewall rule left open
puts it on the network:

```toml
[permissions]
default = "deny"
listen = ["127.0.0.1:8080"]   # binding 0.0.0.0:8080 is refused
```

```khora
Router::listen(router, "127.0.0.1", 8080)!
```

A service that answers the network itself binds `"0.0.0.0"` under a grant
with no address or one naming `0.0.0.0`. For IPv6 as well it binds `"::"`,
which answers IPv4 too only when IPv4 on every interface is granted: `8080`
covers both, while `[::]:8080` alone answers IPv6 only.

`std::log` writes one JSON object per line to standard error, which is where
`journalctl` and every container log collector already look; there is no log
file to rotate unless you make one.

## Shutdown

**A `SIGTERM` from `systemctl stop` becomes a cancellation at the root of the
program.** Nursery cancellation runs, `scoped` finalizers run, and the process
exits 130. `systemd` counts only 0 and a death by `SIGTERM` as a clean stop
unless told otherwise, which is what `SuccessExitStatus=130` in the unit above
does.

**An HTTP server finishes its requests first.** It stops accepting, closes the
connections with no request on them, and gives the requests it has begun up to
eight seconds, or what `Router::stopping_within` says; the cancellation follows
the last answer. [Stopping a
service](/docs/cookbook/http-service/#stopping-a-service) has the order.

**`TimeoutStopSec` has to be longer than that limit**, with time to spare for
the finalizers: when it runs out, `systemd` sends `SIGKILL` and nothing more
runs. Its usual default, 90 seconds, is long enough for the router's. Nothing
in the runtime limits how long finalizers take, so for those the number in the
unit file is the only one.

A second `SIGTERM` during the wait for requests cancels the program at once.
One sent when it is already canceled ends the process where it is.

One shape still ends the process without a clean stop, and a service that must
survive it should be written so that being killed at an arbitrary instant
is survivable — commit before acknowledging, and let the next start recover:
a `main` that reaches **no cancellation point at all** — no loop, no
blocking call, no call to a function that has one. There is nowhere in it to
stop, so the runtime uses the default disposition and the process dies at
wait-status 143 with no finalizers rather than hanging. Any `main` that
loops, serves or waits has a cancellation point, whatever its `raises` row. A
fiber dialing out is not that case: a cancel ends a `connect_to` wherever it
is waiting.

[Cancellation-safe
resources](/docs/cookbook/cancellation-safe-resources/) is the pattern, for a
deploy as much as for a nursery.
