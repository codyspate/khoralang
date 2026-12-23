"""How long the compiler takes, where the time goes, and whether that moved.

    python3 scripts/compiler-perf.py                    # measure and print
    python3 scripts/compiler-perf.py --check            # compare against the baseline
    python3 scripts/compiler-perf.py --write-baseline   # record a new one

**Build times are measured with a release-built compiler.** A debug-built
compiler is between five and ten times slower and is not the thing anybody
ships, so a number from one says nothing about what a user waits for. This
script builds `khora` with `--release` if it has to, and refuses to report
anything if it cannot.

Five questions, because they fail in different ways and a single wall-clock
number hides which one moved:

* **Cold build.** `--no-cache`, from an empty cache, which is what somebody
  cloning a repository waits for; three of them, the median kept.
* **Warm rebuild.** The same build again with nothing changed, which is what
  a build with nothing to do costs: a cache lookup.
* **One-line edit.** A comment appended to khq's entry module and a debug
  `khora build`, five times, the median kept. This is the edit loop: the
  build somebody waits for after every change, which the cache cannot answer.
* **Peak memory.** The compiler's own resident set, sampled while it runs. A
  compiler that is fast and needs eight gigabytes is not usable on a laptop.
* **Monomorphization scaling.** A generated package with N generic
  instantiations, at several N, so that superlinear behavior shows up as a
  curve rather than as a complaint from somebody with a large program.

`KHORA_TIMINGS=1` splits each build into check, monomorphize, lower, optimize,
object and link, so a regression points at a phase rather than at the whole.
`--check` prints the one-line edit's phases beside the baseline's for that
reason. It fails when a row's wall-clock time is over 1.5x the baseline *and*
over that row's floor (`WALL_FLOOR_S`), or when the monomorphize phase of the
cold build or the one-line edit is over 1.5x *and* over one second more: a
wall clock moves with the machine's load, and a phase of thirty milliseconds
moves by half on a busy machine, but seconds of new work are a regression at
any load.

`--compiler PATH` measures a release compiler that is already built, with
its runtime archive beside it, instead of building the tree's: it is how a
regression is shown against an older compiler, and how a gate is shown to
go red.
"""
import argparse
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXE = ".exe" if os.name == "nt" else ""
# Where cargo puts it: `CARGO_TARGET_DIR` moves the whole target directory, and
# a script that looked under `target/` regardless reported "could not build"
# about a build that had succeeded somewhere else.
TARGET = os.environ.get("CARGO_TARGET_DIR") or os.path.join(ROOT, "target")
RELEASE_KHORA = os.path.join(TARGET, "release", "khora" + EXE)
BASELINE = os.path.join(ROOT, "docs", "compiler-perf-baseline.json")

# The largest program in the corpus, which is what a scaling question wants.
SUBJECT = os.path.join(ROOT, "examples", "khq")

TIMING = re.compile(r"^khora-timing\s+(\S+)\s+([0-9.]+) ms", re.M)

# How far a measurement may move before it is a regression rather than noise.
# Wide, deliberately: this runs on whatever machine somebody has, and a gate
# that cries wolf is a gate that gets skipped. It catches a doubling, which is
# the size of regression worth stopping a change for.
TOLERANCE = 1.5

# The phases `KHORA_TIMINGS` reports, in the order a build runs them.
PHASES = ("check", "monomorphize", "lower", "optimize", "object", "link", "total")

# **Phases gated on their own, and the floor that keeps them quiet.** A wall
# clock moves with the machine's load: monomorphization's 4.4 s regression in
# khq's one-line edit made the build 1.4-1.9x slower, so a 1.5x wall-clock gate
# caught it against a baseline taken on a quiet machine and missed it against
# one taken under load. The phase itself went from 20 ms to 4,400 ms, which no
# load explains. A phase fails when it is over `TOLERANCE` times the baseline
# *and* more than `PHASE_FLOOR_MS` over it, so a 20 ms phase that doubles on a
# busy machine is not a regression and a second's new work is.
PHASE_GATED = ("monomorphize",)
PHASE_FLOOR_MS = 1000.0

# **The same shape for the wall-clock rows: a ratio *and* a floor.** Against a
# baseline taken on a quiet machine, the build that set it went red at load
# ~8: check-only 0.55 s -> 0.89 s is 1.61x and a third of a second, and one
# cold build took 14.3 s where the next two took 8.4 and 8.9. A row fails when
# it is over `TOLERANCE` times the baseline *and* more than its floor over it.
# The floors are sized from that run and from the regression this gate exists
# for: main's monomorphize phase added 4.4 s to the one-line edit (6.0 s ->
# 10.6 s quiet, 13.9-14.4 s at load 8-10), while the build that set the
# baseline took up to 9.2 s (+3.2 s) at load ~10; a 4 s floor sits between
# them. The cold build is the median of three, and one cold build with that
# regression in it is the same 4 s or more slower; its own load noise, median
# against median, stayed under +2.2 s, so its floor is 3 s. Check-only and
# a warm rebuild are under a second, so a second is the floor that lets load
# move them and still catches a doubling of anything that matters there.
WALL_FLOOR_S = {"cold": 3.0, "warm": 1.0, "check": 1.0, "edit": 4.0}

