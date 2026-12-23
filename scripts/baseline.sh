#!/bin/sh
# The correctness baseline Phase 9 must preserve.
#
# Reuse analysis and FBIP change when memory is allocated and freed, and
# `docs/design/compatibility.md` decides that no program may depend on that. So
# what this checks is everything else: that programs still compile, still say
# the same things, and still answer ordinary clients the same way.
#
# It does not check throughput. That is `bench/README.md`, run by hand, because
# a number from a machine that is also running a test suite is not a number.
#
#     sh scripts/baseline.sh
#
# Exits non-zero on the first failure, and says which step.
#
# **It also leaves a receipt**, `.khora-gate-full`, naming the tree it passed
# for. `scripts/gate.sh` reads it, and the pre-push hook
# `scripts/install-hooks.sh` writes calls that. An exit status can be dropped
# by the shell chain around this script — that has put three commits on a red
# baseline, most recently a `| grep` taking grep's status — and a file on disk
# cannot be. Roadmap 13.20.
#
# `scripts/check.sh native` leaves `.khora-gate-fast` the same way, and passing
# this one satisfies that one. Roadmap 14.32.
set -e

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

# Removed first, so that a run which dies halfway leaves no receipt at all
# rather than a stale one. Every early exit below is a failure, and every one
# of them now says so twice: a non-zero status, and nothing on disk.
receipt="$root/.khora-gate-full"
# The fast receipt goes too: this run is about to answer for both, and a stale
# `fast` sitting beside a failed `full` would be a receipt for a tree whose
# baseline is not known to pass.
rm -f "$receipt" "$root/.khora-gate-fast"
# **`target/` is not always the target directory.** `CARGO_TARGET_DIR`
# moves it, which a machine building two platforms out of one checkout has
# to do -- and this then looked for a compiler that was never going to be
# there and reported every documentation block unparseable, including on
# pages nobody had touched. A gate that fails everywhere it is run somewhere
# new teaches people to ignore it.
target="${CARGO_TARGET_DIR:-target}"
khora="$target/debug/khora.exe"
[ -x "$khora" ] || khora="$target/debug/khora"

# `khora build` puts a package's program in the package's own `build/`, named
# after the package and given the host's executable extension -- so `core_demo`
# is `build/core_demo.exe` on Windows and `build/core_demo` everywhere else.
built() {
    [ -x "$1.exe" ] && printf '%s\n' "$1.exe" || printf '%s\n' "$1"
}

# **Each step announces itself and times the one before it.** A gate taking
# twenty minutes on three runners is worth knowing the shape of, and every
# proposal to make it faster is a guess until there is a table. The previous
# step's seconds print with the next step's name, so a reader scanning the
# log sees where the time went without adding anything up.
#
# `date +%s` rather than `SECONDS`, which is a bashism and this runs under
# `sh`. A shell that cannot answer prints no timing rather than failing the
# gate over one.
baseline_started=$(date +%s 2>/dev/null || echo "")
step_started=""
step_name=""
step() {
    now=$(date +%s 2>/dev/null || echo "")
    if [ -n "$step_started" ] && [ -n "$now" ]; then
        printf '    (%s took %ss)\n' "$step_name" "$((now - step_started))"
    fi
    step_started="$now"
    step_name="$1"
    printf '\n=== %s\n' "$1"
}

# The last step has nobody to announce it, so the tail and the total are
# printed by hand once everything has passed.
finished() {
    now=$(date +%s 2>/dev/null || echo "")
    if [ -n "$step_started" ] && [ -n "$now" ]; then
        printf '    (%s took %ss)\n' "$step_name" "$((now - step_started))"
    fi
    if [ -n "$baseline_started" ] && [ -n "$now" ]; then
        printf '\n=== the whole baseline took %ss\n' "$((now - baseline_started))"
    fi
}

