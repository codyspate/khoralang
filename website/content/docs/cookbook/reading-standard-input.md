---
title: Read standard input
sidebar:
  order: 16
---

A filter reads whatever it is given and says something about it:

```bash
cat access.log | levels
levels < access.log
levels access.log
```

`Stdin`, in [`std::io`](/docs/stdlib/api/io/), is the capability for the first
two. Its readers match the ones for files: `fold_stdin_lines` is `fold_lines`
without the path, `read_stdin_text` is `read_text`, and both fail with the same
`IoError`. So one function can take either:

```khora
module levels::main;

import std::core::{List, Show, print};
import std::env::{Env};
import std::fs::{FsRead, IoError, fold_lines};
import std::io::{Stdin, fold_stdin_lines};

/// How many lines there were, and how many of them were errors.
type Seen = { lines: Int, errors: Int };

fn nothing() -> Seen { { lines: 0, errors: 0 } }

fn note(seen: Seen, line: String) -> Seen {
  {
    lines: seen.lines + 1,
    errors: if String::contains(line, "ERROR") { seen.errors + 1 } else { seen.errors },
  }
}

/// Counts a file when one is named, and standard input when none is.
fn count(path: String) -> Seen with { reads: FsRead, stdin: Stdin } raises IoError {
  if path == "" { fold_stdin_lines(nothing(), note)! } else { fold_lines(path, nothing(), note)! }
}

pub fn main() -> Int {
  with { env: Env::real(), reads: FsRead::real(), stdin: Stdin::real() } {
    let path = match env.arguments() {
      List::Cons(_, List::Cons(path, _)) => path,
      _ => "",
    };
    let seen = count(path)! catch {
      why => {
        print("could not read: ${why.show()}");
        return 2
      },
    };
    print("${Int::to_string(seen.errors)} of ${Int::to_string(seen.lines)} lines are errors");
    if seen.errors > 0 { 1 } else { 0 }
  }
}
```

```text
$ printf 'INFO start\nERROR disk full\nINFO stop\n' | levels
1 of 3 lines are errors
```

The exit status is 1 when there were errors, 0 when there were none, and 2 when
the input could not be read, so a script can use the answer.

`Stdin` is a [preview](/docs/reference/compatibility/#preview-items), and
`khora check` says so at each use. It needs no entry under `[permissions]`:
whoever starts the program chooses what it is given.

## Lines arrive as they are written

`fold_stdin_lines` hands each line to its step as soon as the line has arrived,
and holds no more than that line. So this follows a log that is still being
written, and its input may be larger than memory:

```bash
tail -f access.log | grep --line-buffered checkout | levels
```

The answer comes at the end of the input, which `tail -f` never reaches; print
from the step to say something sooner. Use `read_stdin_text` when the whole
input is needed at once, as for a JSON document.

Both raise `IoError::Failed("standard input")` for input that is not UTF-8. For
other bytes, call `stdin.read(size)!` until it answers none. A short answer is
not the end: a pipe gives what has been written so far.

## Nothing else waits

A fiber waiting for input holds up no other fiber, and a canceled one stops
waiting at once. That makes standard input a way to stop a service from its
terminal: wait for a line in one fiber and serve in another. What arrives after
a reader was canceled goes to the next reader.

## Test it without a pipe

A handler gives the pieces. Cut them inside a line, because a real pipe does:

```khora
module main;

import std::core::{List, Shared, assert_that};
import std::fs::{IoError};
import std::io::{Stdin, fold_stdin_lines};

fn longest() -> Int with { stdin: Stdin } raises IoError {
  fold_stdin_lines(0, fn (most, line) =>
    if String::byte_length(line) > most { String::byte_length(line) } else { most })!
}

/// Standard input holding `pieces`, one for each read.
fn typed(pieces: List<String>) -> Stdin {
  let left = Shared::of(pieces);
  handler for Stdin {
    read: fn _most => String::bytes(Shared::modify(left, fn now => match now {
      List::Nil => { state: List::Nil, result: "" },
      List::Cons(piece, rest) => { state: rest, result: piece },
    })),
  }
}

test "a line cut in two is one line" {
  with { stdin: typed(["ab\nabc", "de\na"]) } {
    assert_that(longest()! == 5, "abcde is the longest");
  }
}
```