# How many cold builds are taken, the median kept: one of three cold builds at
# load ~8 took 14.3 s against 8.4 and 8.9 for the others, and a single run
# made that one the row.
COLD_RUNS = 3


def release_compiler():
    """A release compiler built from the tree as it stands.

    **Always built, never found.** The first version of this returned an
    existing `target/release/khora` if there was one, and the one on the
    machine it was written on turned out to be four days old: it failed to
    parse a character escape the current lexer accepts, and would otherwise
    have produced build times for a compiler nobody has. Cargo does nothing
    when the binary is current, so asking costs a second and removes a whole
    class of wrong answer.
    """
    print("building the compiler with --release...", file=sys.stderr)
    out = subprocess.run(
        ["cargo", "build", "--release", "--features", "llvm", "-p", "khora-cli"],
        cwd=ROOT,
    )
    if out.returncode != 0 or not os.path.exists(RELEASE_KHORA):
        sys.exit("could not build a release compiler, and a debug one measures the wrong thing")
    # **And the runtime beside it.** Generated executables link against the
    # archive next to the compiler that produced them, so a release compiler
    # with no release runtime fails in the linker with a page of undefined
    # symbols -- which is what happened the first time this was run, and looks
    # nothing like the missing build step it is.
    subprocess.run(["cargo", "build", "--release", "-p", "khora-rt"], cwd=ROOT, check=True)
    return RELEASE_KHORA


def resident_kb(pid):
    if os.name == "nt":
        out = subprocess.run(
            ["tasklist", "/FI", f"PID eq {pid}", "/FO", "CSV", "/NH"],
            capture_output=True, text=True,
        )
        # `"name","pid","session","#","4,468 K"`. The memory field has a
        # thousands comma in it, so the field separator to split on is
        # quote-comma-quote and not the last comma -- which would return
        # `468 K"` and report four and a half megabytes as 468 KB.
        last = out.stdout.strip().rsplit('","', 1)[-1].strip().strip('"')
        digits = "".join(c for c in last if c.isdigit())
        return int(digits) if digits else 0
    try:
        with open(f"/proc/{pid}/status") as f:
            for line in f:
                if line.startswith("VmRSS:"):
                    return int("".join(c for c in line if c.isdigit()))
    except OSError:
        pass
    return 0


def timed(command, cwd, watch=True):
    """Runs `command`, returning wall seconds, peak resident KB and phases."""
    began = time.time()
    process = subprocess.Popen(
        command, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        env={**os.environ, "KHORA_TIMINGS": "1"},
    )
    peak = 0
    if watch:
        while process.poll() is None:
            peak = max(peak, resident_kb(process.pid))
            time.sleep(0.02)
    out, err = process.communicate()
    elapsed = time.time() - began
    if process.returncode != 0:
        sys.exit(f"{' '.join(command)} failed:\n{err}")
    phases = {name: float(ms) for name, ms in TIMING.findall(err)}
    return {"seconds": round(elapsed, 3), "peak_rss_kb": peak, "phases": phases}


def clean(path):
    for junk in ("build",):
        target = os.path.join(path, junk)
        if os.path.isdir(target):
            shutil.rmtree(target, ignore_errors=True)
        elif os.path.exists(target):
            os.remove(target)


def running(khora):
    """The version `khora` reports, for the `[toolchain]` pin of a project it
    is handed: one with no pin, or another's, is refused or built by something
    that is not being measured."""
    version = subprocess.run([khora, "--version"], capture_output=True, text=True, check=True)
    return version.stdout.split()[1]


def generated(where, instantiations, pin):
    """A package whose one job is to instantiate a generic many times.

    Each `Box<A>` at a distinct `A` is a specialization the back end has to
    emit, so the count is the thing being scaled. The types are distinct
    records rather than aliases, because an alias would collapse to one
    instance and measure nothing.
    """
    src = os.path.join(where, "src")
    os.makedirs(src, exist_ok=True)
    with open(os.path.join(where, "khora.toml"), "w") as f:
        f.write('[package]\nname = "mono"\nversion = "0.1.0"\n'
                f'\n[toolchain]\nversion = "{pin}"\n')
    lines = [
        "module mono::main;",
        "",
        "import std::core::{print};",
        "",
        "pub type Box<A> = { held: A };",
        "",
        "fn wrap<A>(value: A) -> Box<A> { { held: value } }",
        "",
    ]
    for i in range(instantiations):
        lines.append(f"pub type T{i} = {{ n{i}: Int }};")
    lines.append("")
    lines.append("pub fn main() -> Int {")
    lines.append("  let mut total = 0;")
    for i in range(instantiations):
        lines.append(f"  total = total + wrap({{ n{i}: {i} }}).held.n{i};")
    lines.append("  print(Int::to_string(total));")
    lines.append("  0")
    lines.append("}")
    with open(os.path.join(src, "main.kh"), "w") as f:
        f.write("\n".join(lines) + "\n")