step 'the checks that need nothing built'
# **First, because they take a second and the suite takes twenty minutes.**
#
# Every check below reads text: source, documents, the rules file. None needs a
# compiler, a runtime archive or a target directory -- so running them after the
# suite means a missing line in `backend-rules.txt` is discovered twenty-five
# minutes into a CI job, and on the platform that is slowest to get there. That
# happened three runs in a row, and each turnaround was most of an hour for a
# failure a shell could have reported before the first crate compiled.
#
# They stay in one step so the ordering cannot drift back: anything that needs
# only `sh` belongs above `cargo`, and the way to keep that true is to have one
# place where such a thing goes.
sh "$root/scripts/no-mangled-text.sh"
sh "$root/scripts/check-api-examples.sh"
sh "$root/scripts/check-backend-rules.sh"
sh "$root/scripts/check-cited-tests.sh"
sh "$root/scripts/check-pin.sh"
sh "$root/scripts/no-bare-unsafe.sh"
sh "$root/scripts/check-share.sh"
sh "$root/scripts/check-readiness.sh"
sh "$root/scripts/check-claims.sh"
# A test helper compiled where none of its callers is: dead code there, and a
# clippy failure on the one runner that builds that configuration.
python3 "$root/scripts/cfg-callers.py" --self-test
python3 "$root/scripts/cfg-callers.py"

step 'the runtime archive the suite links against'
# **The gate could not run on a clean clone, and said the opposite.** The note
# below promises that somebody who has just cloned this can run it without
# installing anything. They could not: dozens of `khora-cli` tests shell out to
# `khora build`, which needs `khora_rt.lib` on disk, and nothing had put one
# there. `cargo nextest run --workspace` builds *test targets and what they
# depend on*, and no test binary depends on the staticlib -- `khora-rt` is
# built as an rlib and its `staticlib` half is never emitted. On a machine that
# had built before, the file was already sitting in `target/` and the step
# passed, which is why this survived: the gate only worked once you no longer
# needed it to.
#
# 39 failures in one run, every one of them `the Khora runtime archive
# (khora_rt.lib) was not found for this target`.
cargo build -p khora-rt

step 'the native suite'
# `cargo nextest` when it is installed, and `cargo test` when it is not.
#
# **Measured, not assumed: 116s against 271s** for the same 1527 tests on the
# same machine. `cargo test` runs one test *binary* at a time and parallelizes
# only within it, which is why 271 seconds of wall clock sat on 262 seconds of
# in-binary time; nextest gives each test its own process and runs many at
# once. `.config/nextest.toml` is where the tests that cannot take that are
# named.
#
# A fallback rather than a requirement, because a contributor who has just
# cloned this should be able to run the gate without installing anything.
if command -v cargo-nextest > /dev/null 2>&1; then
    cargo nextest run --workspace --features llvm --no-fail-fast
    # **And the doctests, which nextest does not run and will not.** It drives
    # libtest binaries; rustdoc compiles each example into a program of its own
    # and has no such binary to drive. There are four, in `khora-db`,
    # `khora-manifest` and `khora-syntax`, and none of them need LLVM — eleven
    # seconds to not quietly lose the examples in the documentation.
    cargo test --workspace --doc
else
    printf '  cargo-nextest is not installed; falling back to cargo test.\n'
    printf '  It is about 2.3x slower: cargo install cargo-nextest\n'
    cargo test --workspace --features llvm
fi

step 'clippy, all targets'
cargo clippy --workspace --features llvm --all-targets -- -D warnings

step 'the runtime under an optimizer'
# **The configuration the scheduler's own evidence needed and never had.**
# `soak.rs` asserts on `coro::resuming_now`, that counter was
# `debug_assertions` only, and the call sites were not gated -- so
# `cargo test -p khora-rt --release` did not compile at all, `khora-rt` was the
# only crate in the workspace of which that was true, and the two adversarial
# tests had run nowhere but debug. They are about which worker owns a fiber
# across a handover, and an optimizer reordering those accesses is the reason
# to run them; a debug-only proof is the weakest place to have made it.
#
# `fiber-audit` is what puts the counter back in a release build. The step
# above already ran these unoptimized, so this is the second run rather than
# the only one. Roadmap 16.4.
cargo test -p khora-rt --release --features fiber-audit

step 'the runtime archive defines what the code generator calls'
# `libkhora_rt.a` is not built by `cargo build -p khora-cli` -- it is a separate
# artifact, and a stale one is what every generated program links. Roadmap 16.11.
sh "$root/scripts/check-runtime-symbols.sh"

step 'the test fixtures agree with `std` about its signatures'
# The LLVM suite's fixtures are Khora programs embedded in Rust string
# literals, and each declares its own copy of whatever `std` items it uses. A
# `std` signature change leaves them compiling against the old one until the
# checker refuses them -- as a wall of unrelated errors, twenty-eight minutes
# in. `Fiber::wait` gaining a `raises` row broke twenty-five call sites across
# eight files that way, and a grep for callers in `std/`, `packages/` and
# `examples/` finds none of them, because they are not `.kh` files.
sh "$root/scripts/check-fixture-signatures.sh"

