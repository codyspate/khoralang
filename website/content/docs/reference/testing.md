---
title: Testing and benchmarks
sidebar:
  order: 20
---

`test` and `bench` are declarations, not a naming convention, and they live
beside ordinary source. Tests run with `khora test`; benchmarks run with
`khora bench`. The declaration syntax is in
[Declarations](./declarations/#tests); this page is how they are used.

## Write a test

A test has a string name and a block:

```khora
module pricing_test;

import std::core::{assert};

fn double(value: Int) -> Int {
  value * 2
}

test "double returns twice its input" {
  assert(double(21) == 42);
}
```

`assert` is a `std::core` function, not a keyword: the `import` line above is
required. It is also legal **only inside a `test` block** — in application code
the compiler answers ``error: `assert` is only allowed inside a `test` block;
elsewhere, `raise` says the same thing and says where it goes``, and it does so
at `khora check`, so the editor shows it as you type rather than the build
finding what the check passed.

Run a package's tests from its root:

```bash
khora test .
```

These are the `test` blocks written in the package, and none of its
dependencies'. A dependency's tests run where they belong, by `khora test`
in the dependency, under its own manifest: run from here, they would be
compiled with this package's `[permissions]`, and a library's suite would
pass or fail by who was testing it. `khora bench` times a package's own
`bench` blocks the same way.

Which files are the package's comes from what each package's sources are,
not from where files sit on disk: a file is the package's when the
package's source walk reaches it and no dependency's does. A file reached
by both, through a symbolic link, is the dependency's, and its tests run
when the dependency is tested. A file named on the command line, as in
`khora test tools/script.kh`, is always tested.

A package with no tests passes and says `no tests`. A directory with no Khora
code in it is an error, as it is for `khora check`.

Filter by a substring of the test name:

```bash
khora test . --filter double
```

## Typed failures

Use the same `catch` or `attempt` that application code uses:

```khora
module users_test;

import std::core::{Raised, Result, assert, attempt};

pub type UserError =
  | NotFound(id: Int)
  | Unavailable(why: String);

fn load_user(id: Int) -> String raises UserError {
  if id == 999 { raise UserError::NotFound(999) } else { "ada" }
}

test "missing users are reported" {
  let result = attempt(fn () => load_user(999)!);

  match result {
    Result::Ok(_) => assert(false),
    Result::Err(failure) => match Raised::only(failure) {
      UserError::NotFound(id) => assert(id == 999),
      UserError::Unavailable(_) => assert(false),
    },
  }
}
```

`attempt`, `Raised` and `Result` are `std::core` names like `assert`, so all
four are on the `import` line. `attempt` hands back the failure as a `Raised`,
and `Raised::only` is the error inside it, for a body that raises one type. `UserError` and `load_user` are declared here to keep the
block runnable; in a real test they come from the module under test.

[Failures](./failures/) is the model behind it.

## Capabilities, supplied by the test

Effectful code takes controlled handlers instead of reaching real services:

```khora
import std::clock::{Clock};

const fixed_clock = handler for Clock {
  unix_seconds: fn () => 1700000000,
  unix_millis: fn () => 1700000000000,
  monotonic_millis: fn () => 5000,
  sleep: fn _millis => (),
};

test "session uses the supplied clock" {
  let session = create_session(user) with {
    clock: fixed_clock,
  };

  assert(session.created_at == 1700000000000);
}
```

The function's `with` row tells the test exactly which outside authority has to
be supplied — there is nothing to discover by reading the body. A named context
can supply an ordinary application environment with one binding overridden for
the test; see [Capabilities](./capabilities/#override-named-context-entries).

`sleep` is one of the clock's operations, so that four-line handler is also how
a test drives a retry loop or a poller without waiting for it. There is no test
runtime and no special mode.

## Failure and cancellation paths

Khora's strongest guarantees are about control flow that does not return
normally, so a test for a resource, a transaction or concurrent work should
cover successful completion, typed failure, cancellation where it applies, and
the cleanup or rollback each of those paths owes. [Cancellation-safe
resources](/docs/cookbook/cancellation-safe-resources/) is that written out.

### A trap fails its test

An `assert` that fails, or a `raise` that escapes, is a *failing test*: it is
reported, the other tests still run, and the process exits 1. A **trap** in a
test's body — dividing by zero, indexing past the end, arithmetic overflow — is
a failing test too. The runner runs each test body under a
[`contain`](./traps/#containing-a-trap-with-contain) of its own, so a trap ends
that test the way a cancellation would: every finalizer the test registered
runs, everything it held is released, and the run goes on with the next test:

```
test a ... ok
khora: test `b traps` trapped: Int division by zero
  at ./src/main.kh:12:18
test b traps ... trapped
test c ... ok

2 passed, 1 failed
```

The `khora:` line names the test and the trap. The `at` line is where the
trap happened, as file, line and column; on Windows, whose line tables carry
no column, as file and line. It needs the line tables a debug build carries:
under `KHORA_PROFILE=release` or `KHORA_DEBUG=0` the sentence is printed
alone, and `KHORA_BACKTRACE=1` adds the whole backtrace.

A trap the runner takes this way does not count against the trap budget
(`KHORA_TRAP_BUDGET`, see [Traps](./traps/#containing-a-trap-with-contain)). The
budget is there so that a server whose requests keep trapping is stopped rather
than answering 500 for ever; a test run is finite, and each such trap ends one
test, so a suite with five hundred trapping tests reports five hundred
failures. A `contain` that a test writes itself is the program's own, and counts
against the budget as it does in a program, with one difference: each test
has a budget of its own, so a test past the budget ends the run as it would end
a program, and no test spends another's. A suite of two thousand tests that
each check a trap is contained runs to the end.

#### What still ends the run

What `contain` cannot contain, the runner cannot either:

- **a trap in a finalizer**. A finalizer runs to finish cleanup, and one cut
  short leaves a process whose state nothing vouches for;
- **a trap on a fiber the test spawned**, unless that fiber has a `contain` of
  its own. A child does not inherit its parent's `contain`, so the trap ends
  the process before any `Fiber::join` can see it, exactly as it does in a
  program;
- **running out of stack**, which prints the message in
  [Running out of stack](./traps/#running-out-of-stack) and ends with the
  platform's stack-overflow status;
- **the runtime's own fatal errors**, printed as `khora runtime: ...`.

A trap among these ends the process with status 134, and the run says what it
did not reach:

```
test a ... ok
khora: Int division by zero on fiber 8
note: re-run with KHORA_BACKTRACE=1 to see where

khora: this ended the test run. 3 test(s) had not been reported: `b traps`, `c`, `d`.
khora: a trap ends the process, so the rest of the run did not happen. `khora test --filter <name>` runs one at a time.
```

Tests run concurrently, so how many verdicts appear before such a trap varies
between runs — a test whose result had not been printed yet is listed as not
reported, even if it would have passed. What does not vary is that the run says
it ended early and names what it did not reach, and `khora test --filter
<name>` runs the others while one of these is being fixed.

## Reports for CI

`--format` chooses who the report is for:

```bash
khora test . --format human   # the default: a line per test and a summary
khora test . --format json    # one JSON object per line
khora test . --format junit   # one JUnit XML document
```

The exit status is the same in every format: 0 when every test passed, 1
otherwise. A filter that matches no test fails the run in every format, with
the same sentence: `human` prints it, `json` writes it to standard error, and
`junit` makes it the message of a `(run)` error.

In `json` and `junit`, **what a test prints goes into its own record**, not
onto standard output: a `print` from the test, or from any fiber it spawned,
is captured for that test, so a test that prints `{` or `<` cannot break the
report. A failed assertion's report goes into the test's `message` rather
than onto standard error. Standard error otherwise carries what it carries in
`human`: what the program writes there, and the message of a trap that ends
the run. Bytes that a child process or C code writes straight to standard
output are not captured.

### `json`

One object per line, each with an `event` field:

| `event` | Fields |
| --- | --- |
| `run_started` | `tests` (how many will run), `filtered_out`, `names` (in the order written) |
| `test_started` | `name` |
| `test_passed` | `name`, `duration_ms`, `output` |
| `test_failed` | `name`, `kind`, `message`, `location` (`file:line`, when known), `duration_ms`, `output` |
| `run_finished` | `passed`, `failed`, `filtered_out`, `duration_ms` |
| `not_run` | `name`, `started`, `reason`, `output`: a test with no result because another test ended the run |
| `run_ended` | `name` (the test that ended the run, or `null`), `message`, `output`: the last event of a run that something nothing can contain ended |

`kind` is `assertion` for a failed `assert` (the `message` is what `human`
prints, such as `assertion 1 failed, at line 7`, with an `assert_that`
sentence on the next line, and the `location` is the `assert`'s own,
`./src/ledger_test.kh:7`), `trap` for a trap the runner took (the `message`
is the trap's sentence), and `error` for an error that escaped the test or a
cancellation that reached it. `output` is everything the test printed.

```
{"event":"run_started","tests":3,"filtered_out":0,"names":["a","b traps","c"]}
{"event":"test_started","name":"a"}
{"event":"test_started","name":"b traps"}
{"event":"test_started","name":"c"}
{"event":"test_passed","name":"a","duration_ms":0.012,"output":"{\n"}
{"event":"test_passed","name":"c","duration_ms":0.009,"output":""}
{"event":"test_failed","name":"b traps","kind":"trap","message":"Int division by zero","location":"./src/main.kh:12:18","duration_ms":31.207,"output":""}
{"event":"run_finished","passed":2,"failed":1,"filtered_out":0,"duration_ms":32.118}
```

`test_started` events come in the order the tests start, and `test_passed`
and `test_failed` in the order they finish; in a concurrent run both are any
order, and `names` in `run_started` is the order written.

A run that something nothing can contain ends — a trap in a finalizer, a
trap on a spawned fiber, the runtime's own fatal errors, running out of
stack — ends with `run_ended` instead of `run_finished`. It names the test
that ended the run, with the same sentence as on standard error and what that
test printed up to the end, a child fiber's prints included. Every test that
had no result by then has a `not_run` event before it, `started` saying
whether it had begun, so each test in `run_started` has exactly one of
`test_passed`, `test_failed`, `not_run` or `run_ended`:

```
{"event":"run_started","tests":3,"filtered_out":0,"names":["a","b ends the run","c"]}
{"event":"test_started","name":"a"}
{"event":"test_passed","name":"a","duration_ms":0.010,"output":"a printed\n"}
{"event":"test_started","name":"b ends the run"}
{"event":"not_run","name":"c","started":false,"reason":"another test ended the run before this one started","output":""}
{"event":"run_ended","name":"b ends the run","message":"Int division by zero","output":"b printed this before the end\n"}
```

The test that ended the run is the one whose fiber, or a fiber it spawned,
was running when it ended; a fault outside any test's fibers gives
`"name":null`. A test whose output another thread was in the middle of
writing at that moment is reported with what could be read without waiting,
which can be nothing. On Windows, a test that runs out of stack ends the run
with no `run_ended` event; the tests with no result are then in no event, and
`junit` reports each as an `error`.

A test executable that ends some way the runtime never ends it — killed by
the operating system, say, which nothing inside the process can see coming
— has written no event about it. In every format, `khora test` then adds one
line to standard error naming how it ended, such as `ended with signal: 9
(SIGKILL)`.

In a workspace, each member's run is its own `run_started` to `run_finished`
or `run_ended`, in member order, and the `== test <member>` lines go to
standard error.

### `junit`

One document on standard output, in the shape Jenkins, GitLab and the GitHub
test reporters read: a `testsuites` root, a `testsuite` per package, a
`testcase` per test with its `time` in seconds, a `failure` for a test that
failed (its `type` is the `kind` above and its `message` the first line of the
`message`), and a `system-out` with what the test printed.

The document is finished even when the run is not. The test that ended the
run is a `testcase` with an `error` of type `run_ended` and what it printed in
its `system-out`; a test that passed before that is a passing `testcase`; a
test with no result is `skipped`, with the `reason` above as its message; and
a test the run said nothing about at all is an `error` too. A run that ended
outside any test, or a package whose tests do not compile, is a `testcase`
named `(run)` with an `error`; the compiler's errors and the trap's message
are on standard error.

### `khora test` options

| Option | Meaning |
| --- | --- |
| `[PATH]` | A `.kh` file, a package, or a workspace root to test each member of. Default `.` |
| `-f`, `--filter <TEXT>` | Run only the tests whose name contains `TEXT` |
| `--format <FORMAT>` | `human` (default), `json` or `junit`, above |
| `--no-cache` | Compile the tests even if the build cache already has this exact build |

The compiled tests are written to `build/khora-tests` in the package (beside
the file, for a lone `.kh` file), and run the same way when started directly:
`build/khora-tests --filter <name>` and `build/khora-tests --format json`
work, and `junit` is built by `khora test`. Where a file you wrote is in the
way, the tests are built elsewhere and a `note:` says where.

## Write a benchmark

`bench` takes the same named-block shape:

```khora
bench "parse representative payload" {
  parse_payload(fixture)!;
}
```

```bash
khora bench .
khora bench . --filter payload
```

A filter that matches none of a package's benchmarks is an error, as it is for
`khora test`.

Keep setup that is not part of the measurement outside the operation being
compared, where the benchmark's design allows it.

### Benchmarks build unoptimized unless told otherwise

They build unoptimized like everything else the toolchain compiles, because a
language being brought up should give a readable crash by default. There is no `--release` flag here;
`khora test` and `khora bench` read `KHORA_PROFILE`, because a flag on every
subcommand is three ways to say one thing:

```bash
KHORA_PROFILE=release khora bench .
```

`khora bench` prints the profile it used above the results, so a number pasted
into an issue carries that with it. A small integer loop differs by about a
factor of two between the two profiles; code the optimizer can see through
differs by much more.

**And some workloads differ by nothing measurable.** Code whose time goes on
allocation, reference counting or I/O spends it in the runtime, which is
compiled once and is the same either way. A release build buying nothing is
information about where the time is going, not a sign the profile did not take.
[Performance](/docs/performance/) is the methodology.

## In CI

A useful baseline:

```bash
khora fmt . --check
khora check .
khora test .
```

For a CI system that shows test results, write the JUnit report to a file and
hand it over even when the step fails. The redirect keeps `khora test`'s exit
status, so the step still fails when a test does. In GitHub Actions:

```yaml
- name: Test
  run: khora test . --format junit > khora-tests.xml
- name: Keep the test report
  if: always()
  uses: actions/upload-artifact@v4
  with:
    name: khora-tests
    path: khora-tests.xml
```

GitLab reads the same file natively and shows each failure on the merge
request:

```yaml
test:
  script:
    - khora test . --format junit > khora-tests.xml
  artifacts:
    when: always
    reports:
      junit: khora-tests.xml
```

The compiler's errors and the message of a trap that ends the run stay on
standard error, in the job log.

A project with performance budgets can run selected `khora bench` workloads
separately from correctness CI — with `KHORA_PROFILE=release`, or the budget is
measured against a build nobody ships.