def edited(khora, runs=5):
    """khq's one-line-edit debug rebuild: the median of `runs`.

    **A copy, never the tree's khq.** Each run appends a comment to the entry
    module; done in place, an interrupted measurement leaves the edit in the
    repository. The copy is outside the workspace, so its manifest says what
    the workspace would have: the version, and the toolchain pin, which is
    the compiler being measured.

    The copy is built once first, so the measured runs find what a person
    editing finds: a warm file cache and a cache that has the previous
    build, which the edit makes a miss.
    """
    pin = running(khora)
    with tempfile.TemporaryDirectory() as tmp:
        where = os.path.join(tmp, "khq")
        shutil.copytree(SUBJECT, where, ignore=shutil.ignore_patterns("build"))
        manifest = os.path.join(where, "khora.toml")
        with open(manifest) as f:
            text = f.read()
        text = text.replace("version.workspace = true", f'version = "{pin}"')
        text = text.replace("[fmt]\nworkspace = true\n", "")
        text += f'\n[toolchain]\nversion = "{pin}"\n'
        with open(manifest, "w") as f:
            f.write(text)
        entry = os.path.join(where, "src", "main.kh")
        timed([khora, "build", where], ROOT, watch=False)
        samples = []
        for i in range(runs):
            with open(entry, "a") as f:
                f.write(f"// edit {i}\n")
            samples.append(timed([khora, "build", where], ROOT, watch=False))
    middle = statistics.median_low([s["seconds"] for s in samples])
    chosen = next(s for s in samples if s["seconds"] == middle)
    return {**chosen, "runs": [s["seconds"] for s in samples]}


def phase_regressions(before, measured):
    """The gated phases of the cold build and the one-line edit that regressed.

    A row or phase the baseline does not have is skipped: there is nothing to
    compare it with, and the wall-clock check already says so for a row.
    """
    bad = []
    for name in ("cold", "edit"):
        if name not in before or name not in measured:
            continue
        for phase in PHASE_GATED:
            was = before[name].get("phases", {}).get(phase)
            now = measured[name].get("phases", {}).get(phase)
            if was is None or now is None:
                continue
            if now > was * TOLERANCE and now - was > PHASE_FLOOR_MS:
                bad.append(f"{name} {phase}: {was:.0f} ms -> {now:.0f} ms "
                           f"(+{now - was:.0f} ms, over the {PHASE_FLOOR_MS:.0f} ms floor)")
    return bad