step 'the published grammar matches the lexer'
# `docs/grammar.ebnf` is served to MCP clients and mirrored into the public
# reference, and at 1.0 language syntax stops changing without a major version
# -- so it is the artifact people are held to, and nothing checked it. It had
# named `export` as the visibility keyword, which the lexer does not have.
sh "$root/scripts/check-grammar.sh"

step 'two implementations of one contract still agree'
# **The class of defect this repository actually produces.** Seven were found
# in one day and every one was the same shape: two components, each correct on
# its own, that had stopped saying the same thing. `std::permissions::granted`
# against `khora_manifest::granted_path` diverged twice -- over a `..` segment
# and over a `.` one -- and both were found by somebody reading the two files
# side by side, which is not a thing that happens on a schedule.
#
# The tests run inside the workspace suite too; they are named here because a
# failure among fifteen hundred others does not say "two implementations of one
# contract have parted company", and that sentence is the point of them.
# `scripts/check-agreement.sh` lists the pairs and says how to add one.
sh "$root/scripts/check-agreement.sh"

step 'and the build with no backend'
# **The configuration nothing was checking.** Every step above passes
# `--features llvm`, so the `#[cfg(not(feature = "llvm"))]` stubs are compiled
# by nothing here -- and one of them drifted out of step with the function it
# stands in for, which meant `cargo build -p khora-cli` did not compile for as
# long as it took somebody to try it. That is the build `CONTRIBUTING.md`
# recommends for work on the front end, because it is much faster.
#
# `check` rather than `clippy`: the lints have already run over the same code
# with the feature on, and what is being asked here is whether it compiles at
# all.
cargo check --workspace --all-targets

step 'no doc comment on the wrong item'
# The sibling of the check above, and the same kind of defect: an edit produces
# something valid that says the wrong thing. Twenty-seven doc comments in this
# tree had been separated from the item they were written for, eleven of them
# describing something else entirely, and every test passed the whole time --
# `std_surface` counts doc comments and the count never moved.
sh "$root/scripts/no-stranded-docs.sh"

step 'the corpus checks'
# `std` on its own, because it is not a workspace member: it is found beside
# the compiler rather than resolved through a manifest, and it has no
# `khora.toml` at all.
"$khora" check std
# The two WebAssembly families' `std` are other files (`_wasm`, `_plugin`),
# which a check for this host never reads; and under `plugin` the plugin's
# forging rule applies, as it does to a plugin build.
KHORA_TARGET=wasm "$khora" check std
KHORA_TARGET=plugin "$khora" check std
# And everything else in one command. This used to be a `for` loop over
# `examples/*/` with a comment explaining that each example is its own package
# and a walk over the directory would resolve one manifest for four programs.
# That comment was a workaround for a missing feature; `[workspace]` in the
# root `khora.toml` is the feature. Roadmap 14.13.
"$khora" check .

step 'the corpus is formatted'
"$khora" fmt std --check
KHORA_TARGET=wasm "$khora" fmt std --check
KHORA_TARGET=plugin "$khora" fmt std --check
"$khora" fmt . --check

step 'the standard library reference matches the standard library'
# `--check` writes nothing and fails if the checked-in pages are stale, which
# is the only way generated documentation stays true: a page regenerated by
# hand, sometimes, is a page that is wrong at the moment somebody reads it.
"$khora" doc std --out website/content/docs/stdlib/api --check

step 'the documentation is addressed to a reader'
# **A doc comment is written by whoever just changed the code**, so it comes out
# in their voice: what was wrong before, which attempt fixed it, which errata
# has the argument, which file under `docs/design/` holds the rest. True, and
# none of it belongs on a page somebody reads to find out what a function does
# — a repository path does not resolve from a browser, and "this used to trap"
# is a claim about a version nobody can run. Errata 74.
sh scripts/check-maintainer-notes.sh > /dev/null
bash scripts/no-maintainer-notes.sh

step 'every KHORA_* a user can set is documented or deliberately not'
# **An environment variable is a public interface that nothing declares.** It
# has no signature, no manifest key and no `--help` entry, so the only way a
# reader finds one is by being told -- and `KHORA_HOME`, which decides where
# every cached artifact on the machine lands, was read by two crates and named
# on no page at all. This compares what shipped code reads against the
# reference page and two lists in the script, and fails on a name in none of
# them. Under a second; it reads source rather than building anything.
sh scripts/check-environment-surface.sh

