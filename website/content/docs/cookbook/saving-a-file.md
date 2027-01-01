---
title: Save a file safely
sidebar:
  order: 17
---

`write_text` empties the file and then fills it. A disk that is full, a program
that is killed or a power cut between the two leaves an empty file or part of
one, and the old contents are gone. `save_text`, in
[`std::fs`](/docs/stdlib/api/fs/), replaces the file whole or not at all:

```khora
module visits::main;

import std::core::{Option, print};
import std::fs::{FsRead, FsWrite, IoError, read_text, save_text};

/// The count of the last run, or 0 on the first.
fn last(path: String) -> Int with { reads: FsRead } raises IoError {
  let text = read_text(path)! catch {
    IoError::NotFound(_) => return 0,
    why => raise why,
  };
  match Int::of_string(String::trim(text)) {
    Option::Some(count) => count,
    // Not a count, so not a file to write over.
    Option::None => raise IoError::Failed(path),
  }
}

/// Counts one more, and answers the count once it is on the disk.
fn visit(directory: String) -> Int with { reads: FsRead, writes: FsWrite } raises IoError {
  // `save_text` makes the file, and not the directory it goes in.
  if !reads.is_dir(directory)! { writes.create_dir(directory)! };
  let path = "${directory}/visits.txt";
  let count = last(path)! + 1;
  save_text(path, "${count}\n")!;
  count
}

pub fn main() -> Int {
  with { reads: FsRead::real(), writes: FsWrite::real() } {
    let count = visit("data")! catch {
      why => {
        print("not counted: ${why.show()}");
        return 1
      },
    };
    print("visit ${count}")
  };
  0
}
```

```toml
[permissions.fs]
read = ["./data", "./data/**"]
write = ["./data", "./data/**"]
```

`./data/**` is what is in the directory, and `./data` is the directory, which the
first run makes.

When `save_text` returns, the new contents are on the disk. When it raises, the
file holds what it held before. `writes.save(path, bytes)` does the same for
bytes.

## How it works, and what that asks for

The contents go to a new file beside the old one, are flushed to the disk, and
take the old one's name with a rename. So:

- **The directory has to be there.** `save_text` raises `IoError::NotFound` with
  the file's name when it is not, as `write_text` does.
- **The program needs to be allowed to make files in the directory**, and there
  has to be room for both. `[permissions.fs] write` is asked about the file
  alone; the operating system is asked about the directory. A container that
  mounts one file and not its directory refuses the rename.
- **A symbolic link stays**, and the file it leads to is replaced. The
  permission bits, the owner and the group stay as they were.
- **It fails for what cannot be replaced**: a file that is read-only, a pipe, a
  device such as `/dev/stdout`. Use `write_text` for the last two.
- **A program killed in the middle leaves the new file**, called
  `.visits.txt.khora-save-` and some numbers. It is safe to delete when the
  program is not running.

After a power cut the file holds the old contents or the new, as far as the
file system and the disk keep their promises. Network file systems and drives
that report a write before it is done may not. Windows does not promise that a
replacement is one step across a power cut.

## Several things that change one file

Each `save_text` is whole, and the last one wins. That is not enough for "read,
change, save": two fibers that both read 7 both save 8. Let one fiber own the
file and send it the changes over a `Channel`, or keep the state in memory and
save it from one place.

## When a file only grows

`append_text` adds a record without writing the rest again. On Linux and macOS
each call is one write to the system, so records from two programs do not mix in
a file on a local disk. On Windows and on a network file system they can, so let
one program own the file. It raises when the
record was not taken whole, and part of it may then be in the file. It does not
flush to the disk, so a power cut can lose the last records. A reader should
drop a last line that has no newline.

## Test what a full disk does

A handler can refuse, and the caller is then tested without filling anything:

```khora
module main;

import std::core::{Array, List, Raised, Result, assert_that, attempt};
import std::fs::{FsWrite, IoError, save_text};

fn remember(state: String) -> () with { writes: FsWrite } raises IoError {
  save_text("data/state.txt", state)!
}

/// A disk with no room left.
fn full() -> FsWrite {
  handler for FsWrite {
    write: fn (path, _bytes) => raise IoError::Failed(path),
    save: fn (path, _bytes) => raise IoError::Failed(path),
    append: fn (path, _bytes) => raise IoError::Failed(path),
    remove: fn _path => (),
    rename: fn (_from, _to) => (),
    create_dir: fn path => raise IoError::Failed(path),
    remove_dir: fn _path => (),
  }
}

test "a state that was not saved is an error" {
  with { writes: full() } {
    match attempt(fn () => remember("new")!) {
      Result::Ok(_) => assert_that(false, "it said that it was saved"),
      Result::Err(why) => assert_that(why.show() == "IoError::Failed(data/state.txt)", why.show()),
    }
  }
}
```