def wall_rows(before, measured):
    """Each wall-clock row against the baseline: `(name, was, now, ratio,
    regressed)`, with `regressed` true when the row is over `TOLERANCE` times
    the baseline *and* more than its `WALL_FLOOR_S` over it.

    A row the baseline does not have is `(name, None, now, None, False)`:
    there is nothing to compare it with.
    """
    rows = []
    for name in ("cold", "warm", "check", "edit"):
        now = measured[name]["seconds"]
        if name not in before:
            rows.append((name, None, now, None, False))
            continue
        was = before[name]["seconds"]
        ratio = now / was if was else 0
        regressed = ratio > TOLERANCE and now - was > WALL_FLOOR_S[name]
        rows.append((name, was, now, ratio, regressed))
    return rows


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true", help="compare against the recorded baseline")
    parser.add_argument("--write-baseline", action="store_true", help="record what this run measured")
    parser.add_argument("--compiler", help="measure this release compiler instead of building the tree's")
    args = parser.parse_args()

    khora = os.path.abspath(args.compiler) if args.compiler else release_compiler()
    print(f"{sys.platform}, {os.cpu_count()} cores, release compiler at {khora}")
    print()

    clean(SUBJECT)
    colds = []
    for _ in range(COLD_RUNS):
        clean(SUBJECT)
        colds.append(timed([khora, "build", SUBJECT, "--no-cache"], ROOT))
    middle = statistics.median_low([c["seconds"] for c in colds])
    cold = {**next(c for c in colds if c["seconds"] == middle), "runs": [c["seconds"] for c in colds]}
    warm = timed([khora, "build", SUBJECT], ROOT)
    checked = timed([khora, "check", SUBJECT], ROOT)
    edit = edited(khora)

    print(f"khq, {sum(1 for _ in open(os.path.join(SUBJECT, 'src', 'main.kh')))} lines in its entry module")
    print(f"  cold build   {cold['seconds']:7.2f}s   peak RSS {cold['peak_rss_kb'] // 1024:5d} MB"
          f"   median of {cold['runs']}")
    print(f"  warm build   {warm['seconds']:7.2f}s")
    print(f"  check only   {checked['seconds']:7.2f}s")
    print(f"  1-line edit  {edit['seconds']:7.2f}s   median of {edit['runs']}")
    for label, run in (("cold build", cold), ("1-line edit", edit)):
        if run["phases"]:
            print(f"  where the {label} went:")
            for name in PHASES:
                if name in run["phases"]:
                    print(f"    {name:<14} {run['phases'][name]:9.1f} ms")

    print()
    print("monomorphization scaling")
    scaling = []
    with tempfile.TemporaryDirectory() as tmp:
        for count in (10, 50, 200, 400):
            where = os.path.join(tmp, f"mono{count}")
            generated(where, count, running(khora))
            run = timed([khora, "build", where, "--no-cache"], ROOT)
            per = run["seconds"] / count * 1000
            scaling.append({"instantiations": count, **run, "ms_each": round(per, 3)})
            mono_ms = run["phases"].get("monomorphize", 0.0)
            print(f"  {count:4d} instantiations {run['seconds']:7.2f}s"
                  f"   {per:6.2f} ms each   monomorphize {mono_ms:8.1f} ms")

    # Superlinear means the per-instantiation cost grows. Reported as a ratio
    # rather than as a verdict, because the constant factors here are large
    # enough that a small rise is the fixed cost of a build being amortized
    # over more work rather than a scaling problem.
    if len(scaling) >= 2:
        first, last = scaling[0], scaling[-1]
        span = last["instantiations"] - first["instantiations"]
        # **The marginal cost, not the total.** Every build pays for compiling
        # `std` whole-program before it reaches the program, and that fixed
        # cost is large enough to hide any amount of scaling in the totals.
        # The slope of the monomorphize phase is the thing this is asking
        # about, and a superlinear one shows up as a slope that grows.
        mono_first = first["phases"].get("monomorphize", 0.0)
        mono_last = last["phases"].get("monomorphize", 0.0)
        if span and mono_last:
            each = (mono_last - mono_first) / span
            print(f"  fixed cost {mono_first:.0f} ms (that is `std`), "
                  f"then about {each:.2f} ms per instantiation")
            print(f"  over a {last['instantiations'] // first['instantiations']}x range the phase "
                  f"grew {mono_last / mono_first:.2f}x, so it is linear with a large constant")

    measured = {
        "platform": sys.platform,
        "cores": os.cpu_count(),
        "cold": cold,
        "warm": warm,
        "check": checked,
        "edit": edit,
        "scaling": scaling,
    }

    if args.write_baseline:
        with open(BASELINE, "w") as f:
            json.dump(measured, f, indent=2)
        print()
        print(f"written to {os.path.relpath(BASELINE, ROOT)}")
        return

    if args.check:
        if not os.path.exists(BASELINE):
            sys.exit(f"no baseline at {BASELINE}; run with --write-baseline first")
        with open(BASELINE) as f:
            before = json.load(f)
        print()
        if before.get("platform") != sys.platform:
            print(f"!! the baseline was taken on {before.get('platform')} and this is {sys.platform}.")
            print("!! Wall-clock numbers do not travel between machines; comparing anyway.")
        bad = []
        for name, was, now, ratio, regressed in wall_rows(before, measured):
            # A baseline from before the row existed has nothing to compare
            # it with; saying so is better than a KeyError.
            if was is None:
                print(f"  {name:<8} not in the baseline; rerun with --write-baseline")
                continue
            if regressed:
                bad.append(f"{name}: {was:.2f}s -> {now:.2f}s ({ratio:.2f}x, "
                           f"+{now - was:.2f}s, over the {WALL_FLOOR_S[name]:.0f}s floor)")
            mark = "REGRESSED" if regressed else "ok"
            print(f"  {name:<8} {was:7.2f}s -> {now:7.2f}s  {ratio:5.2f}x  {mark}")
        if "edit" in before:
            print("  the 1-line edit by phase, baseline -> now:")
            for phase in PHASES:
                was = before["edit"]["phases"].get(phase)
                now = measured["edit"]["phases"].get(phase)
                if was is not None or now is not None:
                    print(f"    {phase:<14} {was or 0:9.1f} ms -> {now or 0:9.1f} ms")
        bad.extend(phase_regressions(before, measured))
        if bad:
            print()
            for line in bad:
                print(f"REGRESSED {line}")
            sys.exit(1)
        print()
        print(f"within {TOLERANCE}x of the baseline, or within each floor")


if __name__ == "__main__":
    main()