step 'the hand-written examples compile'
# **The 580 in the Guide, the Reference and the Cookbook had never been
# compiled at all, and 55 of them did not.** That is what this step is for.
#
# **The 993 under `stdlib/api` are still not compiled, and the sentence that
# stood here said they were.** It argued that `khora doc std --check` keeps
# them honest "because they come from `///` comments this gate already
# compiles". Neither half is true. `khora check std` type-checks the standard
# library's *code*; `khora doc std --check` compares a generated page against
# the comment it was generated from. Nothing looks inside the fenced blocks in
# those comments, and `check-docs.sh` skips `stdlib/api` outright.
#
# The proof is `std::ai`: both its examples imported `Model` and `Embedder`,
# types that have never existed in this repository, and no gate ever said so.
# They were found by reading the module in order to delete it.
#
# Closing this means running the loop below over `stdlib/api` too -- 993 more
# blocks against roughly 200 today, so it is a real cost and a decision. What
# is not a decision is the claim: a gate may be narrow, and may not say it is
# wide.
#
# About three minutes, nearly all of it `khora parse` starting up. It is slower
# than every other step here and is worth it: a documentation example that no
# longer compiles is the failure a reader meets before any other.
bash scripts/check-docs.sh

step 'a mistake planted in an example is found'
bash scripts/plant-doc-cases.sh

step 'the documentation site assembles and its links resolve'
# **The gate did not build the site, and the site was broken for a week.**
# Three links to `CONTRIBUTING.md` and friends on GitHub were rejected by the
# link checker -- correctly shaped, wrongly classified -- and `npm run build`
# failed. Nothing here noticed, because this script covered every other tree in
# the repository and not that one, and the CI workflow that would have caught it
# only runs on a push.
#
# `sync-docs.mjs` rather than `npm run build`: it is plain Node with no
# dependencies, so it needs no `npm install` and adds about a second. It is also
# the part that broke -- it copies the content tree and refuses a link that does
# not resolve. The Astro build proper stays in CI, where the dependencies live.
if command -v node > /dev/null 2>&1; then
    ( cd website && node scripts/sync-docs.mjs )
else
    # Loudly, not silently. A gate step that quietly skips is a gate with a
    # hole, and this one is cheap enough that the only reason to skip it is a
    # machine with no Node on it at all.
    echo "!! node is not installed, so the documentation site was not checked" >&2
    exit 1
fi

step 'a released documentation tree is the tag it says it is'
# `/docs/v0.1/` claims to document what `v0.1.0` published. Nothing about the
# directory would show the difference if it did not, so the tag it was cut from
# is recorded in `versions.mjs` and checked here. Pages corrected after a
# release are legitimate and are listed rather than failed; a `cutFrom` naming
# a tag that does not exist is not.
bash scripts/check-released-docs.sh

step 'cutting a version from a tag produces no link back to main'
# The gate above checks the trees already cut; this exercises `cut-docs.sh`
# itself, end to end, in a scratch clone -- including from a directory other
# than the repository root, which is the shape that once left the rewrite
# call unreachable and a half-made tree behind.
bash scripts/test-cut-docs-no-main-links.sh v0.4.0

step 'the release lists exactly the package versions with no tag'
# The release workflow's package-tags job runs `tag-packages.py`; this runs
# it against a scratch repository and its bare origin, `--push` included.
sh scripts/test-tag-packages.sh

step 'the gate catches every spelling main can show up as'
# One case at a time: `blob/main`, `tree/main`, `raw/main`, `edit/main`,
# `commits/main`, `blame/main`, `blob/HEAD`, `blob/refs/heads/main`,
# `raw.githubusercontent.com/.../main/`, the same in an `.mdx` file, and the
# controls -- a correctly pinned link, and the two kinds of link that
# correctly stay on `main`.
bash scripts/plant-main-link-cases.sh

step 'every member passes its own tests'
# A package whose tests nobody runs is a package with no tests. `khora test`
# compiles the `test` blocks into their own executable and runs it — the same
# path a user of the language would take.
#
# **A fixed list of packages here let tests go unrun.** `otlp`'s twelve and
# `risk_analyzer`'s two ran nowhere while the list left them out, and one of
# `risk_analyzer`'s had been failing. `khora test .` at the root, like
# `khora check .` above, tests every member, so a new package or example is
# covered without anyone editing this file.
#
# That includes `tests/std-suite`, which is how `std` is checked: a consumer
# of `std` rather than a part of it, and one compile for all its assertions.
"$khora" test .

