---
title: Test code that uses capabilities
sidebar:
  order: 10
---

A capability requirement is an explicit seam for tests. Instead of mutating process-global state or adding test-only branches to application code, provide a small handler for the capability the function already requires.

## Complete example

This session function depends on the current clock. The production program can install `Clock::real()`, while the test installs a deterministic handler:

```khora
module session_test;

import std::core::{assert};
import std::clock::{Clock};

pub type Session = {
  user_id: Int,
  created_at: Int,
};

fn create_session(user_id: Int) -> Session
  with { clock: Clock }
{
  {
    user_id: user_id,
    created_at: clock.unix_millis(),
  }
}

const fixed_clock = handler for Clock {
  unix_seconds: fn () => 1700000000,
  unix_millis: fn () => 1700000000000,
  monotonic_millis: fn () => 5000,
  sleep: fn _millis => (),
};

test "session uses the supplied clock" {
  let session = create_session(42) with {
    clock: fixed_clock,
  };

  assert(session.user_id == 42);
  assert(session.created_at == 1700000000000);
}
```

**To share the double between test files, write its type.** A module that imports
a constant learns its type from the declaration, so one with no type written on
it can be used only in its own file:

```khora
// In another module, and usable from anywhere.
pub const fixed_clock: Clock = handler for Clock {
  unix_seconds: fn () => 1700000000,
  unix_millis: fn () => 1700000000000,
  monotonic_millis: fn () => 5000,
  sleep: fn _millis => (),
};
```

Each mention makes the value again, so two tests never share one. A double that
takes an argument, such as the time to report, is a function:
`pub fn clock_at(seconds: Int) -> Clock`.

Run it with the normal test runner:

```bash
khora test .
```

The subject under test did not change for the test. Its contract already says exactly what the test must provide:

```khora
fn create_session(user_id: Int) -> Session
  with { clock: Clock }
```

## Production wiring uses the same boundary

Application startup can install the real clock around the same function:

```khora
with { clock: Clock::real() } {
  let session = create_session(user_id);
  // ...
}
```

There is no global clock singleton and no `if testing` branch inside `create_session`.

## Waiting costs nothing in a test

`sleep` is an operation on `Clock`, not an ambient function. That one decision is why the handler above makes a retry loop or a poller run instantly:

```khora
sleep: fn _millis => (),
```

Nothing else is involved — no test runtime, no special mode, no rule about which fiber may advance time. Every language with an ambient `sleep` ends up building a parallel clock the runtime knows about, and documentation that opens by warning you to fork the sleeping code or deadlock. Here the capability *is* the seam, which is the same argument `Random::seeded` makes about the other unrepeatable input.

The real clock is `Clock::real()`, and it gives a sleeping fiber's worker back for the whole wait — ten thousand sleeping fibers cost ten thousand entries in a heap rather than ten thousand stacks.

## Override one capability in a larger context

When application tests use a named context, replace only the dependency relevant to the test:

```khora
let session = create_session(42) with Production {
  clock: fixed_clock,
};
```

The rest of `Production` remains unchanged while the clock binding is overridden for that expression.

See [Effects and capabilities](/docs/reference/capabilities/) for handler and context syntax, and [Testing and benchmarks](/docs/reference/testing/) for `test`, filtering, and CI commands.