step 'every reference application builds'
# `ledger_service` is here for the same reason the packages are: it depends on
# `packages/postgres`, so building it is what catches a package change that
# breaks its only real consumer. It is not *run* here -- that needs a database,
# which `crates/khora-codegen-llvm/tests/postgres.rs` gates on KHORA_POSTGRES.
#
# `--no-cache`, because this step's claim is that the compiler builds them and
# not that it built them once. 14.17's key includes the compiler binary, so a
# hit is only possible when the compiler and the sources are both unchanged and
# a cached build would not actually be hiding anything -- but a gate that can
# be satisfied by a lookup is a gate with a moving part, and this one is the
# receipt everything else is measured against.
for app in examples/core_demo examples/risk_analyzer examples/link_shortener \
           examples/ledger_service examples/khq; do
    "$khora" build "$app" --no-cache
done

step 'the build cache answers, and answers with the right bytes'
# The claim 14.17 rests on, checked against the real corpus rather than a
# fixture: a release build reused from the cache is byte-identical to one made
# with `--no-cache`. That only holds because 13.10 made release reproducible,
# so this is also a standing check that it still is.
cached=$(mktemp -d)
"$khora" build examples/core_demo --release --no-cache -o "$cached/fresh" > /dev/null
"$khora" build examples/core_demo --release -o "$cached/reused" > /dev/null
if cmp -s "$cached/fresh" "$cached/reused"; then
    printf '  ok    a release hit is the artifact the build would have produced\n'
else
    printf '  FAILED  a cached release build differs from a fresh one\n' >&2
    rm -rf "$cached"
    exit 1
fi
rm -rf "$cached"

step 'the reference applications that end on their own, run'
"$(built ./examples/core_demo/build/core_demo)" > /dev/null

step 'an ordinary client gets ordinary answers'
sh "$root/scripts/http_conformance.sh"

# The runtime's reactor is `WSAPoll` here and `poll` everywhere else, and only
# one of those runs on this machine. WSL2 is a real kernel with real sockets, so
# it answers the question for Linux at no cost. Skipped rather than failed when
# there is no WSL: this is a Windows developer's extra check, not a requirement.
#
# **`wsl -e true`, not `command -v wsl` and not `wsl -l -q`.** A GitHub
# `windows-latest` runner has `wsl.exe` on PATH and no distribution behind it.
# `command -v wsl` finds the executable, and `wsl -l -q` succeeds too: with
# nothing installed it reports that in its output and still exits zero. Both
# answer "is there a wsl.exe", and the question is "is there a Linux".
#
# Running something is the only answer that cannot be wrong, because it is the
# thing the check goes on to do. `wsl -e true` needs a distribution that starts
# and executes a command; anything less than that and the step below could not
# have run anyway.
if wsl -e true >/dev/null 2>&1; then
    step 'the runtime on Linux, through WSL'
    # **Kept, not discarded.** This was `> /dev/null`, and when the Linux check
    # exited 101 the baseline log ended mid-sentence with no error anywhere in
    # it: every `say` header and every summary line that script writes goes to
    # stdout, so discarding stdout discards the part that names the step. It is
    # the same mistake the repeat loop inside `check-linux.sh` had, one level up.
    linux_log="${TMPDIR:-/tmp}/khora-baseline-linux.log"
    if ! sh "$root/scripts/check-linux.sh" > "$linux_log" 2>&1; then
        printf '  FAILED  the Linux check, kept at %s\n' "$linux_log" >&2
        tail -40 "$linux_log" >&2
        exit 1
    fi
    printf '  ok    khora-rt passes against the POSIX `poll`\n'
else
    printf '\n=== skipping the Linux check: no wsl\n'
fi

step 'the receipt can tell two trees apart'
# **It could not, for one whole commit.** `tree-id.sh` hashed every tracked
# file by handing `git ls-files` to `git hash-object`, and a tracked file that
# is no longer on disk makes that fatal and abandon the rest of its batch — so
# a tree with any deletion in it hashed to the same line no matter what else
# changed. The receipt kept answering and had stopped meaning anything. Errata
# 72. This runs the four cases that catch it, the last of which is an edit made
# while another file is deleted.
sh "$root/scripts/check-tree-id.sh"

# The receipt, last, after every step has passed. What it records is which
# *tree* passed — `sh scripts/tree-id.sh` — so editing a file afterwards
# invalidates it without anybody having to remember that it should.
sh "$root/scripts/tree-id.sh" > "$receipt"

finished
printf '\n=== baseline clean\n'
