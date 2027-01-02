# Changelog

What changed, and what it breaks. Before 1.0 the language may break; it may not
break quietly, which is what this file is for. `/docs/reference/compatibility`
has the policy.

Entries are grouped by what a reader needs to know first: **Breaking** is what
may stop your program compiling or change what it does, **Fixed** is a wrong
answer that is now right, then the rest. A bug that produced a *silently wrong*
answer is listed under Breaking as well as Fixed, because code written around
it will behave differently now.

## 0.5.0-rc.7 — 2027-01-01

**`HttpClient` handed over part of an answer as a whole 200.** Sent
`Content-Length: 10` and then `Content-Length: 4` with ten bytes of body, it gave
`Ok`, status 200, and the first four. Every published version does this:
0.5.0-rc.5 and rc.6 every time, and those before them, from 0.1.0-rc.1, when the
body arrives in more than one piece. It takes a server or a proxy that breaks
HTTP. If a program acts on what such an answer says, move it to this version.

**TLS connections could trust a server they should not.** The private keys of
some emSign intermediate certificates are publicly known, and the TLS library in
0.1.0 to rc.6 accepts certificates signed with them wherever the system trusts
emSign's roots, as Debian and Ubuntu do. Somebody between a program and a server
could pretend to be that server. **Build your programs again with this version**:
the library is inside each one.

**Coming from rc.6**, run the installer again with `--pre`, move each project's
`[toolchain] version` to `0.5.0-rc.7` and any `rev = "v0.5.0-rc.6"` to
`v0.5.0-rc.7`. Then:

- **Run `khora check .` first.** What it reports for a lint set to `deny` stops
  `khora build` now. A new project denies `discarded-result`.
- **Code that reads `Set-Cookie`**, or another header that comes more than once,
  gets every value and not the last.
- **If a connection string was ever put in a postgres `database` or `user`**, its
  password may be in your logs. Change it.
- **What an interrupted `khora new`, `fmt`, `install` or `update` of rc.6 left**
  is not removed for you. Fixed, below, says what to look for.

**Coming from 0.4.0**, read the sections of rc.6, rc.5, rc.4, rc.3 and rc.2 as
well. What rc.3's opening says about the installer and the `khora` on your `PATH`
holds here, with this version's number.

**With a release candidate, install the packages in this repository by its
tag**, with the candidate's own version:

    khora install postgres --rev v0.5.0-rc.7

### Breaking

- **An answer that breaks HTTP is `CallError::Malformed`.** These came back as
  `Ok`, some with part of the body or with the framing in it:

  - two `Content-Length` headers that disagree. The last one was believed. The
    same number twice is one length;
  - `Transfer-Encoding` beside `Content-Length`, on an HTTP/1.0 answer, or other
    than `chunked`, once. `gzip, chunked` and even `xchunked` were read as
    `chunked`;
  - a status that is not three digits. `HTTP/1.1 banana OK` was status 0, and
    `2x0` was 2;
  - a header line with no colon, with no name, or with a space in the name. It
    was skipped, or was a header nobody looks for: `Content-Length : 2` set no
    length;
  - a control character in the status line or in a header, tabs aside;
  - a chunk's size with a blank before it, a line feed inside a chunk's
    extensions, and a trailer that is no header line.

  Answers to `HEAD`, a 204, a 304 and interim answers are held to the same rules.
  The page of `std::net::http` has the whole list, at `CallError::Malformed`.

  Before, for the answer at the top of this section:

      Result::Ok({ status: 200, body: "0123", .. })

  After:

      Result::Err(CallError::Malformed("more than one Content-Length, and they disagree", Option::Some(200)))

  A `match` that handles `Malformed` needs no change.

- **A header that comes more than once keeps every value.** `Answer.headers` had
  the last one alone. The values are joined with `, `, and those of `Set-Cookie`
  with a line feed, because a cookie's date has a comma in it. Two `Location`
  headers that differ are `CallError::Malformed`.

  Before, with two cookies set, this was the second:

      answer.header("set-cookie")

  After, for a list of them:

      Option::map(answer.header("set-cookie"), fn all => String::split(all, "\n"))

  A program that passes an answer's headers on has to send a `Set-Cookie` for
  each. A `Response` or a `Call` with a line feed in a header is refused.

- **A header folded over two lines is read whole**, with spaces where the line
  break was. Under Fixed is what the first line alone did to a body.

  Before, for `X-Scope: read,` and then ` write`:

      answer.header("x-scope")    // Option::Some("read,")

  After:

      answer.header("x-scope")    // Option::Some("read,   write")

- **`khora build` refuses what `[lints]` denies.** The Lints page said so, and
  `build` did not look: a program that dropped a `Result`, which `khora new` sets
  to `deny`, failed `khora check` and was built, debug and release. A Dockerfile
  that runs only `khora build` shipped it. `build` prints what `check` prints for
  a `deny`, about the same files, and builds nothing, also when the program is in
  the build cache. It does not print a `warn`. `run`, `test` and `bench` do not
  refuse.

  Before:

      $ khora build .
      built ./build/app from 29 module(s) [debug]

  After:

      $ khora build .
      error: this produces a `Result` and nothing looks at it, so a failure here is silent. ... [discarded-result]
       --> ./src/main.kh:8:3

  Fix what it names, or set the lint to `warn` in `khora.toml`.

- **A type that does not implement a trait is refused where it is passed**, when
  the file imports neither the trait nor the type. `json_text(value)` for a type
  with no `Encode` passed `khora check` when the file did not import `Encode`, and
  `khora build` then stopped inside `std::schema` with "`Encode::encode` has no
  body". Both say that the type does not implement `Encode`, at the call.

  Before:

      $ khora check .
      checked 30 file(s): no errors

  After:

      $ khora check .
      error: `Point` does not implement `Encode`, which `json_text` requires
       --> ./src/main.kh:5:29

  Derive the trait or implement it. A program that ran is refused as well, if the
  function it calls asks for a trait and never uses it.

### Fixed

- **TLS refuses the emSign intermediates whose keys are known**, with
  rustls-webpki 0.103.17 (RUSTSEC-2026-0382, CVE-2026-111943).
- **Other locked libraries are past their advisories**: serde_json, url and salsa
  in the `khora` tool, wasmtime 51.0.2 and rustix in the plugin host. The plugin
  host does not turn on the parts of wasmtime that the three advisories are about.
- **An answer that breaks HTTP is refused**, as under Breaking.
- **`HttpClient` reads three kinds of answer that it misread or refused.** Lines
  of the head may end with a line feed alone. Such an answer was `Closed`, or,
  where only one line did, lost the header after it, a length included. A header
  folded over two lines is one header. A folded `Transfer-Encoding` left the
  chunks' sizes in the body.
- **No value of a header that comes more than once is lost**, as under Breaking.
- **This program's own request is not in the text of a `Malformed`.** Something
  that sends back what it is sent answers with the request line, and the error
  quoted it, with the key in the URL. Only a line that begins with `HTTP/` is
  quoted.

- **A write past a file-size limit killed the program**, with nothing said and no
  finalizer run. The rc.6 notes said that it raises `IoError::Failed`, and it did
  only where `SIGXFSZ` was ignored. Under `ulimit -f`, or `LimitFSIZE=` in a
  `systemd` unit, `write_text`, `append_text` and `save_text` raise, and a `print`
  that did not fit is told on standard error and in the exit status. `khora`'s own
  commands report the file they could not write. A program that yours starts is
  still ended by the limit. C code in your program sees its write fail with
  `EFBIG`: see "Signals the runtime handles" on the Foreign function interface
  page.

- **The postgres driver repeated a connection string put in `database` or
  `user`**, password and all: in the pool's log, in `health`, and in the errors
  that quote the server's own message. So did `Tls::sslmode` for one given as the
  mode. None of them does. A server's refusal of such a name says which field to
  correct, with the SQLSTATE, in place of the server's text. If you have made this
  mistake, the password is in your logs.

- **An interrupted `khora new` was in the way of the next one**, which said that
  the directory exists and is not empty. A new project appears whole or not at
  all, and in an empty directory that was there before, the same `khora new` goes
  on where the interrupted one stopped. What an earlier version left has to be
  deleted by hand.

- **An interrupted `khora fmt`, `check --fix`, `install` or `update` left a file
  that nothing removed and `git add -A` committed.** What such a command was
  writing in is invisible to git, and the next one removes it. Files of earlier
  versions, `.<name>.khora-save-<number>-<number>` and `.<name>.khora-fix-<number>`,
  are not removed for you, since one may belong to a command that is running.
  Delete them, but not those with three numbers: a program's own `save_text` makes
  those.

- **A build on a full disk ended with `LLVM ERROR: IO failure on output stream`.**
  The error names the file.

- **Importing a trait does not break a call that needs it.** `json_text(point())`
  compiled in a file that imported only `json_text`. With `Encode` imported as
  well it was refused, "`Point` does not implement `Encode`", although `Point`
  derives it in its own module. A bound asks the whole program for the impl, so
  the answer does not depend on the import list. `Show::show(why)` on an error
  that the file does not import compiles too.
- **An associated type inside another type answers a bound with its own.** With
  `type Item: Show` in a trait `Walk`, `List<I::Item>` was refused as not
  implementing `Show`, although `I::Item` alone was accepted.
- **A field of a type that shares its name with one of the file's own is
  explained.** Reading `health(pool).live` in a file with its own `Health` said
  that `Health` has no field `live`. The message names the other type and the
  import that brings it in under a second name.

### Changed

- A chunked answer is read in time proportional to its length. Each read started
  over at the first chunk: 1 MB in chunks of 64 bytes took 0.32 s of processor
  time, and takes 0.005 s.

- **`khora fmt` and `khora check --fix` do not wait for the disk after each file.**
  Doing so made `khora fmt` four times slower over many files in rc.6. A full disk
  or a Ctrl-C still leaves the old text or the new; a power cut within seconds of
  the command can leave a file it wrote empty or cut short. `save_text` and
  `khora install` flush as they did.

- **`khora new` denies `unused-mark`** beside `discarded-result`, in a program, a
  library and a service.

### Added

- **`unused-mark`, a lint for a `!` on something that cannot raise.**
  `let _port = Schema::decode_or_stop(schema, input)!;` compiled without a word,
  checked nothing and let bad input through: `!` passes on what a call raises, and
  this one answers a `Result`. The lint is `warn` by default, reports `(1 + 1)!`
  as well, and says to `match` when the value is a `Result`. A call whose row is a
  variable, such as `List::map(items, step)!`, is never reported.

### Documentation

- The Limitations page says what `HttpClient` refuses.

- The Foreign function interface page says which signals the runtime handles and
  what C code in the process sees.

- **`!` does not open a `Result`.** Schemas, Decode untrusted input and the
  `std::schema` page said that it carries one out of the function. They show the
  `match` that does.
- **Save a file safely** makes its directory, so its program runs in a new
  project.
- **Limitations** said that `attempt` handles a body that raises exactly one type.
  It handles any number.

## 0.5.0-rc.6 — 2026-12-27

**`write_text` on a full disk said that it had saved the file, and had emptied
it.** Every published version did, from 0.1.0-rc.1 to 0.5.0-rc.5. A service that
keeps its state in a file should use `save_text`, which is new.

**Coming from rc.5**, run the installer again with `--pre`, move each project's
`[toolchain] version` to `0.5.0-rc.6` and any `rev = "v0.5.0-rc.5"` to
`v0.5.0-rc.6`. Then:

- **A `handler for FsWrite` needs a `save`**, and a `match` over `CallError` one
  more `_` in four of its cases. The compiler names each place.
- **If rc.5 refuses to build because the program "holds what `khora` did not
  write"**, an interrupted build left it. Delete that file once; rc.6 does not
  leave another.
- **A script that builds a file from inside another project** finds the program
  beside the file.

**Coming from 0.4.0**, read the rc.5, rc.4, rc.3 and rc.2 sections as well. What
rc.3's opening says about the installer and the `khora` on your `PATH` holds here,
with this version's number.

**With a release candidate, install the packages in this repository by its
tag**, with the candidate's own version:

    khora install postgres --rev v0.5.0-rc.6

### Breaking

- **A write that did not reach the disk raises.** `write_text`, `append_text`,
  `copy`, and the `write` and `append` of `FsWrite::real()` returned normally when
  a full disk, a quota or a file-size limit refused fewer than about 4,096 bytes,
  or the last part of more. The file was left empty or cut short, and the program
  was told it was saved. They raise `IoError::Failed`. This was so in every
  published version, debug and release.

- **`FsWrite` has a new operation, `save`**, so a `handler for FsWrite` needs one
  more line. A test's handler can do what its `write` does.

  Before:

      handler for FsWrite {
        write: fn (path, bytes) => keep(path, bytes),
        ..
      }

  After:

      handler for FsWrite {
        write: fn (path, bytes) => keep(path, bytes),
        save: fn (path, bytes) => keep(path, bytes),
        ..
      }

- **A program whose output was lost exits 1.** `report > out.txt` on a full disk
  ended with status 0 and an empty `out.txt`. A `main` that returns 0 exits 1 when
  some of standard output could not be written, and standard error has the reason.
  Any other status is kept. `khora test` and `khora bench` do the same.

- **A file is in the package its own directory is in.** `khora build
  ../loose/tool.kh`, typed inside a package, compiled the file as part of that
  package. A script that relied on it finds the program beside the file, and the
  file runs with the default permissions. And `khora build main.kh`, typed in a
  package's `src`, writes to that package's `build` and not to `src/main`.
  `khora check` typed there holds the code to the package's `[lints]`, so a lint
  set to `deny` fails it. Fixed, below, has the rest.

- **Four cases of `CallError` have a second field**, the status that had been read
  when the call ended: `Closed(why, status)`, `Malformed(why, status)`,
  `TooLarge(limit, status)` and `TimedOut(millis, status)`, an `Option<Int>` in
  each. A `match` over them needs one more `_`, and code that makes one, such as
  a test's `HttpClient`, gives `Option::None`.

  Before:

      Result::Err(CallError::TimedOut(millis)) => later(millis),

  After:

      Result::Err(CallError::TimedOut(millis, _)) => later(millis),

- **A URL with a user in it is refused** by `parse_url` and so by `HttpClient`, as
  `CallError::BadUrl`. `http://ann@example.com/` was dialed as a host called
  `ann@example.com`. Send credentials in an `Authorization` header.
- **`Health` in the postgres package has two more fields**, `lent` and `waiting`.
  Code that builds one has to give them.
- **`Settings.host` in the postgres package is refused when it is a connection
  string**, a URL or `host=.. password=..`. One put there was looked up as a host
  name, and written to the log with its password.
- **A plain response with status 204, 304 or 1xx sends no body and no
  `Content-Length`**, whatever text and headers it was given, as a streamed one
  already did. `Response::rendered` gives the shorter text too.

### Fixed

- **A write that did not reach the disk raises**, as under Breaking.
- **A canceled write does not empty the file.** A fiber canceled while
  `write_text` was opening its file left it empty. It writes all of the contents
  or does not open the file.
- **An append of any size is one write to the system on Linux and macOS**, so the
  records of two programs that append to one file on a local disk do not mix. One
  of more than 4,096 bytes could be written in two parts.
- **A `khora` command that cannot write a file leaves the old one.** On a full
  disk `khora fmt` left a source file empty, `khora install`, `khora update` and
  `khora release` did the same to `khora.toml`, and every command that updates
  `khora.lock` did it to that. `khora sbom --out`, `khora doc` and
  `khora toolchain default` had the same fault. The command fails and names the
  file, which is replaced whole or not at all.
- **`khora new` that fails leaves nothing behind.** It left an empty `khora.toml`,
  and refused the next try because the directory was not empty.

- **An interrupted build blocked every build after it.** A Ctrl-C while `khora
  build` was linking left half a program at `build/<name>`, and rc.5 refused to
  replace it: "holds what `khora` did not write". Before rc.5 it was replaced,
  but the previous program was gone. An output is moved into place when it is
  whole: the program, the object file, a library with its header, a WebAssembly
  module, a test or bench program, and what goes into the cache. Until then the
  previous one is there and works. The next build in that directory removes what
  the interrupted one left.

  If rc.5 has left you such a file, the refusal says what it probably is. Delete
  it and build again. It is not replaced for you, since it cannot be told from a
  file you made.

- **A file in no package was compiled into the package you stood in**, in 0.4.0
  as well. `khora build ../loose/tool.kh` gave the program that package's
  permissions and name and wrote it to that package's `build`. In a package with
  a `main` it was refused for having two, and in one that did not compile `khora
  check` reported that package's errors. `run`, `test`, `bench`, `fmt`, `sbom`
  and the rest had the same fault. The directory the file is in decides.

- **A file named from inside its package was in no package.** `khora build
  main.kh`, typed in `src`, wrote `src/main` and found none of the package's
  dependencies or permissions, and `khora run tool.kh` in `src/bin` did not find
  the package's modules. Both work as they do from the package's directory.
  Commands without a path, or with `.`, had the same fault in a directory inside
  a package: `khora test` in `src` wrote to `src/build`, `khora check` there
  passed what `[lints]` denies, and `khora sbom` found no `khora.toml`.

- **`khora fmt` and `khora check` held every file to the first one's
  `khora.toml`** when given files of several packages. Each file is formatted
  and linted by its own.

- **A `SIGTERM` or `SIGINT` to `khora run` ended it and left the program
  running**, with its port. The signal goes to the program, `khora run` waits for
  it, and ends as it did: with its exit code, or by the signal that killed it.
  A Ctrl-C in a terminal, which reaches both, counts once, so a service still
  finishes its requests. `khora test` and `khora bench` do the same. On Windows a
  Ctrl-C ends both at once.

- **A postgres pool whose server has stopped answering says so.** With statements
  given up on a frozen server, `health` had `reconnecting` connections and no
  `why`, and nothing was logged. `why` has the reason from the moment that a
  connection is given up, and the log has `the database pool is losing its
  connections`, once per outage. A statement that ran out of time behind a locked
  row is not an outage and is not logged as one.
- **The status of an answer is not lost with its body.** A `200` whose body was too
  large, cut off, too slow or not text was an error that did not say `200`, so a
  delivery that had been made could not be told from one that had not.
  `CallError::status()` answers it.
- **A password in a URL is not in the text of an error**: `CallError::BadUrl` and
  `ProcessError` repeated it.
- **A URL with a query and no path is read**: `http://example.com?key=1` asks for
  `/?key=1`. The query was taken for part of the host, looked up with it, and
  named in the error.
- **Another server cannot end the program with its status line.** One with a
  character outside ASCII just before the status trapped the client. It is
  `CallError::Malformed`. `HTTP/1.1 200` with no space after it is read as a
  `200`; it was `Malformed`.
- **Text from a peer cannot write a line of the log.** What a server sent in place
  of an HTTP answer, and PostgreSQL's own error messages, were put into errors as
  they came, with line feeds, terminal escapes and NULs in them and at any
  length. They are one line, cut, with control characters written out.
- **A PostgreSQL error message that is not UTF-8 does not end the program.** A
  server that refuses a connection in Latin-1 trapped the driver.
- **A service from `khora new --service` logs the request that trapped**, with its
  500. It logged every request but that one.

- **Text in a 204 or a 304 is not read as the next answer.** A client reads no
  body after either. `Response::text(204, text)` sent the text all the same, so
  on a connection that stays open it was taken for the answer to the next
  request, and whoever chose the text chose that answer.

- **Renaming a `const` in the editor left its declaration**, so the program did
  not compile. A rename edits the declaration, the imports and every use.
- **Rename and find-references missed names inside `"${..}"`.** They are found
  there, and go-to-definition and hover answer there too.
- **A rename could change what the program does.** Renaming a function to a name
  that a caller has as a parameter compiled, and called the parameter. The server
  checks the renamed program before it offers the edits, and refuses one that
  would capture or collide with another name.
- Hover on a declaration's own name was empty. It shows the signature and the
  documentation.

### Changed

- `khora fmt` and the other commands above need permission to make a file in the
  directory of the file they replace.

- **`khora run` ends by `SIGTERM` or `SIGINT` when its program was killed by
  one.** It printed "did not exit normally" and exited 1.

- **An output path that is a symbolic link is replaced, and not what it points
  to.** A build that came from the cache did this already.

- **A trap in a request handler names the request**, by its method and route:
  `khora: Int addition overflowed on fiber 12 in GET /orders/:id (contained; the
  fiber continues)`. The path and the query are left out.
- **`CallError::TimedOut` is one short line**, `no answer within 30000 ms`. It
  explained the client's settings each time, in 270 characters.

### Added

- **`save_text`, and `save` on `FsWrite` for bytes, replace a file whole or not at
  all.** The new contents are on the disk when it returns, and the old ones are
  still there when it raises. It follows a symbolic link, and keeps the permission
  bits, the owner and the group. [Save a file
  safely](https://khoralang.com/docs/next/cookbook/saving-a-file/) has an example.

- **`String::printable(most)`** writes text from somebody else as one line that is
  safe in a log, and **`String::hide_userinfo()`** takes the users and passwords out
  of the URLs in a text.
- **`health(pool).lent` and `.waiting`**: how many connections callers hold, and how
  many callers wait for one. A full pool could not be seen.

- **Every kind of name can be renamed**: constructors, fields, methods, trait
  members with every `impl` of them, effects and their operations, capability
  labels, rows, contexts, type parameters and import aliases. The code in a `///`
  comment is renamed too.
- **What cannot be renamed in full is refused, with the reason.** Examples are a
  field or a case that a derived `Show`, `Encode` or `Decode` writes out, a
  module, a name used in a file for another platform, a name in a file with an
  error that hides what it means, and a name in a module that two files declare.
- `xs[0]`, `var n` and `===` are answered with what Khora writes instead.
- A misspelled field, and a misspelled function after `Type::`, get a
  suggestion. So do `len` and `size` on a type that calls it something else, and
  a method read without its parentheses.

### Editor

- Go-to-definition, find-references and hover answer for fields, operations,
  labels, type parameters and the names in a `///` comment's code.
- Go-to-definition on a constructor goes to the case, and not to the type.

### Documentation

- The Limitations page says which writes survive a crash and a power cut. It
  recommended an atomic rename, which `std` had no way to do safely.

- Getting started says which package a file is in, what an interrupted build
  leaves, and what a signal to `khora run` does.

- The postgres page tells a locked row, a frozen server and a full pool apart, and
  counts the package's C functions right.
- What a signature does not tell you includes the order of a `Map` or `Set` with
  text keys, which fiber came first, and `is_stopping`.
- An `HttpClient` opens a connection for each call; how to answer `204`; and what a
  background worker gets of the time a router has to stop, which is none.

## 0.5.0-rc.5 — 2026-12-25

**If a function's signature names no capability, it and everything it calls
reach nothing outside the program, except what [a short published
list](https://khoralang.com/docs/next/reference/capabilities/#what-a-signature-does-not-tell-you)
names.** The first three entries under Breaking are what makes that true. Most
programs change only in `main`. Each error names the function and shows the row to
write.

**rc.5 also fixes commands that destroyed files, in rc.4, in 0.4.0 and in almost
every version before.** `khora run prog` wrote the program over a source called
`prog`, and `khora toolchain remove` deleted any directory it was given. With an
older version, give your sources an extension, and `toolchain remove` a version
number and never a path.

**Coming from rc.4**, run the installer again with `--pre`, move each project's
`[toolchain] version` to `0.5.0-rc.5` and any `rev = "v0.5.0-rc.4"` to
`v0.5.0-rc.5`. Then:

- **Make real capabilities in `main`**, and pass them down. `Net` and `Foreign`
  are new, for the network and for calling C.
- **`DbError` has a new case, `OutcomeUnknown`**, for work that may have been
  done. Look before you retry it.
- **A server lets go of clients that do not read their answer.** Check
  `Router::sending_at_least` if yours has very slow ones.

**Coming from 0.4.0**, read the rc.4, rc.3 and rc.2 sections as well. What rc.3's
opening says about the installer and the `khora` on your `PATH` holds here, with
this version's number.

**With a release candidate, install the packages in this repository by its
tag**, with the candidate's own version:

    khora install postgres --rev v0.5.0-rc.5

### Breaking

- **A real capability is made only where the program starts**: in `main`, in a
  `test` or `bench` block, or in a `pub extern fn` with a body. Any function of
  the package being built could make one, so `fn load() -> Config` could read a
  file with nothing in its signature. This covers every constructor that was
  already refused in a dependency: `Clock::real`, `FsRead::real`,
  `HttpClient::within` and the rest. A `main` counts in `src/main.kh`, in
  `src/bin/`, and in a script. A helper that only tests call does not count.

  Before:

      fn elapsed(since: Int) -> Int {
        with { clock: Clock::real() } { clock.unix_seconds() - since }
      }
      pub fn main() { print("${elapsed(0)}") }

  After:

      fn elapsed(since: Int) -> Int with { clock: Clock } {
        clock.unix_seconds() - since
      }
      pub fn main() { with { clock: Clock::real() } { print("${elapsed(0)}") } }

  A `main` or an export that makes a capability can no longer be called from
  inside the program. Move what both need into a function that takes the
  capability.

- **Using the network needs `net: Net`**, a new capability in `std::net`. Every
  function in `std::net::socket` that opens, binds or uses a socket has it in its
  row, and so do the ones in `std::net::tls` that dial or accept, and
  `Router::listen`, `listen_quietly`, `listen_tls`, `bound`, `serve_forever` and
  `serve_secured`. `HttpClient` stays a capability of its own and needs no `Net`
  from its caller. A `TlsConnection` or a `Transport` you already hold needs none
  either.

  Before:

      pub fn main() raises HttpError + ChildFailed {
        Router::new() |> Router::listen("0.0.0.0", 8080)!
      }

  After:

      import std::net::{Net};

      pub fn main() raises HttpError + ChildFailed {
        with { net: Net::real() } { Router::new() |> Router::listen("0.0.0.0", 8080)! }
      }

  With `postgres`, whatever opens a pool or a connection needs `net: Net` beside
  the capabilities it took already. A function that only runs queries still says
  `db: Db` and nothing else.

- **Calling C needs `foreign: Foreign`**, a new capability in `std::foreign`. It
  is in the row of every `extern fn` with no body, without being written there,
  so a function value or a closure over one needs it too. The C function is passed
  nothing new.

  Before:

      extern fn getppid() -> I32;
      fn parent() -> Int { I32::to_int(getppid()) }

  After:

      import std::foreign::{Foreign};

      extern fn getppid() -> I32;
      fn parent() -> Int with { foreign: Foreign } { I32::to_int(getppid()) }

  `main` makes it with `Foreign::real()`. A program that uses `plugin_host` makes
  it beside the host: `with { foreign: Foreign::real(), reads: FsRead::real(),
  plugins: PluginHost::real() }`. Functions that use the host still ask only for
  `plugins: PluginHost`.

- **A build asks for `khora approve` where a dependency has come to name `Net` or
  `Foreign`.** `khora.lock` records both as part of what a dependency reaches, and
  updating `postgres` to a version that uses them is growth like any other.

- **`with { reads: x }` is refused where `x` is not the capability the call
  needs.** In generic code, or in a closure whose parameter had no type yet, a
  value of any type was accepted, and the program died of a segmentation fault
  when it used an `Int` as a file system. That includes a type with a parameter
  inside it: a `Source<A>` no longer answers for `Source<String>`.

- **A method of an `impl` may not need a capability its trait does not declare.**
  A call is checked against the trait, so nothing told the caller, and the
  method used whatever was bound under that label.

  Before:

      trait Stamp { fn stamp(self) -> Int; }
      impl Stamp for Event {
        fn stamp(self) -> Int with { clock: Clock } { clock.unix_seconds() }
      }

  After:

      trait Stamp { fn stamp(self) -> Int with { clock: Clock }; }
      impl Stamp for Event {
        fn stamp(self) -> Int with { clock: Clock } { clock.unix_seconds() }
      }

  For a trait you do not own, such as `Show`, keep the capability in the value.

- **A method of an `impl` may not raise a failure its trait does not declare.**
  This was accepted, and a call through the trait, an operator, a `for` or a
  `${..}` told nobody: the program ended with exit code 130 and printed nothing,
  or stopped in a `catch` that had an arm for every declared failure. Raising
  less than the trait declares is allowed, as before.

  Before:

      trait Load { fn load(self) -> String; }
      impl Load for Page {
        fn load(self) -> String raises Missing { find(self.id)! }
      }

  After, with callers handling it:

      trait Load { fn load(self) -> String raises Missing; }

  or, for a trait you do not own, such as `Show`:

      impl Show for Page {
        fn show(self) -> String { find(self.id)! catch { Missing::Missing => "" } }
      }

- **An `impl` that gives less than its trait promises is refused where it is
  written.** `khora check` accepted each of these, and the build failed with a
  message about something else, or the compiler stopped:

  - a bound the trait's method does not have, such as `fn wrap<A: Show>` for a
    trait's `fn wrap<A>`;
  - more or fewer type parameters than the trait's method has;
  - a missing supertrait: with `trait Ord: Eq`, `impl Ord for T` needs an `impl Eq
    for T`. For a generic type the two need the same bounds;
  - an associated type that has the bound the trait asks for only for some of the
    types the impl is for;
  - a method with no body.

  An `impl` whose fault nothing in the program used did build, and is refused too.

- **A call through a trait needs an `impl` for exactly the types it is used
  at.** `khora check` accepted each of these:

  - with `impl<A> Convert<A> for Box<A>`, a `Box<Int>` converted to a `String`.
    This built too, and the program read the `Int` as a `String` and died of a
    segmentation fault;
  - with only `impl Convert<String> for Int`, `let b: Bool = 1.convert();`;
  - an `impl Convert<Int> for Box<Int>` used for a `Box<String>`;
  - an `impl<A: Show> Convert<A> for Int`, or one for `Box<Option<A>>`, used
    where `A` has no `Show`.

  All but the first failed the build. A generic function that calls the method on
  a `Box<A>`, where the `impl` is for `Box<Int>`, is refused too, and did run if
  only a `Box<Int>` reached it.

- **A row has one open end.** In `with { 'a | 'b }` the second was dropped
  without a word. Keep the one the function passes on.

- **Reading a file under `/proc` answered that it was empty.** `read_text`,
  `FsRead::read`, `fold_chunks` and `fold_lines` asked for the size and believed
  it, and those files say zero: `read_text("/proc/meminfo")` succeeded with no
  text. A program that took the empty answer for "nothing there" gets the
  content. See Fixed for the rest.

- **`FsRead::read_at` with a negative size is `Failed`**, where it stopped the
  program.

- **`HttpClient` returned part of an answer as though it were all of it.** A
  chunked answer whose connection closed inside a chunk or before the last one was
  a `200` with what had come, and so was one with a chunk size that is not a
  number. The first is `CallError::Closed`, which a cut answer with a
  `Content-Length` already was, and the second `CallError::Malformed`. A program
  that took such an answer for whole gets the error. See Fixed for the rest.

- **`DbError` has a new case, `OutcomeUnknown(why)`**: the connection was lost, or
  a statement ran out of time, after the request was sent and before the answer
  came, so the work may have been done. `Disconnected` said this as well as
  "nothing was applied", and only its text told them apart, so a program that
  retried it could apply a write twice. `Disconnected` means that nothing was
  applied. A `match` without a `_` arm needs the new case:

      match why {
        DbError::Disconnected(_) => try_again(),
        DbError::OutcomeUnknown(_) => look_before_trying_again(),
        ..
      }

  `transaction` answers it for a `COMMIT`. `postgres` answers it for a statement
  outside a transaction too, a query included, and for the codes `08007` and
  `40003`. `postgres::conn::PgError` has a new case for it, `Unanswered`. [Database
  transactions](https://khoralang.com/docs/next/cookbook/database-transactions/#when-a-commits-answer-is-lost)
  has a retry that is safe.

- **A `Router` lets go of a client that does not read its answer.** While the
  server waits for it, a client has to take at least 32 KB in every thirty seconds,
  or what is left of the answer when that is less; otherwise the connection is
  reset. There was no limit, so as many such clients as a server has connections
  kept everybody else out. Clients that read 5 KB a second were kept, and clients
  that read 2 KB a second were not. `Router::sending_at_least(bytes, millis)` sets
  both numbers, and 0 for either means no limit. `Router` has two more public
  fields, `send_least` and `send_window`.

- **A client that shuts down its sending half ends its streamed response**, as one
  that closes the connection does. See Fixed.

- **`read = ["."]` under `[permissions.fs]` is refused**, and so is
  `write = ["."]`. It reads as the directory the program runs in and covered no
  file there, so every read was `IoError::Denied` while the program ran. Write
  `["./**"]` for every file below that directory. `"."` beside another entry is
  accepted, and grants listing the directory.

- **A symbolic link to a directory outside the package is not followed** when its
  sources are read. A link to `/etc` made `khora check` fail on a file the user
  could not open, and `khora fmt` rewrote files outside the project. If the
  directory holds Khora files, a note says they are left out: make it a package
  and depend on it by `path`. A link inside the package, or to a single file, is
  followed, and so is the package's `src` when that is itself a link.

- **An HTTP/1.0 request is answered and the connection closed**, unless it says
  `Connection: keep-alive` (see Fixed).

- **`khora toolchain which` exits with status 1** when the version a project pins
  is not installed. It exited 0.

- **`khora build` refuses to write over a file it did not make**, whether `--out`
  names it or the program's own name does, and so do `khora doc`,
  `khora sbom --out` and `khora release --notes`. A script that relied on one of
  them replacing such a file has to delete it first. An empty file, as `mktemp`
  makes, is written to. A package with programs in `src/bin` builds all of them or,
  with such a file in the way of one, none. See Fixed.

### Fixed

- **`khora run prog` destroyed `prog`.** A source with no extension has the name
  its program is built to, so the program was written over it. `khora build` could
  do the same, and wrote over whatever file `--out` named; `khora test` and
  `khora bench` wrote over a file called `khora-tests` or `khora-benches`. `run`,
  `test` and `bench` build somewhere else when a file that `khora` did not make is
  in the way, and say where. `build` refuses before it writes anything, and names
  the file. That covers the object file, header and LLVM IR beside the output, a
  link to a source, and a file called `build` in a package. Every published
  version from 0.1.0-rc.3 to 0.5.0-rc.4 does this.

- **`khora toolchain remove` deleted any directory it was given.** It takes a
  version, and a path was accepted: `khora toolchain remove ~/project` deleted the
  project, `..` deleted everything Khora keeps in `KHORA_HOME`, and an empty name,
  as from a shell variable that is not set, deleted every toolchain. Anything but a
  single name is refused. Every published version from 0.1.0-rc.1 to 0.5.0-rc.4 does
  this.

- **`khora build prog.kh` wrote the program into the toolchain.** For a file in no
  package, named by a relative path, the output was `std/clock_native` in the
  installed standard library, unless the working directory sorted before it. It is
  built beside the source. 0.2.0 to 0.5.0-rc.4 have this; delete
  `std/clock_native` and `std/clock_native.o` there if you find them.

- **`khora doc`, `khora sbom --out` and `khora release --notes` wrote over files
  they did not make.** `khora doc` replaced a page written by hand that had a
  module's name, and `khora sbom --out khora.toml` replaced the manifest. A second
  `khora release --notes` put the empty section back over the behavior changes
  somebody had written in the first draft. Each refuses, names the file and writes
  nothing.

- **`khora doc` deleted what it had not made.** It removed every empty directory
  under `--out`, so `khora doc src --out .` in a new repository took `.git/refs`,
  and git found no repository there. It also deleted a page somebody had written in
  the place of a generated one, when that page's module went. It deletes its own
  pages, and the directories that leaves empty.

- **`HttpClient` took an interim answer for the answer.** A server may send
  `103 Early Hints`, or a `100 Continue` nobody asked for, ahead of its answer. It
  was returned with an empty body, and the real answer was dropped. Every 1xx but
  `101` is read past, within the same deadline. Together they may be as long as the
  client lets an answer be, and a server that sends more is
  `CallError::TooLarge`.

- **`fold_lines` refused some valid UTF-8 files.** Each 64 KiB of the file was
  checked as text by itself, so a character of two, three or four bytes that
  lay across a boundary made the whole file `IoError::Failed`. Whether a file
  was accepted depended on where its characters fell. Bytes that are not UTF-8,
  and a file that ends inside a character, are refused as before. A plugin's
  `fold_lines` had the same fault.

- **A file is read to its end, whatever size it gives.** A file under `/sys`
  was `Failed` because it is shorter than it says; a pipe or FIFO was `Failed`
  because it has no size; a file cut short while it was read was `Failed`. Each
  is read until it ends, and a pipe is folded as it arrives. An ordinary file
  is read as fast as before.

- **An answer from another server could stop a program that called it.**
  `HttpClient` turned what had arrived of a chunked answer into text at every
  read, so an answer whose read or chunk ended inside a character trapped, and
  so did an answer that was not UTF-8 at all. The first two are read whole. The
  last is `CallError::Malformed`. A chunk size of sixteen or more digits
  trapped too, and is `Malformed`.

- **`HttpClient` tells a whole answer from one that was cut.** An answer that
  stops inside its headers, and one with no length whose connection broke rather
  than closed, were returned as whole and are `CallError::Closed`. A
  `Content-Length` that is not a number is `Malformed`. The answer to a `HEAD`, a
  `204` and a `304` have no body whatever their headers say; each was an error when
  it carried a `Content-Length`. Bytes that follow the end of an answer are not
  added to its body.

- **A stream whose client has left gives its place back within about half a
  second.** Its producer was stopped only by a write that failed, the second one
  after the client left at the earliest, so a server full of quiet streams stayed
  full after their clients had gone. The producer is stopped wherever it is
  waiting, and what it registered with `Region::defer` or `acquire` runs.

- **`postgres` reports a `COMMIT` that could not be sent as `RolledBack`**, with
  the reason. It said that the outcome was not known.

- **A contained trap says where it happened.** `contain` and `Router` printed
  one line and nothing else, `KHORA_BACKTRACE=1` or not, so a trap in a request
  handler could not be found. They print the backtrace a trap that ends the
  program prints, or without the variable the note that says how to get one.
  Ten contained traps in any 60 seconds do, in at most 60 frames each; the
  rest print one line, so a client that can cause a trap cannot make the
  server spend its time on them.

- **A release build's backtrace reads like a debug build's.** Functions were
  named by their linker symbols, `kh$boom$main$main` for `boom$main$main`, and
  the C runtime's frames were left below them. A runtime function that found
  the trap, such as a `Decimal` operation's, is no longer above the line that
  called it. On Windows the runtime's frames no longer follow the program's.

- **A backtrace of a package named like a trap, such as `khora_todo`, showed none
  of the program's frames.** It shows them all.

- **A server kept an HTTP/1.0 connection open.** Such a client reads until the
  close unless it asked to stay, so one that sent no `Connection` header waited,
  and held one of the server's places, until the idle limit. `Connection` is also
  read as the list it is: `close, TE` closes.

- **`khora --version` in a task named the wrong version.** In a project pinned to
  0.4.0 with a newer `khora` on the `PATH`, `khora check` in a task was run by
  0.4.0 and `khora --version` beside it answered for the newer one. Both go to
  the pinned version.

- **A pinned version that is on the `PATH` was called "not installed".** With
  0.4.0 from the installer and a newer version as the default, `khora check app`
  was refused for an `app` that pins 0.4.0. The `khora` on the `PATH`, or where
  the installer puts it, is used when it is the version pinned.

- **`khora approve` and `khora tree` say that they need Khora 0.5** in a project
  pinned to an older version, as `khora search` does. They answered
  "unrecognized subcommand".

- **Links into the documentation keep their `#section`.** Those that
  `khora --help` and error messages print led to the top of the page, and to a
  page with nothing on it for `curl`.

- **`khora std search read line` needs no quotes.** The second word was refused
  as an unexpected argument, and quoted the two were looked for side by side.
  It finds the entries that have every word, in the name or the documentation.
  The search an editor's agent makes does the same.

- **`khora toolchain which` and `khora toolchain default` said there was no
  default** where `khora toolchain list` showed one. All three name the version
  on your path.

- **The pages say what is printed.** The Environment page promised a location
  for a trap where there is a note; Debugging and Linux described backtraces a
  release build does not print; the Standard library page said that almost no
  example is compiled, when all are type-checked; Types misquoted an error.

- **`with { Deps | users: Users }` has what the row `Deps` lists.** Its labels were
  not in scope in the function, and no caller could supply it. The same goes for
  `{ users: Users | Deps }`, for several rows, and in a trait, a function type or a
  `let`. A name there that is not a row is refused with what to write, as is one
  label given twice with two types, and a `row` that includes another.

- **An `impl` may have a type parameter that only the trait's argument uses**, as
  in `impl<A: Show> Convert<A> for Int`. `khora check` accepted it, and the build
  stopped on every call to it, whatever the type.

- **An `impl<A: Share>` answers for a plain record.** It was refused there,
  though a record with no `mut` field may be shared.

### Changed

- **A server says when its last connection is taken**: one warning on standard
  error, as JSON, at most once a minute. It said nothing while everybody else
  waited. This is for `Router::listen`, `listen_quietly` and `listen_tls`.

- **A `postgres` pool says when it cannot connect, and when it can again**: one line
  on standard error for each, as JSON, however many attempts are made. It names
  the server, the database and the reason, and never the password. The reason is
  the server's own text, which can name the user.

- **A new project refuses what its `khora.toml` does not list.** `khora new` writes
  `[permissions] default = "deny"`, for a program, a library and a service. It wrote
  no table, which allows everything. A member of a workspace with
  `[workspace.permissions]` takes that table instead. Projects that exist are not
  changed.

- **`khora new my-api` makes the directory `my-api` and the package `my_api`**, and
  says so. It was refused, because a package name cannot have a hyphen in it. Other
  names that are not package names are refused as before.

- **`khora toolchain install` and `khora toolchain update` fetch the build this
  machine can run**, by the installer's rule. A `khora` compiled from source on an
  older glibc fetched the glibc build, which failed on its first command. They read
  `KHORA_INSTALL_TARGET`, as the installer does. The `khora` on your `PATH` answers
  these commands, so run the installer again to get this.

- **A missing linker is answered with the command that installs it**, such as
  `sudo apt install gcc libc6-dev`, for Debian, Ubuntu, Fedora, RHEL, Arch,
  openSUSE, Alpine, macOS and Windows, and what is like them. The installer prints
  it last, where it was printed before the download and named Debian's command on
  every Linux but Alpine. A build that stops for want of a linker no longer says
  first that it "is not cached".

### Added

- **`std::net::http::is_stopping()`** says whether the program has been asked to
  stop and its routers are finishing. A streamed response that would never end asks
  it between events and ends itself, where it was cut off after the whole of
  `Router::stopping_within`.

- **`Method` has `Show`**: `"${request.method}"` is `GET`.

- **`khora new my-api --service` writes an HTTP service** that `khora test` and
  `khora run` accept as it is, with no database and nothing to download: a route
  that adds a user and one that reads it back, a body checked by a schema with every
  bad field named in the 400, typed errors turned into statuses in one place, a store
  behind an effect with tests that replace it, settings from the environment, JSON
  logs, a time limit on each request, strict lints, an `AGENTS.md` for coding
  agents, a GitHub workflow and a Dockerfile for an image with one static program
  in it. [Build a
  service](https://khoralang.com/docs/next/getting-started/service/) walks through
  it. `--service` does not combine with `--lib`. In a workspace, or anywhere below a
  `khora.toml` that pins the compiler, the workflow and the Dockerfile are left
  out, because both belong to the root.

- **Standard input.** `std::io` has a capability, `Stdin`, made by
  `Stdin::real()` where the program starts, with one operation that reads at
  most so many bytes, and two functions over it: `read_stdin_text` and
  `fold_stdin_lines`, which are `read_text` and `fold_lines` without a path.
  Waiting for input holds up no other fiber, and a canceled fiber stops waiting.
  It is a preview, and has no `[permissions]` key. [Read standard
  input](https://khoralang.com/docs/next/cookbook/reading-standard-input/)
  writes a filter.

- **Khora installs on Debian 12, Ubuntu 22.04, RHEL 9 and any other Linux whose
  glibc is older than 2.39**, on x86-64 and arm64, with the ordinary command. The
  installer refused them, because the glibc build cannot start there. It takes the
  static musl build instead and says so in one line. Building there needs `gcc` and
  nothing else, programs are static executables, and `--lib` is not available;
  [Installation](https://khoralang.com/docs/next/getting-started/installation/#debian-12-ubuntu-2204-and-rhel-9)
  has the differences. `--target` still names a build outright. 0.4.0 and earlier
  have no musl build and are still refused.

### Diagnostics

- **A refusal by the manifest names the entry that would allow it.** A program that
  read a file it was not granted ended with `value: IoError::Denied(/etc/hostname)`,
  which does not mention `khora.toml`. The next line does: ``fix: khora.toml does not
  allow this. Under `[permissions.fs]`, add "/etc/hostname" to `read` ``. The same
  goes for an environment variable, a program, a host and a port, when nothing
  catches the error.

- **A missing `with` line is explained as one.** A function that calls
  `users.find_name(id)` and does not ask for `users` was told ``cannot find
  `users` in this scope; did you mean `Users`?`` and then, of a `catch` that
  was right, ``nothing in this expression raises `UserError` ``. It is one
  message, which names the function, the effect and the line to add:

      `display_name` calls `users.find_name`, but its signature does not ask
      for the effect `Users`. Add `with { users: Users }` after its return type

  A function that has a row is shown the row it should have, whole. `main`, a
  `test` and a `bench` are shown the `with` block that installs a handler.
  When two effects have the operation, both are named. The editor offers the
  row as a quick fix. `khora check --fix` does not: it changes only files that
  compile.

- **Calling a function that needs a capability yours lacks shows the row to
  write**, with the import if the file lacks it: ``Add `with { reads: FsRead }`
  to `load`, after its return type``. In `main`, a test and an export it shows
  the `with` block that makes the real one, or that installs a handler the file
  already has, since nothing could pass a row to those.

- **A failure nobody handles names the function and both ways out**: ``Declare
  `raises UserError` on `display_name`, or handle it here with `catch { .. }` ``.
  In a method of a trait impl it names the trait as well, and the editor no
  longer offers to add `raises` to the impl alone.

- **A `Raised` given where its error is wanted says how to get the error out**:
  ``write `Raised::only(trouble)` ``. It said "expected `Problem`, found
  `Raised<Problem>`".

- **A pattern that names too few values is shown completed**: ``Write
  `Pair::Two(a, _)` `` for `Pair::Two(a)`. It said `Pair::Two(_, _)`, which drops
  the `a` the arm uses.

- **Errors inside a dependency name the package**, the version of it that does
  not compile, and how to get one that does. A project moved to a new Khora
  without its `postgres` was shown 24 errors in files it does not own.

- **What follows from a name that does not resolve is not an error of its own.**
  Nothing is said about the `catch` around it, or about `+` on what it would
  have returned. An effect whose operations a function calls without asking for
  it is reported at the first call only.

- **A `catch` that leaves a case out is called a `catch`**, where the error
  said "this `match` is not exhaustive".

- **"Did you mean" suggests a misspelled constant.** A constant of the same
  file was counted twice, as a tie with itself, and never suggested.

- **Two letters swapped are one mistake to "did you mean"**: `usres` beside
  `users` got no suggestion.

- **A type, effect, trait, `row` or `context` written where a value belongs is
  called what it is.** `Users.find_name(id)` and `with { users: Users }` said that
  the type "was never worked out" and might be "a gap in the compiler". The
  message shows what to write: the operation on the function's own label, the
  handler to install, `Desk::new(..)` for `Desk.new()`.

- **An operation called by itself, `find_name(id)`, is shown on its label**,
  `users.find_name(..)`, where the error said only that it was not found.

- **A misspelled operation or method gets a "did you mean"**: `` `Users` has no
  method `find_nmae`; did you mean `find_name`? ``

- **`Users::real()` is suggested only for an effect that has one.** For another,
  the message shows the handler the file has, or the shape of one to write.

### Documentation

- **[Put a whole service
  together](https://khoralang.com/docs/next/cookbook/whole-service/)** is a new
  recipe: a `Router`, a PostgreSQL pool, a background worker, a retry that cannot
  apply a change twice, and a clean stop, in one program.

- **Two entries of 0.5.0-rc.4 made faults of 0.4.0 look smaller than they are**,
  and are corrected below. In a release build made by 0.4.0 or earlier, a `match`
  whose arms all have guards could run an arm whose guard was false and carry on
  with a wrong answer. A `let` that takes a `String` out of a record by name can
  crash in every release from 0.2.0 to 0.5.0-rc.3.

- The capabilities page said that a Khora program cannot host a plugin. It can,
  with the [`plugin_host`](https://khoralang.com/docs/next/packages/plugin-host/)
  package.

- The `khq` example can read a file: its manifest granted none. It exits 1 or 2
  when it fails and writes its errors to standard error. The `link_shortener`
  example refuses a URL with a line break, a space or another control character
  with a `400`; it stored the link, and every visit was a `500`.

## 0.5.0-rc.4 — 2026-12-23

**rc.4 fixes a security problem that is in rc.3, in rc.2 and in 0.4.0.** A
header value holding a line break could add headers to a response, or replace
its body. A service that puts text from a request in a header, such as a
redirect's `Location`, should be rebuilt with this version. The entry is the
first under Fixed.

**Coming from rc.3**, run the installer again with `--pre`, move each project's
`[toolchain] version` to `0.5.0-rc.4` and any `rev = "v0.5.0-rc.3"` to
`v0.5.0-rc.4`. Then:

- **Some programs stop compiling.** A `match` that misses a case is refused
  wherever the case is, in a tuple above all: nothing checked those, and the
  program stopped when it got to the missing case. The error names the cases to
  add. Patterns that leave out a value or have the wrong type are refused too.
- **A server finishes its requests when it is asked to stop**, for up to eight
  seconds. Whatever stops it has to wait longer than that.
- **`DbError` has changed.** `Rejected` has a second value, the database's own
  code, and `RolledBack` holds the error that ended the transaction and not its
  text. A `match` on either needs the new shape.

**Coming from 0.4.0**, read the rc.3 and rc.2 sections as well. What rc.3's
opening says about the installer and the `khora` on your `PATH` holds here, with
this version's number.

**With a release candidate, install the packages in this repository by its
tag**, with the candidate's own version:

    khora install postgres --rev v0.5.0-rc.4

### Breaking

- **A `match` on a tuple was accepted without covering every case.** Nothing
  checked one, so `match (a, b) { (true, true) => 1, (false, _) => 2 }` passed
  `khora check` and built. When the program reached the missing case,
  `(true, false)`, it stopped there with an illegal instruction (exit 132 on
  Linux) and no message from Khora, in a debug and a release build alike. Such a
  `match` is refused, and the error names each missing case, up to a hundred;
  add an arm for it, or a `_`. Every release up to 0.5.0-rc.3 has this fault.
  Where the last arm had a guard, 0.4.0 and earlier did not stop: see the next
  entry. An arm of one that can never run is reported too.

- **A `match` whose only arms have guards was accepted over some types, and in
  0.4.0 and earlier it gave wrong answers.** Over a type parameter, a function,
  an `Array`, `()` or a tuple, `match f { g if g(1) > 5 => 1 }` passed
  `khora check`. When every guard was false:

  - **0.1.0 to 0.4.0, `--release`**: the program usually ran the last arm as if
    its guard were true, and carried on with status 0. It could also return a
    meaningless number or crash.
  - **0.1.0 to 0.4.0, debug**: a segmentation fault, or a meaningless number
    where the arms hold an `Int`.
  - **0.5.0-rc.2 and 0.5.0-rc.3**: the program stopped, as in the entry above.

  It is refused. Add an arm without a guard. If a program built with 0.4.0 or
  earlier is refused here, what it answered may have been wrong.

- **A literal pattern has to be of the value's type.** `1` over a `String`
  passed `khora check` and crashed the compiler in `khora build`. `true` or
  `'a'` over an `Int` passed too, and built where the value was a constant.
  All are refused by `khora check`.

- **A pattern names every value its case holds.** For a case holding two,
  `Pair::Two(a)` and a bare `Pair::Two` were accepted beside a `_` arm, and
  ignored the rest.
  Write `Pair::Two(a, _)`. One value too many is refused by `khora check`,
  where only `khora build` refused it, with an error about something else.

- A record pattern that names a field twice is refused. `Point { on: true, on:
  false }` was counted as covering every `true`, and the program stopped on one.

- A `let` that takes a tuple apart with a pattern that can fail, such as
  `let (Option::Some(x), y) = pair;`, is refused by `khora check`. Only
  `khora build` refused it.

- An arm that can never run is reported in two places it was not: with a guard,
  after arms that take everything it could (`match n { _ => 0, k if k > 3 => 1
  }`), and repeated in a `catch` that also has a `_`. Delete it, or move it up.

- **On `SIGTERM` or `SIGINT`, a program running a `Router` finishes the
  requests it has begun before it stops**, for up to eight seconds; it stopped
  at once (see Fixed). Whatever stops it has to allow longer than that.
  `docker stop` allows ten seconds unless told otherwise, which leaves two for
  finalizers: use `--stop-timeout` if yours need more, as those of a
  `postgres` pool may when the database has stopped answering. While a request is
  being finished, a second signal cancels the program and a third kills it,
  where the second did; and fibers beside the router are canceled after the
  last answer and not at the signal. `Router::stopping_within(router, 0)` is
  the old behavior. A server with an endless stream open takes the whole eight
  seconds.

- A response with a header that is not one line is sent as a `500`, and a call
  with one is `CallError::BadHeader`, a new case for an exhaustive `match`
  (see Fixed). A header name that is not a token is treated the same: `X One`,
  `X-One:` and the empty name were sent.

- An HTTP/1.1 request with no `Host` is refused with `400`, and so is any
  request with two (see Fixed). A health check written by hand is the likely
  one to need the line.

- `std::net::http::Router` has one more public field, `stop_within`.

- **`DbError` keeps the database's code and a transaction's cause.**
  `DbError::Rejected(why)` is `DbError::Rejected(why, code)`, where `code` is
  the engine's own (`Option::Some("23505")` from PostgreSQL), and
  `DbError::RolledBack` holds the `DbError` that ended the transaction instead
  of its text. A `match` on either needs the new shape; to make a refusal of
  your own, write `DbError::rejected("overdrawn")`. `why.code()` finds the code
  through any number of transactions, so a deadlock can be told from a
  violated constraint without searching the message. A refused statement's
  text no longer ends in `[23505]`; `show` still prints it.

- **`postgres`: `PgError::Refused` has a second field**, the SQLSTATE.

- **`postgres`: `Reconnect` has a new field, `statement`.** A `Reconnect`
  written out in full needs `statement: Option::None`; one that starts from
  `..Reconnect::default()` does not change.

- **`postgres`: a borrower stopped while the server is answering costs the pool
  a reconnect.** The connection used to be read to the end of the answer and
  lent again, for as long as that took.

- **A command that names a project is run by the version that project pins**
  (see Fixed). `khora build app`, run beside `app`, used your default
  toolchain or the pin of the directory you were in; a script that relied on
  that gets `app`'s version. Three things it accepted are refused: a pinned
  version that is not installed (`khora toolchain install <version>`), a
  project with no `[toolchain]` (add the table the message prints), and one
  command given projects that pin different versions, such as `khora check a
  b` (run it once for each). A file in no project is run by your default, and
  no longer by the pin of the directory you are in. A lockfile that such a
  command moved to a newer format is refused by an older pinned version;
  restore `khora.lock` from version control.

- **Setting `KHORA_TOOLCHAIN` by hand does not turn a project's pin off** (see
  Fixed). With any value it made `khora` run every project itself, pinned or
  not. To run another version, change the pin.

### Fixed

- **A header could hold a line break, and so write other headers.**
  `Response::with_header("Location", next)`, with `next` taken from a request,
  let whoever wrote the link set cookies for whoever followed it, or replace
  the body. A carriage return, line feed or NUL in any response header's value
  or in the content type now makes the response a `500` with none of the
  original in it, and a line on standard error names the header. Nothing is
  stripped. **A service that puts text from a request in a header should be
  rebuilt.** The same held for the headers and the URL of an outgoing `Call`:
  those are refused with `CallError::BadHeader` and `CallError::BadUrl` before
  anything is dialed.

- **`SIGTERM` dropped every request a server was answering.** The signal
  canceled the handlers with everything else, so a deploy gave the clients of
  a busy service an empty reply, some of them for work that had been done.
  Now a `Router` stops accepting, closes the connections with no request on
  them, lets each request that has begun finish, tells its client
  `Connection: close`, and only then is the program canceled, with status 130
  and every finalizer run as before. Connections the operating system was
  holding at the signal are served too. This is so for `listen`,
  `listen_quietly`, `listen_tls`, `serve_forever` and `serve_secured`, with
  nothing to call. `Router::stopping_within` sets the limit, and
  `default_stop_grace()` is the eight seconds. A stream that is cut off when
  the time runs out ends without its last chunk.

- **A TLS client that did not read could keep a server from stopping.** Once
  the sockets between them were full, the server waited for room to write to
  it even after a signal, a `timeout` or `Fiber::cancel` had canceled the
  connection, so the program ran on until it was killed. The write now ends
  with the cancellation, and closing a TLS connection waits at most ten
  seconds to send its goodbye.

- A TLS connection closed while something its client had sent was still unread
  was reset, and the client could lose the end of the last answer. What has
  arrived is now read first, as it already was on a plain connection.

- A request with two `Host` headers was answered, by whichever came last, and
  an HTTP/1.1 request with none was answered too. Both are `400`, and the
  connection is closed.

- **`postgres`: a `timeout`, a cancel or a `SIGTERM` did not end while the
  server was not answering.** `timeout(500, ..)` around a `transaction` waiting
  for a locked row returned when the lock was released, and never when the
  network had gone silent, because the cleanup sent a `ROLLBACK` behind the
  unanswered statement and waited for it. The connection is now closed and the
  server asked to stop the statement (`CancelRequest`, over TLS when the
  connection is), so the lock is let go as well.

- **`postgres`: a `COMMIT` that was never sent is `RolledBack`.** A transaction
  whose connection was lost before its `COMMIT` answered `Disconnected`, which
  says the outcome is unknown when nothing can have been applied.

- **`postgres`: the TCP connect is held to `handshake`**, so an address that
  drops packets no longer holds a pool's slot and `close` for minutes.

- The silent faults under Breaking: the uncovered tuple, the arms that all have
  guards, the dropped payload and the field named twice.

- **A `let` that takes a `String`, or any other value on the heap, out of a
  record by name could crash.** `let User { id, name } = user;` released `name`
  twice, and a program that did so stopped with a segmentation fault, often not
  at the first record but at a later one. Every release from 0.2.0 to
  0.5.0-rc.3 has this fault, in debug and release builds. A `match` on the same
  pattern was right, and so was a `let`
  through a tuple or a case taken by position.

- A `match` that names every case is accepted however deep the cases nest.
  Three constructors deep, as in an `Option<Option<Option<Int>>>` or the
  `Option<Result<Option<A>, E>>` that `timeout` around a database read
  returns, it was refused with "pattern `Some(Some(_))` not covered". So were
  a tuple inside a case, with every element named, and a `catch` over a
  generic error that named every case of what it holds.

- The cases of a type imported under another name can be used. After
  `import app::paint::{Shade as Tone};`, `Tone::Dark` was "not in scope", in a
  pattern and in an expression.

- `let Token::Token = t;` builds, for a type with that one case. `khora check`
  accepted it and `khora build` said it could fail.

- A misspelled case in a pattern is one error. The arms after it were also
  called unreachable.

- **`khora build app` ignored the pin in `app/khora.toml`.** The pin was looked
  up from the working directory and never from the project named, by every
  command that takes a path or `--path`. So a project pinned to 0.4.0 was
  built by a release candidate that was the default, its `khora.lock` was
  rewritten in a format 0.4.0 refuses, and a pin to a version that was not
  installed was not noticed. In a directory with a pin of its own, that one
  was used instead. This holds with an older `khora` on the `PATH` too, when
  your default is a version with this fix: 0.4.0 hands the command to the
  default, which hands it on to the version `app` pins. Where 0.4.0 keeps the
  command, or hands it to another version without the fix, `app`'s pin is
  still ignored; run the installer again to replace it.

- **A `khora` started by a task ignored pins.** The variable that says a command
  was handed to another toolchain, `KHORA_TOOLCHAIN`, was left set for what
  `khora task`, `khora run`, `khora test` and `khora bench` start. So `khora
  build ../other`, or `cd ../other && khora build .`, in a task was run by
  whichever `khora` was on the `PATH`, whatever `other` pins. It is removed
  from their environment. A task in a project pinned to an older version still
  has it, and a `khora` with this fix on the `PATH` obeys the pin there too.

- `khora --offline toolchain list` is answered by the `khora` you typed, as it
  is without `--offline`, and so are `khora new` and `khora update --pre`.
  With the option in front they were handed to the pinned version, and
  refused where it was not installed.

- `khora toolchain list` right after an install began "nothing installed
  here". It lists the running version first and then says that no other is
  installed.

- `install.sh`, when a release cannot run on the machine, links the
  installation page of the version being installed. For a release candidate
  it linked the page of the stable release before it.

- The documentation links in `khora <command> --help`, in error messages and
  in the C header `khora build --lib` writes lead to the pages for the version
  that printed them, `/docs/v0.5/..` for 0.5. They led to the newest stable
  release's, which from a release candidate is the release before it.

### Changed

- **A missing import names the module.** ``cannot find `print` in this scope;
  import it from `std::core` ``, and the same for a type, a path such as
  `List::empty` and a constructor in a pattern, for anything `std`, a
  dependency or another module of the package exports. Where several modules
  export the name, all of them are listed.

- A missing case is named as an arm is written, `Option::Some(Option::None)`
  and `Point { on: false }`. It was `Some(None)` and `Point(false, _)`, neither
  of which matches it.

- `[a, b]` as a pattern is one error, saying that there are no list patterns
  and showing `List::Cons(a, rest)`. It was up to six.

- A `;` that drops the value a block was wanted for is named and underlined,
  where the message was "its body has type `()`" under the whole block. An `if`
  with no `else` where a value is wanted is one error that says to add the
  `else`, not two.

- A call with too few arguments names the ones missing when the types of the
  others say which: `` `Router::listen` was not given `address: String`; it
  takes `router`, `address`, `port`, in that order ``. It counted them and then
  called the port a wrong `String`.

- Reading a field of the error from the `Raised` that holds it says to write
  `Raised::only(failure).field`, or to raise it into a `catch` where it may be
  one of several errors. It said to import `Raised`, which did not help.

- A failed `assert` names its test and its file: ``khora: test `alpha`:
  assertion 1 failed, at line 3``, then `at ./src/alpha_test.kh:3`. In
  `khora test --format json` the `test_failed` event of an assertion has a
  `location`, as a trap's has.

### Added

- **`postgres`: `Reconnect.statement`**, a limit in milliseconds on each
  statement, counted by the program so that it holds against a frozen server.
  There is none by default.

- **`postgres`: `health(pool).why`** says why the last connection attempt
  failed, while the pool is still trying.

- `std::process::ProcessError` has `Show` and `Eq`, as the other permission
  errors do. `Raised::describe` gave only `ProcessError` for one, and gives
  `ProcessError::Denied(git)`.

### Editor

- "Add the missing arms" writes the inner cases with their types. It wrote
  `Option::Some(None)`, whose `None` is a name that matches everything. It is
  offered for a `match` on a tuple as well.

- The `serverInfo` of the language server and of `khora mcp` reports the
  release candidate it is, `0.5.0-rc.4`; both said `0.5.0`.

## 0.5.0-rc.3 — 2026-12-22

**rc.3 fixes two security problems, both present in 0.4.0 and in rc.2.** A
package's git address could run a command on the machine that resolved it, and
a server built on `std::net::http` could be made to run a request hidden inside
another one's body. The entries are the first two under Fixed.

**Coming from rc.2**, run the installer again with `--pre`, move each project's
`[toolchain] version` to `0.5.0-rc.3` and any `rev = "v0.5.0-rc.2"` to
`v0.5.0-rc.3`, and rebuild every service that uses `std::net::http`. A service
that takes large uploads has to allow for the new sixty-second limit on a
request's body. Most of the other Breaking entries refuse something that was
reported as done and was not.

**Coming from 0.4.0**, read the rc.2 section as well, and run the installer
first. The `khora` on your `PATH` stays 0.4.0 until the installer replaces it;
no `khora` command does, and a toolchain installed by one goes beside it. 0.4.0
is kept as a toolchain, so projects pinned to it still build.

    curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh | sh -s -- --pre

(`installrc.ps1` on Windows; without `--pre` once 0.5.0 is released.) Until
then 0.4.0 answers these itself, in every project: `khora update` installs the
newest *stable* release and makes it the default, which in a project pinned to
a 0.5.0 candidate puts every unpinned directory on 0.4.0; `khora new` pins
0.4.0; and `khora toolchain update` does not exist.

**With a release candidate, install the packages in this repository by its
tag**, with the candidate's own version:

    khora install postgres --rev v0.5.0-rc.3

Without `--rev`, `khora install postgres` takes 0.1.0, the release for Khora
0.4, which a candidate cannot compile.

### Breaking

- Some forms of a dependency's `git`, `rev`, `tag` and `subdir` are refused,
  in every manifest, in `khora.lock` and by `khora install`. For `git`: a
  transport other than `https`, `ssh`, `http`, `git` and `file` (write
  `ssh://` for `git+ssh://`, and `https://` for `ftp://`); a scheme in capital
  letters (write `https://`); `<helper>::<address>`, or an address git's
  `insteadOf` rewrites to one (fetch the repository with git and name the
  local copy by its path); a space or an encoded control character in an
  address that is not local (write `%20` for a space). For `rev` and `tag`: a
  value that starts with `-` or holds a space, `..` or any of `: ? * [ \`,
  such as `HEAD:x` or `v1.*`; write the name of the branch or tag, or the
  commit id. For `subdir`: a value that starts with `./`, `/` or `-`, or holds
  `..`, `//`, `:` or `\`; write the path from the repository's root,
  `packages/x`. A symbolic link in a fetched package that leads out of its
  repository, or in a circle, is refused as well (see Fixed), and so are
  directories nested more than 256 deep, links counted; its author has to
  commit the files. `khora publish` works over the same five transports, so an
  `origin` behind another remote helper has to be tagged and pushed with git.

- A `rev` that is only the end of a name, such as `main` for the branch
  `feature/main` or `tags/v1` for the tag `v1`, is refused, naming what the
  repository has. For a name that a tag and a branch share, `rev` now takes the
  tag; write `refs/heads/<name>` for the branch.

- A package name that is a keyword (`match`), a word held for a later Khora
  (`yield`), `_`, `std` or `khora` is refused in `khora.toml`. No other package
  could import or depend on one. Rename the package and its `module` lines.

- `khora publish` refuses releases it used to make: see its entries under
  Fixed. The ones that need a decision are a dependency moved to another
  line, which needs the version bump of any other breaking change, and a
  generated source file that git ignores, which has to be committed.

- An entry of `[workspace] members` with no wildcard has to name a package. One
  that did not was skipped, and `khora test` reported the members it found as
  clean. Correct the entry or remove it. A pattern, `packages/*`, may still
  match nothing.

- A server refuses requests it used to answer: see the request smuggling
  entry under Fixed. The ones an honest client may send are a header line with
  no colon or with a space before it, a name with a character no header name
  has, a line ended by `\n` alone, `Content-Length` twice with one value, and
  any `Transfer-Encoding` but `chunked`. A request cut off before its end is
  `400` or `408`; a handler was given what had arrived.

- A request has to arrive in time: ten seconds for its headers from their
  first byte, then sixty for its body. An upload that takes longer is cut off
  with a `408` even while it is moving; `Router::reading_within` allows more.

- `std::net::http::request_length` answers a `RequestLength` -- `Arriving`,
  `Counted(bytes)`, `Chunked(body)` or `Refused(status, why)` -- and not an
  `Int` that was -1 for the first and could not say the last two. Match on it.

- `std::net::http::Transport` has a fourth closure, `deadline: (Int) -> ()`,
  which makes every read give up that many milliseconds from now, or clears
  that at zero. A program that writes a `Transport` record out adds it;
  `deadline: fn _millis => ()` is allowed, and leaves a single read that never
  returns unbounded. `Router` has two more public fields, `head_within` and
  `body_within`.

- `khora build` refuses a program with an undecided type in a function nothing
  calls, such as `let xs = []; List::length(xs)`. It compiled only what `main`
  reaches and so passed over it. Annotate the binding the error names (see
  Fixed).

- `khora check` on a directory with no Khora code is an error. It checked the
  standard library and exited 0. That includes a directory that only holds
  packages and is not a workspace root: name a package, or list them in a
  root's `members`. `khora test` refuses the same directories, where it said
  `no tests` and exited 0; a package with code and no tests still passes.

- `khora doc` over more than one package writes each page under its package's
  name, `one/util.md` where it was `util.md` (see Fixed). Links to those pages
  have to change, and the next run deletes the old ones. Documenting one
  package writes the same paths as before, unless it has a module named after
  itself, `p::p`.

- `khora bench --filter` exits 1 when it matches none of the benchmarks there
  are, as `khora test --filter` does. At a workspace root that is asked of each
  member that has benchmarks, so name the member the filter is for.

- `khora update` leaves an exact requirement, `"=0.1.0"`, alone and names the
  newer release. It raised it to `"=0.1.1"`.

- `khora sbom` gives a dependency taken by `version` that version, where it
  gave the commit id; the commit is in the `purl`, as `vcs_url`, with the
  package's directory when it is not the whole repository.

### Fixed

- **A manifest could have git run a command.** A dependency's `git` value that
  began with `-` was read by git as an option, and `--upload-pack=<command>`
  ran the command, during `khora check` and everything else that resolves
  dependencies. The manifest did not have to be yours: a dependency's own
  dependencies are fetched the same way. So could the `url` and `revision` of
  a `khora.lock` and an address given to `khora install`. Every `git`, `rev`,
  `tag` and `subdir` is checked before git is started, wherever it comes from,
  and passed to git where it cannot be an option. The refusal names the file
  and the key, with control characters written out.

- **Request smuggling: a server built on `std::net::http` could be made to run
  a request hidden inside another one's body.** It ignored
  `Transfer-Encoding`, took a `Content-Length` it could not read (`-5`, `0x20`)
  as 0, and let the last of several win. The body was then lost, with a `200`,
  and its bytes were read as the next request on the connection. Behind a
  proxy that framed the request correctly, that hidden request reached the
  server without the proxy having checked it: past its authentication, its
  path rules or its log. **Every server on 0.5.0-rc.2 or earlier that a proxy
  forwards untrusted requests to should be upgraded.** Now a chunked body is
  decoded, under the same size limit as a counted one, and a request whose
  length is not certain is refused, its connection is closed and nothing after
  it is read. `400` for a `Content-Length` that is not digits alone, is past
  `Int` or is given twice; for `Transfer-Encoding` beside `Content-Length` or
  on a request that is not HTTP/1.1; for a header line with a space before the
  colon, folded under the one above, without a colon or with a character in
  its name that none has; for a bare `\n` or `\r` or a NUL in the headers;
  and for a malformed chunk. `501` for any other `Transfer-Encoding`.

- **Packages and the index are fetched over `https`, `ssh`, `http`, `git` and
  `file` only**, whatever git's configuration allows. An address naming
  another transport (`ext::`, `ftp://`, a `git-remote-*` program) is refused,
  and so is an `insteadOf` rewrite onto one. `GIT_ALLOW_PROTOCOL`, where it is
  set, can narrow the list and not widen it.

- **A package fetched with git could point at this machine's directories.**
  Its `path` dependencies could be absolute, climb out with `..` or go through
  a symbolic link, and whatever package was there was compiled in, with no
  `publish = true` asked of it. They have to stay inside the package's own
  repository. `subdir` has to as well, symbolic links included.

- **Symbolic links in a package fetched with git were followed anywhere.** A
  linked directory or `.kh` file had this machine's files compiled into the
  program, a linked `khora.toml` was read from wherever it led, and links in a
  circle could keep a resolution walking them without end. A link a build
  would read through has to lead inside the package's repository, and the
  refusal names the package and the link.

- A `checksum` in `khora.lock` that was a path, such as `../../x`, had that
  directory built as the package it stood for. A `checksum` that is not 64
  lowercase hex digits is refused.

- `khora check`, `fmt`, `task` and `release` passed a `--since` value beginning
  with `-` to git as an option: `--output=<file>` wrote the file, and the
  check reported that nothing had changed. `--since` and `khora publish` need
  git 2.24 or later for this; fetching packages does not.

- `khora install` took `C:\repo`, and `user@host:path` for any user but `git`,
  for the name of a package in the index.

- `khora install` wrote an address, `--rev` or `--subdir` holding a `"` or a
  `\` into `khora.toml` as it stood, which broke the manifest or added keys to
  it. They are written as escaped TOML strings.

- A client that sent a byte at a time held its connection for ever, since each
  byte renewed the ten-second limit on a read, and 256 of them kept everybody
  else out of a server with the default limits. The headers and the body each
  have a limit of their own, `Router::reading_within(head, body)`, and past it
  the answer is `408`. It covers the TLS handshake too, and a limit set with
  `std::net::tls::set_receive_timeout` is on a whole `receive`, not on each
  packet of the record it is waiting for.

- A pipelined request was read from somewhere in its middle when the one
  before it nearly filled the buffer: the bytes that did not fit beside it
  were dropped.

- A request whose client closed or fell silent before its body was complete
  was given to the handler with the part that had arrived. It is refused.

- `khora check` passed a program that left a type undecided where a build needs
  it, and `khora build` refused it inside `std`: `let xs = [];` followed by
  `List::length(xs)` was "the type of `_h` is not determined", about a local of
  `List::length`'s. Both refuse it at the program's own line and give the
  annotation to write, `let xs: List<TheType> = ..`. An undecided type nothing
  needs, such as the error type of a `Result::Ok(3)` that is only matched, is
  still accepted.

- An error that only code generation finds was shown in whichever source file
  sorted first, usually `std/clock_native.kh`, on a line with nothing to do with
  it. `khora build`, `khora test` and `khora bench` show it in the file it is in.

- `pub const LIMIT: Int = 7;` could not be used from another module: "nothing
  worked out its type". A constant with its type written on it can be, a record,
  a list and a function included, and its value may use what is private to its
  own module. One with no type is still refused there, and the message says to
  write it. One whose value can raise or needs a capability is refused there too.

- A missing `;` was reported as "this `{` is never closed", about a brace that
  is, and "expected a declaration" about the next line. It is "expected `;`",
  after the statement that lacks it. A `let`, `import` or other declaration
  without its `;` is reported at its own end rather than at the start of the
  next line. A missing `}` before a `test`, `bench`, `row` or `context` is that
  one error, without "expected a declaration" after it.

- The message for a call whose type nothing decides named `Map::new` as
  `#Map::new`, in the line it said to write.

- `install.sh` and `install.ps1`, run over an existing install, deleted the
  whole of `KHORA_HOME`: every other toolchain, the default, the package store,
  the cache and the package index. A project pinned to a version that had been
  installed stopped. They replace only what a release holds (`bin`, `std`,
  `targets`, `licenses`, the license files and `README`), each part whole, so an
  old `std` file is never left among new ones. The version replaced is kept as a
  toolchain, since a project may be pinned to it; it takes the disk space of one
  toolchain until `khora toolchain remove`. A failure partway puts back what was
  there, and a release that cannot run on the machine replaces nothing. Two
  installers run at once take turns. An install into a directory whose `bin` has
  no `khora` in it, or that has somebody else's `README` or license files and no
  `khora`, is refused.

- `install.sh` with `KHORA_HOME` set and `HOME` unset installed and then stopped
  with an error. With `CDPATH` exported, a relative `--to` could name another
  directory.

- After the installer, `khora --version` is the version it printed. A default
  chosen earlier is cleared, and the command that selects it again is printed.
  It used to be deleted with everything else.

- The installer says "open a new shell" only when a new shell will find
  `khora`. With no shell profile to add a line to, or with `--no-modify-path`
  (`-NoModifyPath`), it says so and gives the line. The line it adds to a
  profile ends in `# added by the Khora installer`, and the closing message
  gives both steps of uninstalling: deleting the directory and deleting that
  line, naming the files it is in.

- `khora toolchain link` accepted any file. It runs the file with `--version`
  and refuses one that does not answer as Khora within 30 seconds.

- `khora toolchain install` of a version that was never released says so, where
  it said the build might still be on its way.

- `--locked` is accepted by every command that resolves dependencies: `check`,
  `build`, `run`, `test`, `bench`, `tree`, `why`, `graph`, `task`, `publish`,
  `fmt` and `release` (for `--since`) and `install` with no name or URL, as well
  as `sbom`, which was the only one; and by `doc`, which resolves nothing. It was
  documented for all of them. `why`, `graph`, `--since` and the ordering of a
  workspace's tasks also ignored `KHORA_LOCKED` and could write the lockfile
  under it. `khora task` passes either on to the commands a task runs.

- With `KHORA_LOCKED` set, `khora update`, `khora approve` and `khora install`
  with a name or URL fail before they change anything. `update` and `approve`
  wrote the lockfile, and `install` edited `khora.toml` and then failed.

- `khora run . -- --locked` gives `--locked` to the program and does not lock
  the build. `--locked` was looked for in the whole command line.

- A command that fails no longer rewrites a format 1 `khora.lock` as format 2
  when the dependencies have not changed. Trying a newer toolchain on a 0.4.0
  project locked 0.4.0 out of it at the first failing `khora check`. The
  lockfile is upgraded by the first `check`, `build`, `run`, `test`, `bench`,
  `install`, `update` or `approve` that succeeds, and not by `tree`, `why`,
  `graph`, `sbom` or `publish`.

- `khora approve` of one dependency, in a project whose lockfile records no
  dependency's reach yet, records the others too and prints them. The next build
  took their missing records for deleted ones and refused them.

- Offline, with a lockfile whose packages are not in the store, the error names
  the missing package. It advised keeping the lockfile.

- **`khora install <url> --version <older>` said it had installed the older
  release and went on building the newer one**, because the version in
  `khora.lock` was kept as a floor. The lockfile moves to the version asked
  for. Where another package needs a later one, the command fails and names it.

- A requirement lowered by hand in `khora.toml` still keeps the locked version,
  as documented, and every build now says so and gives the command that moves
  it.

- **A failed `khora update` or `khora install` left the new requirement in
  `khora.toml`**, so a project that had built did not. Both files are put back
  when the result cannot be resolved. An update refused because a dependency
  reaches more keeps the new version, for `khora approve`, and says that it
  does.

- `khora update --path` and `khora install --path` with a path that does not
  exist changed the project in the working directory, and outside one `update`
  went on to the toolchain's updater. It is an error.

- On a release candidate, `khora install <name>` says that the package release
  it took may have been made for the stable version before, and gives the
  `--rev` command for a package from Khora's own repository.

- **`rev = "main"` could lock the branch `a/main`** when a repository had both,
  without a word. A `rev` is a whole name now: a tag, a branch, `HEAD`, or a ref
  written out (`refs/heads/main`). A lockfile keeps the commit it holds, and
  `khora update` moves it.

- `rev = "<tag>"` recorded the id of an annotated tag in `khora.lock` rather
  than the commit it names. A lockfile that holds one keeps working, and
  `khora update` records the commit.

- Fetching a package with `GIT_DIR` set, as git sets it for some hooks, worked
  on that repository instead of on the copy.

- **`khora publish` checked the working tree and tagged the commit.** A source
  file git ignores was in the one and not in the other, so every check said ok
  and no dependent compiled. The checks run on a copy of the commit, and the
  tests inside it. They also check a program that depends on the package,
  resolved without its `khora.lock` and compiled without its `src/bin`, which
  catches a requirement lower than what the package uses.

- **`khora publish` released packages nobody could import.** A `module` line
  outside the package's name, left behind by a rename, is refused, and
  `khora check` warns about it in a package with `publish = true`.

- **`khora publish` let some breaking changes out as a patch**: a type in a
  signature swapped for one of the same name from another module; a trait
  function that lost its default body; a removed `impl` with nothing in it, or
  in a file that declares neither its trait nor its type; a capability added to
  a private `row` that a public function is written `with`; a change in a
  module outside `src`, in a file whose name is not ASCII, or in only one
  platform's file (`socket_windows.kh`); and a dependency moved to another
  line, such as from `"1.1"` to `"2.0"`, which a program still using the old
  line cannot build beside.

- **`khora publish` asked for a new major version when nothing broke**: for any
  new public variant type, trait or effect, for a renamed import, for an `impl`
  moved to another file, for `unstable` taken off an item, and for changes to
  programs in `src/bin`.

- `khora publish` could never release a package again after a release that this
  toolchain cannot parse. A release that starts a new line now can.

- `khora publish` called a version published when an interrupted run had left
  its tag in the repository and not on `origin`. It says to delete the tag.

- `khora publish` accepted 0.0.3 after 0.0.5.

- `khora new` made packages that could not compile, from names such as `match`
  and `9lives`. It asks the manifest's own rule about a name.

- **`khora graph` left out dependencies of dependencies**, `--dot` included. A
  `--path` with no package in it exited 0.

- `khora why` at a workspace root said that nothing depends on anything. It
  answers for every member. In a member, it no longer lists reasons that belong
  to another member.

- **`khora doc` wrote two modules to one page and kept the second.**
  `one::util` and `two::util` were both `util.md`, and `p` and `p::p` both
  `p.md`. Two modules whose pages differ only in case are `Util.md` and
  `util-2.md`, since Windows and macOS hold one of `Util.md` and `util.md`.

- `khora doc` deleted a file outside its directory if the `.khora-doc` record
  there named one.

- `khora std search`, and the same search in `khora mcp`, cut a signature off
  at the `{` of its `with` row, losing the row and the `raises`, and listed
  private methods.

- `khora run some/package --cwd some/package`, the use its help describes, did
  not find the program it had built.

- `khora task build` at a workspace root stopped at the first library. It
  builds the programs and names the libraries it passes over.

- `khora build --out` naming an existing directory is refused before compiling.
  It showed the linker's error and left an object file behind.

- `khora sbom` names the release candidate that wrote the document, where it
  said `0.5.0` for `0.5.0-rc.2`.

## 0.5.0-rc.2 — 2026-12-20

0.5.0-rc.1 was tagged and never released: its release build failed two
checks that run only when packaging. Everything below is in rc.2.

Coming from 0.4.0, read the Breaking entries first; most of them stop a
program compiling and say what to write instead. In short:

**Networking.** `listen_on` and `Router::listen`, `listen_quietly`,
`listen_tls` and `bound` take the address to bind before the port.
`listen_on` and `connect_to` raise `SocketError` rather than answering a
negative handle. A raw socket or TLS connect, such as a `postgres`
connection, is held to `[permissions] network` **whenever the manifest has
that list**, with or without `default = "deny"`: a list that names only HTTP
hosts, or a service's own port, refuses the database until it is added.
Under `default = "deny"`, listening needs a `[permissions] listen` grant as
well. `Router::bound` needs a `scope`. Every
`HttpClient` call has a thirty-second deadline unless it sets its own, and
`CallError` and `TlsError` have new cases a `match` without `_` must name.

**Capabilities.** Only the package being built may make a real capability;
a dependency takes one through its signature, which is why `Log::json` and
the `postgres` connection and pool functions ask for a clock, randomness or
a nonce source. A capability the manifest grants nothing of, a constant whose
value needs a capability, and a `with` binding that needs a capability the
same `with` binds after it are refused by `khora check`. Under
`default = "deny"`, an `extern fn` needs an `extern` grant.

**Errors and fibers.** `attempt`, and a `catch` binding over more than one
error type, give a `Raised<'er>`. `Fiber::wait` raises the error of a child
that failed. A nursery starts a child with `nursery.spawn(..)`, a bounded
one runs at most its limit, and a failing child cancels its siblings at
once. A `raise` in a `catch` arm must be declared.

**The language and the toolchain.** Prefix `-` stops the program on
overflow, as `+` does. A `match` on literals of any number type or `Char`
must be exhaustive. `[permissions.fs]` grants follow symbolic links. A
`Router` answers 500 for a trapping handler instead of ending the process.
`khora update` updates a project's dependencies, and the toolchain's update
is `khora toolchain update`; `khora.lock` is format 2, which 0.4.0 cannot
read; `khora test` runs only the package's own tests. A text-keyed `Map`
reports its entries in a different order on every run.

Silent wrong answers fixed, listed under Breaking as well as Fixed: `-x` on
a type's minimum; the block form of a named `with` ignoring the entries
written beside it; `Fiber::wait` dropping a child's error; a git
dependency whose edited `rev` built the old commit; a nursery whose other
children finished their work after one failed; `Entry::show(e)` calling
another module's impl; a false guard running the next arm's body; and
`Float::of_string`'s rounding.

### Breaking

- A real capability whose kind the manifest grants nothing is an error in
  `khora check`, every build and the editor, at the line that makes it:
  `FsRead::real()` with no
  `[permissions.fs] read` grant, `FsWrite::real()` with no `write` grant,
  `HttpClient::real()` (and `within`, `bounded`, `bounded_within`) with no
  `network` grant, and `Process::real()` with no `process` grant, where no
  grant means `default = "deny"` with the key left out or the key written
  empty. The error names the manifest's line and the grant to add. Such a
  program checked and built, and every use of the capability raised a
  denial when it ran. **A program that caught that denial and fell back
  (`read_text(path)! catch { IoError::Denied(_) => .. }`) ran, always
  taking the fallback, and is refused as well**: remove the capability it
  cannot use, or grant the kind. One entry of the kind is enough to build,
  and the run-time check on it is unchanged; a manifest with no
  `[permissions]` table refuses nothing; `Env::real()` is not refused, since
  `arguments` needs no grant; `listen_on`, `Router::listen` and the raw
  sockets are not refused at check, and each call outside the grant is
  refused when it runs; a plugin built or checked as a plugin (`--plugin`,
  `KHORA_TARGET=plugin`) is refused nothing by its own manifest. Test blocks
  are included, and each package answers to its own manifest, in a
  workspace and in `khora check a b`.

- A constant whose value needs a capability is refused wherever it is
  mentioned. Mentioned inside a function whose own `with` clause has that
  capability, such a constant built, made from whatever the caller
  supplied, so one constant could be a different value at each call. Make
  it a function with the `with` clause, or bind the value inside the
  `with`. Mentioned anywhere else, it never built.

- `with Ctx { label: value } { .. }` installs the written `label`, where it
  installed the context's and ignored the written one without a diagnostic.
  A program that relied on the block form to run the context's handler runs
  the one written beside it (see Fixed).

- A `with` binding whose value needs a capability the same `with` binds
  after it is refused by `khora check` and `khora build` wherever it is
  written. The build refused it only in code a program reached, so a
  function nobody called could hold
  `with { log: make_log(), ticks: tk }` and still build; write the
  capability first: `with { ticks: tk, log: make_log() }`.

- An `extern fn` whose name starts `khora_` names the runtime's own C
  symbol, and outside the standard library only four may be declared, each
  with the runtime's signature: `extern fn khora_live_count() -> Int;`,
  `extern fn khora_alloc_count() -> Int;`,
  `extern fn khora_monotonic_millis() -> Int;` and the foreign-job runner
  `extern fn khora_blocking_foreign_in(pool: Ptr, pool_len: Int, threads:
  Int, abandon: Int, job: Ptr) -> Int;`. Any other `extern fn khora_*`
  is an error naming the four; one of them with another signature is an
  error showing the runtime's; a `pub extern fn` exported under the prefix is
  an error. A declaration at another signature compiled and called the
  runtime's function with arguments it does not read.

- In a module whose `Show`, `Eq`, `Ord` or `Hash` is a trait of its own,
  declared there or imported from another module, `std::core`'s impls of
  that trait on the builtin types (`impl Show for Int`, ...) do not answer
  for the module's trait. A `${..}` hole over anything but a `String`, a
  comparison (`==`, `!=`, `<`, `>`, `<=`, `>=`) on anything but a number,
  `Bool` or `String`, and a call whose signature requires `std::core`'s
  trait of that name (a `Map` key's `Hash`, a library's `A: Show`) call the
  module's trait instead, and are errors in two cases: the value's type
  also implements `std::core`'s trait, or implements neither, so the
  program could mean either (`"${1}"` in a module with its own `Show`); or
  the module's trait declares the method differently from `std::core`'s
  (`show(self) -> String`, `eq(self, other: Self) -> Bool`,
  `cmp(self, other: Self) -> Ordering`, `hash(self) -> Int`). The second
  holds whether or not `std` is compiled. `std::core`'s impls had answered
  for the module's trait, so `"${1}"` checked; a module whose trait had
  another method shape was refused with one error per `std` impl.

- A generic type imported under an alias, beside another type of the same
  declared name (`import zz::{Pair as ZPair}` with `import aa::{Pair}`, or
  `std::core`'s `Pair`), has its fields and record literals read at its own
  type parameters and checked against its own fields. They were read at
  the namesake's: `ZPair<String, Int>`'s `first` checked as a `String` and
  was an `Int`, and the program crashed or failed to build; with the
  parameters in the same order, a literal of the aliased type was checked
  against the namesake's fields, so a type whose fields are private to its
  module could be built outside it. Such a literal is refused.

- `std::net::socket::listen_on` takes the address to bind before the port:
  `listen_on("0.0.0.0", 8080)` for what `listen_on(8080)` did, `"127.0.0.1"`
  or `"localhost"` for loopback only, `"::"` for every interface of both
  families, or one interface's address; an IPv6 address goes without
  brackets. `Router::listen`, `Router::listen_quietly`, `Router::listen_tls`
  and `Router::bound` take the same `address` before `port`. Nothing is
  looked up: a name other than `localhost`, or an address written any way
  but exactly, binds nothing. `HttpError::BindFailed` carries the
  `<address>:<port>` that failed, as a `String`, rather than the port.

- Listening needs a grant under `default = "deny"`. `listen_on` checks
  `[permissions] listen` before it makes a socket and raises
  `SocketError::Denied` naming the address as bound -- `0.0.0.0:8080`,
  `127.0.0.1:8080`, `[::1]:8080` -- for one the manifest does not grant, so
  `Router::listen`, `listen_quietly`, `listen_tls` and `bound`, which bind
  through it, raise `HttpError::Denied` for one. A `deny` program that
  listened bound any port it asked for; it is refused unless `listen` grants
  that address and port (the entries are under Added). `network` grants
  nothing to listen on: a manifest that wrote its own port under `network`
  moves it to `listen`, as `listen = ["8080"]` for every interface. With no
  table, or `default = "allow"`, any address and port may be bound. The
  shipped examples that read their port from `PORT` -- `link_shortener`,
  `ledger_service` and the TechEmpower peer -- grant `listen =
  ["1024-65535"]`, every port an unprivileged process can bind, and print
  `port <p> is not in [permissions] listen in khora.toml` and exit 1 for a
  port outside it; `risk_analyzer` grants its one port, `47821`.

- `listen_on` is `(address: String, port: Int) -> Int raises SocketError`.
  A caller writes `listen_on(address, port)!` in a function that
  `raises SocketError`, or catches it:
  `listen_on(address, port)! catch { _ => invalid_handle() }` keeps a
  caller's existing check for a negative handle working unchanged, though it
  also hides the refusal. A port the operating system will not bind is
  still answered with `invalid_handle()`, and so is a port outside 0 to
  65535, which bound a different port (`70000` bound 4464). A function value
  of `listen_on`'s type is `(String, Int) -> Int raises SocketError`. A
  `match` over `HttpError` without a `_` arm has to add `Denied`;
  `Router::listen` and its siblings need no change at the call for the
  refusal, since they already raised `HttpError`.

- Building Khora from source takes Rust 1.97 or later, for the plugin host's
  sandbox (wasmtime 51); 0.4.0 stated 1.85. Installed toolchains and
  programs built with them are unaffected.

- Only the package being built may make a real capability. In a package that
  is a dependency of the build, naming `Clock::real`, `SecureRandom::real`,
  `Random::real`, `Env::real`, `FsRead::real`, `FsWrite::real`,
  `Process::real`, or `HttpClient::real`, `within`, `bounded` or
  `bounded_within` is an error at `khora check` and every command that
  compiles, naming the capability and the `with` row to take instead. A
  dependency takes the capability through its signature. Any module of the
  package being built may make one, and so may a dependency's own tests, which
  run only when that package is the one being tested. Which files are a
  dependency's is the package resolver's answer, not the `module` line: a
  dependency named `std`, or named like the package that depends on it, is
  still a dependency. Only code inside a `test` block is exempt: a helper
  function the tests call is checked like any other function. The advice
  names `nonces` as `SecureRandom`'s label, since `random` is `Random`'s.
  `Random::seeded`, `Log::plain`, `Log::json_using`, `Log::none`, the
  `Tracer` constructors and `Scope::root` are open to every package.

- `Log::json(minimum)` requires `with { clock: Clock }` and stamps each line
  from that clock; it read `Clock::real()` itself. Build it where a clock is
  in scope, for instance after `clock` in the same row:
  `with { log: Log::json(Severity::Info) }` becomes
  `with { clock: Clock::real(), log: Log::json(Severity::Info) }`.
  `Log::json_using(minimum, clock)` is unchanged.

- `std::process::shell` and `std::permissions::separator`, the per-target
  halves of `std::process` and `std::permissions`, may be named only inside
  `std`. Importing either, or a qualified path into it, is an error in every
  package, the one being built included, naming the module to use instead
  (`std::process` with a `Process` capability).

- `postgres`: the functions that open a connection take its SCRAM nonce
  source from the caller, and the pool takes its clock and jitter the same
  way; they made their own. `conn::open`, `open_within`, `open_tls`,
  `dial_tls`, `db::serve`, `serve_tls` and `connect`, which had no row,
  require `with { nonces: SecureRandom }`. `pool::open`, `open_with` and
  `open_tls`, which had no row, require
  `with { clock: Clock, random: Random, nonces: SecureRandom }`, which the
  pool's fibers keep for the pool's life, and `pool::close` requires
  `with { clock: Clock }`. Before:

  ```khora
  let pool = open(crew, settings, 4);
  ```

  After:

  ```khora
  with { clock: Clock::real(), random: Random::real(), nonces: SecureRandom::real() } {
    let pool = open(crew, settings, 4);
    serve(pool)
  }
  ```

  The `ledger_service` example and the TechEmpower peer do this in `main`.

- `Router` contains each request. A trap in a handler -- an overflow, an
  index out of range, a division by zero, a `todo()` -- answers
  `500 Internal Server Error` and the server goes on serving the requests
  beside it and after it. A trap ended the process with status 134, taking
  every request in flight with it. The trap is printed to stderr with
  the fiber and `(contained; the fiber continues)`. Past the trap budget
  (1,000 contained traps in 60 seconds, `KHORA_TRAP_BUDGET`) the next trap
  still ends the process with 134. A service that wants a trap to end it,
  so a supervisor restarts it on the first bug, writes
  `Router::new() |> Router::uncontained`. `Router` gained a `contained`
  field; code that builds a `Router` record literally rather than through
  `Router::new()` adds `contained: true`.

- Prefix `-` on an integer stops the program when the answer does not fit,
  as `+`, `-` and `*` do: `-x` on a signed type's minimum (`Int::MIN`,
  `-128` as an `I8`, and so on) stops with "Int negation overflowed", the
  way `x * -1` on the same `x` stops, and `-x` on an unsigned value stops
  for anything but zero. Each answered a wrong number silently: the minimum
  itself, and `256 - x` for a `U8`. A negated literal is one number, not a
  negation, and does not stop. The check costs a branch per negation, as
  `+` does: in a release-built loop of `wrapping_add(acc, -x)` over an
  `Array<Int>`, 4 more instructions and about 10% more cycles per element.

- Every `const` is checked at its declaration, whether or not anything
  names it, for what holds wherever it is named: `const A = UNDEFINED_NAME;`
  passed `khora check` when nothing named `A`, and is an error at the
  initializer. So is an annotation the initializer does not fit
  (`const A: Int = "s";`), and a cycle between constants. Everything else
  -- a type error, a capability a closure names, which record type a
  literal is, a `return` -- is decided where the constant is named, as it
  was, because the use may be what makes it right: `const A = 1 + true;`
  named nowhere is not an error.

- Under `default = "deny"`, a manifest with no `[permissions] extern` key
  allows `extern fn` in `std` alone, as every other key left out of a `deny`
  table grants nothing. The root package's own `extern fn` compiled and ran
  there; `khora check` and `khora build` refuse it, give the declaration's
  `file:line:column`, and print the `extern = ["<package>"]` line to add. A
  dependency that declares `extern fn` is refused the same way. With no
  table, or `default = "allow"`, every package may declare one, as before.
  Every file the build can compile is scanned: the package's own tree, each
  program in its `src/bin`, and a file named on the command line. A
  dependency's `src/bin` programs are not part of the build and are not
  scanned.

- `khora test` runs the package's own `test` blocks and no dependency's;
  `khora bench` times its own `bench` blocks. A path dependency's tests ran
  in every dependent's suite, compiled under the dependent's
  `[permissions]`, so the same library test passed in one package and failed
  or hung in another. Run them with `khora test` in the dependency. A
  package whose only tests were a dependency's reports `no tests`. A file
  is a dependency's when the dependency's sources include it, wherever it
  sits and however it is linked; a file named on the command line is always
  tested.

- `[permissions.fs]` is checked against where a path leads once its symbolic
  links are followed, as well as against the path as written. A link inside a
  granted tree that leads out of it -- to a file, to a parent directory,
  through a chain of links or through a linked directory -- is
  `IoError::Denied` for every `FsRead` and `FsWrite` operation, both paths of
  a `rename` included. It was followed. `remove`, `rename`, `create_dir` and
  `remove_dir` act on the last name itself, so removing or renaming a link
  inside the tree is allowed wherever it points, and so is removing or
  renaming a link that a grant with no glob names. A grant naming a linked
  directory grants the tree it leads to. Under the default bare `**` nothing
  is followed and nothing changes.

- Under a `[permissions.fs]` grant narrower than `**`, a dangling link inside
  the grant that points at a missing directory outside it is
  `IoError::Denied`; it was `NotFound`. The answer is about where the link
  leads, which is outside the grant whether or not anything is there yet, and
  a write through it would land outside.

- A `[permissions.fs]` path or grant with a trailing `/` names the same entry
  as one without: `data/` is `data`. Under `data/**`, which covers what is
  inside `data` and not `data` itself, `read_dir("data/")` is
  `IoError::Denied` as `read_dir("data")` is; it was listed. Under a grant of
  `data`, both are listed.

- Only `**` as written is the whole file system. `./**` meant the same, so a
  manifest saying "this directory" in the `./data/**` spelling granted every
  file on the machine, `..` and absolute paths included. `./**` is the
  working directory's tree, followed and refused a `..` like any other
  narrowed grant.

- Under a `[permissions.fs]` grant narrower than `**`, a relative grant is a
  tree under the working directory. `**/*.txt` covered an absolute path
  ending in `.txt` anywhere on the disk; it covers `.txt` files below the
  working directory. A grant meant for an absolute location names it:
  `/srv/data/**`.

- Under a `[permissions.fs]` grant narrower than `**`, a path inside the
  grant whose links cannot be followed -- a link loop, a directory the
  program may not search -- is `IoError::Failed`, the answer it has with no
  table. `IoError::Denied` is the manifest's refusal and nothing else's.
  `FsRead::exists` and `FsRead::is_dir` answer `false` for such a path, which
  is what their `false` means: the operating system would not open it.

- Off Windows, `\` in a `[permissions.fs]` grant or path is part of a file
  name, not a separator. `granted\evil/f.txt` names a directory beside
  `granted`, and `granted/**` covered it. On Windows `\` and `/` are both
  separators, as before. `std::fs::parent`, `file_name`, `stem`,
  `extension` and `join` read a path the same way: off Windows
  `parent("a\\b")` is `None`, not `Some("a")`, and `file_name("a\\b")` is
  the whole name.

- A `[permissions] network` entry ending in `:` with no port after it --
  `example.com:`, `[::1]:` -- is refused when the manifest loads, with the
  spellings that mean something: `example.com` or `example.com:*` for every
  port, `example.com:<port>` for one. `std` read the empty port as every port
  and the compiler as none.

- `std::net::socket::connect_to` and `connect_by`, and `std::net::tls::connect`
  and `connect_by`, refuse a host with a `[` or `]` in it unless it is exactly
  `[address]`, before anything is looked up: `SocketError::Denied` and
  `TlsError::Denied`.

- `std::net::socket::connect_to` raises `SocketError` and answers only a
  connected socket. It answered an `Int`, with `-1` for every failure.
  `SocketError` has three cases: `Denied(host)` for a host
  `[permissions] network` does not grant, raised before anything is looked
  up or dialed; `Unreachable(host)`; and `TimedOut(host)`, which only
  `connect_by` raises, when its deadline ended the connect. `host` is
  `name:port`, with an IPv6 address in brackets. A caller writes
  `connect_to(host, port)!` in a function that `raises SocketError`, or
  catches it with `catch` or `attempt`; a caller that tested the handle
  against `invalid_handle()` drops the test. `connect_to` dialed any host.
  `postgres` reports a refusal as a lasting `PgError::Unreachable` naming
  the host as a grant spells it.

- `std::net::tls::TlsError` has a case `Denied(host)`, raised by
  `tls::connect` and `tls::connect_by` for a host `[permissions] network`
  does not grant, with `host` as `name:port`. They dialed any host. A `match`
  over `TlsError` without a `_` arm has to add it.

- A `postgres` connection to a host that is not a loopback address asks for
  TLS and verifies the server's certificate and host name, through
  `conn::open`, `conn::open_within`, `pool::open`, `pool::open_with` and
  `db::serve`. Loopback is `localhost`, an IPv4 address written as four
  decimal octets starting `127`, or `::1` in any spelling; the host is
  parsed, so a name such as `127.0.0.1.nip.io` gets TLS. A remote server
  that does not offer TLS, or whose certificate is not signed by an
  authority the machine trusts, refuses to connect. To keep plain TCP to
  such a host, pass `Tls::Off` to `open_tls`; to trust a private authority,
  pass `Tls::Verify(pem)`. `postgres::db::connect` takes a `Tls` before the
  handshake bound and answers a `conn::Failed`, which says whether a retry
  could change the failure.

- `Router::bound` requires `with { scope: Scope }` and registers the
  listener's close with it, so the port is free once that scope ends,
  however it ends. It handed back a bare socket, and a caller canceled
  before registering one kept the port bound for the life of the process.
  A caller inside `scoped(..)` or a function that already has a `scope`
  changes nothing; one that closed the socket itself drops its close.

- A `String` hashes under a key the program draws from the operating system
  once per run, so `Hash::hash` of a string differs from one run to the next
  and a `Map` keyed by text reports its entries in a different order on every
  run. A set of strings chosen to collide in one bucket, which made a `Map`
  built from a client's JSON object or headers take time in the square of its
  size, is a set of ordinary keys. `Map` has never promised an order; a program
  that printed or compared a text-keyed map's `entries`, `keys`, `values` or
  `show` relied on one, and sorts them or uses `Dict`. `Int` keys are still
  bucketed by a fixed function. On WebAssembly the key is the same in every
  run, so text keys there are not protected; a wasm program building a map
  from a client's keys uses `Dict`. `Raw::of_map` -- how a query string, path
  parameters and headers reach a schema -- sorts by key, so a closed schema's
  "is not expected" rejections and `Raw::json_text` come out in the same order
  every run.

- `CallError` has a case `TimedOut(Int)`: an HTTP call's deadline passed,
  in milliseconds. A `match` over `CallError` without a `_` arm has to add
  it. Every `HttpClient::real()` and `HttpClient::bounded(..)` call is given
  `default_call_deadline()`, thirty seconds, from the lookup to the last byte
  of the answer; a call that takes longer is `TimedOut(30000)` and its
  connection is closed. See Changed. The case shows what ran out and what
  sets it: ``CallError::TimedOut(200): no answer within 200 ms. That is the
  call's deadline, or, for a client with no deadline
  (`HttpClient::within(0)`), the limit on silence between reads;
  `HttpClient::within(ms)` or `HttpClient::bounded_within(limit, ms)` sets
  the deadline``. At 30000 it adds that 30000 ms is the default deadline
  `HttpClient::real()` and `HttpClient::bounded` give, and what
  `default_answer_timeout` returns.

- `std::net::tls::TlsError` has a case `TimedOut`, raised by
  `tls::connect_by` when its deadline ended the connect or the handshake. A
  `match` over `TlsError` without a `_` arm has to add it.

- A failure in a nursery child cancels its siblings at the moment the child
  fails, and every failure does. The nursery noticed a failure only when it
  reached that child's handle, oldest first, so a failing child spawned after
  a long-running one let it run to completion: a child failing at 10 ms
  beside a 250 ms sibling took 250 ms and the sibling finished its work. It
  takes 10 ms, and the sibling is canceled and runs its finalizers. A child
  spawned after one failure is canceled by the next. A program whose
  siblings finished their work in spite of a child's failure has them
  canceled.

- `khora: a fiber ended with an error nobody was waiting for` is printed when
  a failed fiber's last handle is let go of without anything having taken the
  error, not when the fiber fails. A failure the program joins with
  `Fiber::join` or `Fiber::outcome` prints nothing, and neither does a nursery
  child whose failure the nursery raises as `ChildFailed`; both printed the
  line. A failure nobody takes is still printed once, and its position marks
  when the handle went: a handle held until `main` returns reports after
  `main`'s last line, and one held by a loop that never ends reports only when
  the loop is stopped. A supervisor that has to notice a failed worker while
  it runs asks `Fiber::finished`. A nursery child that failed when no
  `ChildFailed` was raised for it -- the nursery's body raised something
  else first, or the fiber running the nursery was canceled while it waited
  for its children -- is reported with the same line as the nursery ends.

- `packages/postgres`: `postgres::scram` does not export `sha256`, `hmac`,
  `pbkdf2`, `digest_length`, `encode64` or `decode64`; use `std::crypto`. A
  SCRAM salt from the server that is not base64 (whitespace, a character
  outside the alphabet, wrong padding) is refused as `ScramError::Malformed`
  rather than decoded leniently and refused later as a wrong password. A salt
  whose last character has non-zero unused bits is accepted, as libpq accepts
  it.

- The runtime's `khora_hash_sha256`, `khora_hash_hmac_sha256`,
  `khora_hash_pbkdf2_sha256` and `khora_hash_sha256_length` are removed. Code
  that declared them as `extern fn` uses `std::crypto` instead.

- A nursery starts a child with `nursery.spawn(fn () => ..)`, and
  `nursery.adopt(Fiber::spawn(..))` is removed; `Fibers::adopt(crew,
  Fiber::spawn(..))` is `Fibers::spawn(crew, ..)`. The nursery admits the child
  before it starts, so `bounded_nursery(n)` runs at most `n` children at once:
  code that wrote `bounded_nursery(63, ..)` for a pool of 64 can write 64. The
  body is checked as `Fiber::spawn`'s is, so it must be a lambda written at the
  call or a named function. Keep the handle from `Fiber::spawn` when you want
  the child's answer.

- `std::net::http`'s `Router` serves at most 256 connections at once, as
  documented. It served 257, because `bounded_nursery(256, ..)` around its
  accept loops let one child past the limit; a server sized against the
  observed peak of 257 gets 256.

- `bounded_nursery` and `Fibers::bounded` need a limit of at least 1. An
  integer literal below 1 is a compile error, and a limit computed at run time
  that comes out below 1 stops the program at status 134 with a message naming
  the value, before the body runs. A limit of 0 meant no limit; use `nursery`
  for that.

- `Handoff::send` refuses a value that holds a `Region`, a `Scope` or a `Db`,
  at compile time, as `Channel::send` does. It compiled and then stopped the
  program at status 134 when the receiver let the value go. The refusal
  covers the value's type, what a closure written in the sending function
  captured (also through `let` renamings), and the type a generic function's
  caller chose, through any number of generic calls. A send the compiler
  cannot see into -- a closure that arrived as a parameter, a send behind a
  trait method, a type reached through an associated type such as
  `I::Item`, a closure written inside a generic body that captures its type
  parameter -- answers `false` when the value reaches a region, and
  releases it on the sending fiber, so a region is never received.

- A `raise` in a `catch` arm leaves that `catch`: the function it is in
  must declare what it raises. `f()! catch { e => raise e }` in a function
  whose `raises` does not name `f`'s error is a compile error naming the
  type; it compiled, and the error stopped the program at status 134 when
  it reached a caller's `catch`. Inside another `catch`'s operand, the
  outer `catch` handles it.

- A function that calls something raising a rigid `'er` must say it raises
  `'er`, also when the call is inside a closure that calls another
  function with an open error row; the error says to add `+ 'er` to the
  function's `raises`. It compiled, and an error of the caller's choosing
  stopped the program at status 134. Only the closure making both calls
  carries `'er`: closures it calls keep their own rows. One closure that
  raises through two different rigid rows (`'e1` and `'e2`) is refused.

- A `catch` arm that binds the failure (`e => ..`) is a `Raised` over
  everything that can reach it whenever that is more than one type: two
  named types, a rigid `'er`, or a raise typed later in the function -- a
  closure's `raise e` whose `e` is typed by a call after the `catch`. 0.4.0
  refused such an arm over two named types; it compiled the other two and
  read the error at one type, ending in a segmentation fault or `Illegal
  instruction`. `match` over such a binding with an error
  type's constructors is a type error; write `(raise e) catch { .. }`. A
  binding over exactly one type is that type.

- `attempt` returns `Result<A, Raised<'er>>` for a body raising any row,
  one type or several. Code that matched the error directly --
  `Result::Err(IoError::NotFound(p))` -- takes it out first:
  `Result::Err(f) => match Raised::only(f) { IoError::NotFound(p) => .. }`.
  `retry_while` and `retry_counting` hand their predicate a `Raised<'er>`,
  and `Tried` holds one.

- An arm after a `catch`'s unguarded `_` or binding arm is refused as
  unreachable, and a guarded `_` or binding arm with no unguarded one after
  it is refused. `_ => .., e if c => ..` compiled and ended in a
  segmentation fault. A guarded `_` or binding arm followed by an unguarded
  one (`e if c => .., _ => ..`) hands what its guard turns away to the arms
  after it. A constructor arm written below a guarded `_` or binding arm is
  refused, since constructor arms are tried first.

- `khora check` refuses what `khora build` refuses in these cases, at the
  declaration, use or import in the program's own files:
  - an `extern fn` naming a C symbol another declaration in the program,
    `std`'s included, names with a different signature. The message names
    the other declaration's module and signature. A C symbol has no module,
    so `extern fn close(fd: Int) -> Int` and `std::net::socket`'s
    `extern fn close(handle: I32) -> I32` are one function; the build
    generated calls against whichever it read first and produced invalid
    LLVM IR, reported as a compiler bug. Declarations in files no single
    target builds together, such as `sys_linux.kh` and `sys_windows.kh`,
    may differ;
  - two dependencies declaring one C symbol with different signatures,
    reported at the program's `import` of the second and naming both
    packages. Programs that built with such a pair stop building;
  - a `pub extern fn` defining a symbol any other declaration names;
  - an `extern fn` import that can raise, or whose signature has a `String`,
    a closure, a type parameter or another type that cannot cross the C ABI,
    whether or not anything calls it. Programs that declared such an import
    without calling it stop building;
  - a call to a function or `impl` method declared without a body and
    without `extern`, where the build compiles the call: not inside a
    generic function nothing instantiates. A bodiless `print`, `assert`,
    `assert_that` or `attempt` is lowered by the compiler only for the
    arguments it can show or run (`print` of an `Int`, `Float`, `Bool` or
    `String`; `attempt` of a function), and is refused otherwise;
  - in `src/main.kh` or `src/bin/`, a `main` returning something other than
    `Int` or `()`, or a `main` with no body. A `main` in a library module
    is an ordinary function;
  - a closure whose parameter or result type nothing decides, such as
    `let f = fn x => x;` with `f` unused. When the closure is an argument to
    a call that is already an error, only that error is reported.

- `Fiber::wait` raises the error of a child that failed, as `Fiber::join`
  does: `Fiber::wait(f)!` passes it on, and a `catch` around the wait takes
  the arm that names it. The error was dropped: the `catch` arm never ran,
  the program went on past the wait as if the child had succeeded, and the
  failure surfaced only as `khora: a fiber ended with an error nobody was
  waiting for` when the handle was let go of. A program that waits on a
  child that can fail stops at the wait with the child's error, or runs its
  `catch`. A failure `wait` hands back is not reported on standard error. A
  child that answered or was canceled raises nothing. A child that failed
  *before* a `Fiber::cancel` reached it was not canceled -- `Fiber::canceled`
  answers `false` for it -- so `Fiber::cancel(f); Fiber::wait(f)!` raises
  its error and the code after the wait does not run; it went on. Write
  `Fiber::wait(f)! catch { _ => () }` to go on regardless; `Fiber::outcome`
  raises the failure as well. Leaving at the wait releases the handles the
  function still holds, and releasing one waits for its fiber: a `main` that
  waits on a failed worker with a bare `!` while it holds a listener it
  meant to detach afterwards waits for that listener for ever. Catch the
  error at the wait, or detach the listener first.

- A `match` on a `U8`, `U16`, `U32`, `U64`, `I8`, `I16`, `I32`, `Char` or
  `Float` whose arms are literals and no `_` or binding is refused as not
  exhaustive, as one on an `Int` or a `String` is. On a `Char` or a `Float`
  it built, and a value no arm named stopped the program with an illegal
  instruction; on the integer types it failed to build with "not valid LLVM
  IR". A second arm with the same value as an earlier one, in any spelling
  (`255` and `0xFF`, `1.5` and `1.50`), is refused as unreachable on these
  types too.

- `[workspace.policy] process` caps which members may grant `process`, as
  the policy's other keys cap theirs. A member that grants
  `[permissions] process` without being named there is refused when its
  manifest loads.

- A git dependency whose `rev` was edited in `khora.toml` kept building the
  commit `khora.lock` had pinned for the old `rev`, and the build reported no
  change: `rev = "v0.1.0"` changed to `"v0.2.0"` built v0.1.0. The lockfile
  records the `rev` each pin answers, beside the commit, and a different
  `rev` is resolved again; `--locked` refuses it. An entry written without a
  `rev` keeps its commit while that commit is what the manifest's `rev`
  names, while `rev` names a branch (a branch's pin stays where it was locked,
  as before), and while the repository cannot be asked (offline, moved,
  gone), in which case it builds the stored commit, says so in one line, and
  records no `rev`.

- A dependency named `std` or `khora`, or with a dotted name starting with
  either (`"std.net"`), is refused when the manifest loads, naming the entry.
  A dependency called `std` declared `std.core` itself and replaced the
  standard library, and the build failed with hundreds of errors, none of
  which named the dependency.

- `std::net::http`'s `Response` has a field that is not public, so a
  `Response` cannot be written as a record literal outside `std`; build one
  with `Response::text`, `json`, `of` or `streamed`. `Router` has a
  `connections` field, so a `Router` written as a record literal needs it.

- `Connection::reply` answers a negative number when the connection cannot
  carry another request: a write failed, or a streamed body ended unfinished
  or was sent to an HTTP/1.0 client, whose body ends at the close. A
  framework calling it reads that answer before reading the next request.

- `khora update` updates a project's dependencies (see Added). The
  toolchain's update is `khora toolchain update` (`--pre` for release
  candidates). `khora update --pre`, and `khora update` outside any project,
  still update the toolchain and print a note naming `khora toolchain
  update`; inside a project, `khora update` with no `--pre` updates its
  dependencies. A project pinned with `[toolchain]` has `khora update` run by
  the pinned toolchain, as a build is, unless that toolchain is older than
  0.5, where `update` updated the toolchain: there `khora update` is refused
  before the pinned toolchain runs, naming `khora toolchain update` and the
  pin to move.

- `version = "..."` on a dependency is a requirement on a `git` dependency,
  resolved against the repository's version tags. It was refused with a
  message about a registry. `version` with no `git` is refused, naming the
  `git` key to add; `version` together with `rev`, `tag` or `path` is
  refused; a requirement that does not parse is refused when the manifest
  loads, naming the key. `package = "..."` in a dependency is refused as not
  yet supported.

- `khora install <url>` with neither `--rev` nor `--version` writes
  `version = "<newest release>"`, the newest `v<version>` tag that is not a
  pre-release, and refuses a repository with no such tag, naming `--rev`.
  It followed `main`, which moves ahead of the compiler. `khora install <url>
  --rev main` writes what it did.

- `khora.lock` is format 2: an entry records the `version` a requirement
  selected. A format-1 lockfile reads, and the next resolution writes it as
  format 2 with every entry and its `reach` kept; `--locked` reads it and
  writes nothing. A toolchain that reads only format 1 refuses a format-2
  lockfile rather than reading it and dropping `version` and `reach`.

- `Entry::show(e)`, a call naming a type and its trait method, calls the
  impl for the `Entry` the file means; written in a module that imports one
  of two types named `Entry`, each with its `Show`, it called whichever the
  compiler read first, so one type printed the other's answer (see Fixed).

- A `match` or `catch` arm whose guard is false tries the next arm's
  pattern; it ran the next arm's body on a value that arm's pattern did not
  match (see Fixed).

- `Float::of_string`, `Json::number` and `std::schema`'s `float()` read a
  number as the double nearest it, so some results differ from 0.4.0's in
  the last place; `Float::to_string` writes very large and very small
  doubles with an exponent (see Fixed).

### Fixed

- A fresh install, a stable `khora toolchain install` and a 0.4.0 user's
  `khora toolchain update` took the first toolchain release GitHub listed.
  GitHub lists releases in the order they were created, so a fix released for
  an older line after a newer release (0.4.1 after 0.5.0) was what they
  installed. The CLI and both installers (`install.sh`, and `install.ps1` on
  Windows) choose the highest-numbered release; release candidates count only
  with `--pre` (`-Pre` on Windows). They read up to 100 releases rather than
  GitHub's default 30. `khora toolchain update` is run by the `khora` the
  installer put on the path, not by the default toolchain, so an installation
  made by an earlier installer still takes the first listed until the
  installer is run again.

- With no default set, `khora toolchain install` made the release it installed
  the default even when that release was older than the toolchain running. On
  a release candidate or a build from source, a plain `khora toolchain install`
  fetches the newest stable release, which is older, so every directory
  without a pin went back a version. An older release is installed and left
  out of the default, and the command prints how to select it.

- `khora toolchain update` never installs an older release than the one you
  have. A toolchain newer than everything published, such as one built from
  source or a candidate asked about stable releases only, was "updated" to the
  newest published release and that was made the default. It now says it is
  newer and leaves everything as it was.

- `[workspace.policy] process = [..]` capped nobody: any member could grant
  itself any program to run while the workspace root said only the listed
  members may. It is enforced (see Breaking).

- A `[permissions]` pattern was written into the program's generated grants
  module with only `"` and `\` escaped, so `${..}` in a pattern was
  interpolated as code inside a `std` module. Every character a string
  literal treats specially is escaped, and a pattern matches only its own
  text.

- A function in a dependency could call `FsRead::real()`, or any other
  capability's constructor, with no `with` row, and read files, take the time
  or draw randomness while its signature said it did nothing; under
  `read = ["**"]` the read succeeded. It is refused at check (see Breaking):
  every capability a dependency holds was handed to it by a caller. **That is
  a rule about capability constructors, and a dependency's signature is still
  not a full account of what it reaches.** Raw sockets and TLS
  (`std::net::socket`, `std::net::tls`) need no row and are limited only by
  `[permissions] network` and `listen`, at run time. `extern fn` needs no row
  either, and under the default `allow` every package may declare one, so a
  dependency can reach anything through one `extern fn`: use
  `default = "deny"`, and list the packages you trust under `extern`, to make
  signatures binding. And `std::net::http`'s `Connection::over` and
  `Connection::holding` read the real clock for each `Date` header, so the
  time of day to the second is not guarded.

- `std::process::shell::run` and `open_pipe` ran a shell from any package with
  no `Process` row and no `[permissions] process` check, under every
  `default`. The module is `std`'s own per-target half of `std::process`, and
  naming it outside `std` is an error (see Breaking).

- Spawning into a full bounded nursery waited for its oldest running child
  to finish, though a younger one had already freed a place, so one
  long-running child held back every spawn past the limit. A server, whose
  connections are a bounded nursery's children, stopped accepting
  connections until its oldest open connection closed: with one connection
  held open and a burst past the limit, none of the requests after the burst
  was answered. Spawning into a full bounded nursery waits until any of its
  running children finishes.

- A module holding several types of one name -- `a::Entry` and `b::Entry`
  imported under aliases, beside an `Entry` of its own -- gives each its own
  trait impls, inherent methods, associated types and method signatures.
  Every use of all but one of them was refused: "`Entry` does not implement
  `Describe`", "`Entry` cannot be the receiver of `#Entry::tag`", or
  "`Entry` already has a method named `tag`", about a type whose module
  implements it; and which uses were refused changed from one run of
  `khora check` to the next.

- A call through an aliased type's name reaches that type's functions:
  `AEntry::describe(e)` and `AEntry::tag(e)` after
  `import a::{Entry as AEntry}`. They were refused as "`AEntry` has no
  constructor or function named `describe`".

- Two traits of one name in different modules may each be implemented for
  one type, `Int` included, and a generic function bounded by either is
  called with that trait's impls and that trait's default methods. The
  second module's `impl Describe for Int` was reported as already
  implemented "in" the first module, and a call to its generic function
  from a module that held the other `Describe` was refused as asking for
  another trait.

- A `pub extern fn` with a body in the package being built -- a plugin's
  entry point, a C export -- needs no `[permissions] extern` entry under
  `default = "deny"`; only a body-less `extern fn`, which binds a foreign
  function, does. Such an export was refused as if it bound the operating
  system, and the way past it, listing the package under `extern`, also let
  the package bind foreign functions. A dependency's `pub extern fn` with a
  body still needs the entry, since it replaces the C library's function of
  that name for the whole program, and the refusal says so.

- `khora check` refuses a `with` binding whose value needs a capability the
  same `with` binds after it, as `khora build` does:
  `with { plugins: PluginHost::real(), reads: FsRead::real() }`, where
  `PluginHost::real` needs `reads`. `check` passed it and the build refused
  it with "`PluginHost::real` needs the capability `reads`, which is not in
  scope", naming neither binding. A `with` makes its bindings in the order
  written, and both commands say so, naming the two bindings and the order
  that works: "`plugins` needs `reads`, which this `with` binds after it ...
  `with { reads: .., plugins: .. }`". The same holds for a named
  `context`'s bindings and for a later label named in an earlier binding's
  value, which was refused as a capability "nothing here provides".

- `with Production { store: test_store } { .. }`, the block form of a named
  context with entries written beside it, installed the context's bindings
  and ignored the written ones: the context's `store` ran in place of the
  override, and a label the context lacks was not installed. It installs
  them as `load_user(id)! with Production { store: test_store }` does: the
  context's bindings first, then the written ones, which replace an entry of
  the same label and add the rest.

- `khora check` refuses a constant whose value needs a capability, as
  `khora build` does: `const STORE = sql_store();`, where `sql_store` needs
  `db`, mentioned inside `with { db: .. } { .. }`. `check` passed it and the
  build refused it with "`sql_store` needs the capability `db`, which is not
  in scope", and the order advice for `with { store: STORE, db: .. }` (bind
  `db` first) did not help. Both say: "... a constant is made outside any
  `with`; make it a function (`fn make() with { db: .. }`) or bind it inside
  the `with`".

- A function value held in a constant, `const LATER = fn () => now();`
  where `now` needs `clock`, called inside `with { clock: .. }`: `check`
  passed it and the build refused it ("`now` needs the capability `clock`,
  which is not in scope"). It builds, and the `with` it is called in
  supplies `clock`.

- A program may declare its own trait named `Show`, `Eq`, `Ord` or `Hash`
  with methods of its own shape. Each of `std::core`'s impls of the trait of
  that name on a builtin type was checked against the program's trait: ten
  to twelve errors, all at the end of a file whose own impls were correct.
  The same happened to an impl of another module's own `Show` that arrived
  with its type in a module that interpolates: it was checked against
  `std::core`'s `Show`, and it is not.

- `khora check` refuses `Array::with_data` on an array whose elements own a
  reference -- a `String`, a boxed record, a record holding a `String` -- as
  `khora build` does, with the build's message. `check` passed such a program
  and the build refused it. A generic function that lends an `Array<A>` is
  refused at the lend for each element type the program instantiates it
  with, and accepted for the rest: `Array<Int>` and a record of numbers
  held inline lend; `Array<String>` does not.

- A connect to a name whose first address dropped packets waited on that
  address until the operating system gave up on it, and an `HttpClient`
  call through it did the same, even when the next address would have
  answered at once: on a network with broken IPv6, every call to a
  dual-stack name waited minutes. A
  connect races the name's addresses (RFC 8305, Happy Eyeballs): IPv6 first,
  the families alternating, the next address dialed 250 ms after the one
  before it or as soon as that one fails, the first to connect winning and
  every other attempt closed. A canceled or timed-out race closes every
  attempt it opened.

- `Router::listen` printed `listening on 0` for port `0`, a port nobody could
  dial. It prints `listening on <address>:<port>` with the port the operating
  system chose.

- Editing a git dependency's `rev` in `khora.toml` built the commit pinned
  for the old `rev` (see Breaking). A changed `rev` is resolved again.

- A dependency named `std` replaced the standard library and failed the build
  with errors that never named it. `std` and `khora` are refused as
  dependency names when the manifest loads (see Breaking).

- `Float::to_string` writes a double outside `0.000001` up to below `1e21`
  with an exponent -- `1e300`, `1e-7`, `5e-324` -- the shortest digits that
  read back, as JavaScript writes them. It answered `"?"` for a double whose
  plain digits passed 32 bytes, such as `1e300` and `5e-324`, so
  `Json::of_float` answered `None` for those finite numbers and a derived
  `Encode` wrote them as `null`. **Observable:** `1e-7` is `1e-7`, not
  `0.0000001`, and `1e21` is `1e21`.

- `Float::of_string` reads a number as the double nearest it, as Go, Rust,
  JavaScript and Python do. It built the value digit by digit in doubles,
  rounding at each step, and was one unit in the last place off for about
  four numbers in five: `1.118` read as `1.1179999999999999`, and `5e-324`
  as `0`. `std::json`'s `Json::number` and `std::schema`'s `float()` read
  through it, so a document decoded and encoded again changed its numbers.
  **Observable:** results are correctly rounded, so some differ from before
  in the last place; `-0` reads as `-0`, where it read as `0`; a number past
  the largest double reads as infinity (`1.7976931348623159e308`), where it
  read as a finite one; and a number such as `0e400`, or `1` followed by 400
  zeros and `e-400`, reads as the number it spells, where `of_string`
  answered `Some(NaN)` and `Json::number` passed that on. What it accepts
  and refuses is unchanged: `inf`, `nan`, `+1`, `.5` and `1.` are still
  refused.

- A `[permissions]` list of more than about 250 entries in any key
  (`network`, `listen`, `env`, `process`, `extern`, `fs.read`, `fs.write`)
  made the build fail with "nested more than 256 deep" in `std`'s grants
  module. A thousand entries per key build, and the last entry is granted.

- `khora check` refuses a call to a bodiless method declared on `String`,
  `Ptr`, `Char` or `Float` that code generation does not provide
  ("`String::data` has no body, so there is nothing to call", at the call),
  and `khora build` refuses it the same way. `khora check` passed it, and
  the build refused it only in code generation, by its internal name
  (`#String::data`) and with no line. The same holds for a bodiless method
  in a trait impl, `impl Size for String { fn size(self) -> Int; }`, called
  as `"ab".size()` or `Size::size("ab")`, on any type: the build named it
  `Size#String::size` at a line in an unrelated `std` file. A call through a
  trait bound inside a generic function is still refused only by the
  build.

- `Entry::show(e)` -- a call that names a type and a trait method of it --
  calls the impl for the `Entry` the file means. With two modules that each
  declare an `Entry` and `impl Show for Entry`, a third module importing one
  of them called whichever the compiler happened to read first, which depends
  on the files' names and where the project sits on disk: `bbb`'s `Entry`
  printed `aaa`'s answer, while `e.show()` and `"${e}"` were right, and so was
  the call inside `aaa` or `bbb`. The same held for `Vector::iter(v)` and
  `Vector::show(v)` on `std`'s `Vector` beside a module with a `Vector` of its
  own, where the wrong body was invalid code.

- `-x` on a signed type's minimum answered the minimum, and `-x` on an
  unsigned value answered `256 - x` (for a `U8`; the type's size for the
  others), with exit status 0. Both stop the program, as `x * -1` and
  `0 - x` do. Listed under Breaking too.

- `-9223372036854775808` and `-0x8000_0000_0000_0000` were refused as an
  `Int` or `I64` ("does not fit in an `Int`"), so `Int::MIN` could not be
  written as a literal. A negated literal is checked as one number for
  `Int` as it is for the fixed-width types, in either base.

- `"${x}"` and `Show::show` on a `U64` above `Int`'s maximum stopped the
  program ("this U64 is outside the range of Int"), and so did using such a
  `U64` as a `Map` key. Both work for every `U64`:
  `0xFFFF_FFFF_FFFF_FFFF` prints as `18446744073709551615`.

- A literal pattern on a fixed-width integer, such as
  `match (b: U8) { 0xFF => .., 10 => .. }`, stopped `khora build` with
  "the generated module is not valid LLVM IR". It compares at the value's
  width, in any base. A literal the value's type cannot hold, such as
  `256 =>` on a `U8` or `18446744073709551615 =>` on an `Int`, is refused
  at `khora check` as `let b: U8 = 256;` is, at the top of a pattern or
  inside a tuple, a case's payload or a record.

- The refusal of a captured `Opaque` across fibers advised a `Handoff`,
  which `Opaque` cannot go through either. It says to send the failure's
  text, `failure.show()`.

- An unannotated operand takes its type from a `Decimal`, `Float` or
  fixed-width integer on the other side: `fn x => x + 1.5d` is a `Decimal`
  function, where it was refused as "expected `Int`, found `Decimal`".
  `fn x => x + 1` is an `Int` function, and so is an operator whose two
  operands are both still unknown, such as `fn x => fn y => x * y`:
  annotate one of them to make it anything else.

- A `U64` literal above `Int`'s maximum, such as
  `let top: U64 = 18446744073709551615;`, passed `khora check` and was
  refused by `khora build` as not fitting an `Int`. It builds, and is the
  number written.

- The refusal of a captured `Array` (or another type declared without a
  body in `std`) across fibers told the program to write
  `impl Share for Array`, which only the declaring module may write. It
  names the module that may, and the routes that work: give the value away
  through a `Handoff`, or copy what the other fiber needs into a `List` or a
  `String`. A type the program declares itself is still told to write
  `impl Share`.

- `khora check` crashed with "a scope is always open" on a `const` whose
  initializer names something that does not exist, when the constant was
  named inside a closure. It reports the name, as it does for the same
  constant named anywhere else. A constant's initializer sees nothing of the
  function that names it: `const X = break;` named inside a `loop` is a
  `break` outside a loop, a free name in the initializer does not resolve to
  the closure being defined around the mention, the function's type
  parameters are not in scope, and an error in a constant named inside
  `${..}` points at the constant rather than past the end of the file.

- A program's own `fn assert` or `fn assert_that`, with a body, may be
  called outside a `test` block. `khora check` refused any call spelled
  `assert` as the test builtin, while `khora build` compiled a call to the
  program's function. The builtin -- `std::core`'s, or a program's own
  bodiless declaration -- is still refused outside a test, by both, and is
  refused by `check` in an `impl` method too, where only `build` refused it.

- An import that fails -- a module that is not there, or a name the module
  does not have or does not export -- is one error. Each use of a name it
  asked for, as a value, a path, a type or a pattern, was an error of its
  own, and a closure calling one was "never pinned down" besides. A name
  nobody imported is reported wherever it is used.

- A `const` that two constants reach through each other is one error, "`a`
  is defined in terms of itself: `a` -> `b` -> `a`", wherever either is
  named.

- A symbolic link inside a `[permissions.fs]` grant could read or write a
  file outside it: grants were matched against the path's text, which says
  nothing about where its links lead. See Breaking.

- `[permissions] network` was consulted only by `HttpClient::send`, so a
  raw `std::net::socket::connect_to` or `connect_by`, or a
  `std::net::tls::connect`, reached a host the manifest did not grant,
  `default = "deny"` included. See Breaking.

- `default = "deny"` let the root package and its dependencies declare
  `extern fn` when the manifest had no `extern` key, which made the strict
  posture deny the disk, the network and the environment while leaving the
  door to all three open. See Breaking.

- A `[permissions.fs]` grant followed from a working directory whose name
  contained `*` matched that `*` as a wildcard: from `proj*x`, `data/**`
  covered a sibling `projEVILx/data`, so a link inside `data` reached it.
  The directory a grant leads to is compared as a path, and only the
  grant's own glob is matched.

- `[permissions] network` could not grant an IPv6 literal: `::1` was split
  at its last colon. Grants write one in brackets, as a URL does --
  `[::1]:5432`, `[::1]:*`, `[::1]` -- and `socket::connect_to`,
  `connect_by` and `tls::connect` accept the host with or without them.

- A fiber canceled while `std::net::tls::trusting` (or `client`) built its
  configuration left that configuration, a whole copy of the machine's
  trust store, allocated for the rest of the run: about 80 KB per cancel,
  without bound. Its close is registered before anything that can stop the
  fiber. The machine's roots are read once per process, not each time a
  client is built.

- A fiber canceled while it opens a resource and hands it to `acquire`
  closes the resource. `acquire` and the `Scope` handler's `defer` it calls
  each checked for a cancellation when entered, before the release was
  registered, so the value was made and nothing held it: 1,000 fibers
  canceled while looping `std::fs::read_text` left 291 files open on the
  thread backend and 305 on the scheduler, and a server canceling its
  handlers ran into `EMFILE`. `acquire` is entered with no check and holds
  the handler's off. The same window closed in `std`: `listen_on` makes its
  socket after every check, and `Router::listen` and `listen_quietly` bind
  the port in the call that registers its close (121 listening ports left
  bound in 1,000 canceled `listen_quietly` loops). Every `acquire` in `std`
  -- `read_text` and the other file functions, `read_dir`, `tls::server`,
  `tls::trusting`, `std::trace` spans and the HTTP server's sockets -- hands
  it the resource straight from the call that made it. `acquire`'s
  documentation says what user code must do: write the call that makes the
  resource as `acquire`'s argument, and keep a `Scope` handler of its own
  free of anything that can stop before it registers. The hold covers
  only the outermost `acquire` on a fiber and is never a force's, so a
  `Scope` handler that calls `acquire` again through itself still stops at
  a cancel or `Fiber::abort`, and it ends on every way out of `acquire`.

- A canceled HTTP server closes every connection it accepted and its
  listener. The accept loop took a connection and handed the socket to the
  fiber that would serve it, and a cancel landing first -- at that fiber's
  entry check, in a full nursery's wait for room, which lets go of a child
  it has not started, or before the close was registered -- left the
  socket open with the server's end in `CLOSE-WAIT`: 1,000 servers
  canceled right after a connect left 423 to 667 open on the thread
  backend and 16 to 28 on the scheduler. Each connection is accepted on the
  fiber that serves it, with its close registered before anything that can
  stop. Four connections are accepted at a time, so connection-per-request
  throughput is level with the loop it replaces on both backends.
  `Router::serve_secured` has the same shape, and a connection
  is closed by the server until the handshake takes it and by the session
  after. `Router::listen_tls` registers its listener's close, so the port
  is free once a canceled TLS server's scope ends. `khora_tls_accept`
  closes the socket on every failure, including the two before the
  handshake starts.

- A fiber canceled inside `connect_to` or `std::net::tls::connect` stops at
  once, on both fiber backends, and closes the socket it was opening. Against
  a host that never answers, it stopped only when the operating system gave
  up on the connect, about two minutes on Linux, so a nursery whose child
  failed beside one, a server shutting down and a deadline around an
  outbound call all waited that long. A fiber canceled while the name is
  being looked up stops waiting for the lookup, which finishes on its own on
  the blocking pool and is thrown away.

- Name lookups run on a pool of their own, up to 32 threads at once
  (`KHORA_LOOKUP_THREADS`), so lookups against a resolver that never answers
  delay only other lookups. A lookup blocked the worker thread of the fiber
  that asked. The threads are started as lookups need
  them and stop after ten seconds without work, so a program that resolves
  no name starts none; measured on Linux, starting all 32 up front would
  have cost an idle program 32 threads and about 0.5 MB resident. A lookup
  canceled before a thread reached it does not run at all. With 32 lookups
  waiting on a dead resolver, the next waits for one of them to time out; it
  can be canceled or reach its deadline while it waits, on both fiber
  backends and however many lookups are queued ahead of it, and is never
  refused. `KHORA_LOOKUP_THREADS` takes a positive integer, at most 1024
  (a larger one is held to 1024); anything else, `0`, `-1` and `+4`
  included, leaves 32.

- A canceled HTTP call closes its connection wherever the cancel lands. One
  that landed just after the connect returned left the socket open, 35 to 47
  per thousand canceled calls on the scheduler backend.

- A connect waits on the reactor, so a fiber dialing a slow host gives its
  worker to other fibers for the wait. It held the worker.

- An HTTP call to a server that sends its answer a byte at a time ends at
  the call's deadline. Each byte renewed the thirty-second read limit, so it
  ran for as long as the server kept sending.

- A program may name a function like a C function `std` declares --
  `bind`, `listen`, `socket`, `close`, `getenv`, `strlen`, `system`, a
  runtime export such as `khora_sleep` -- with any signature. Every program
  compiles `std`'s socket, file and process code,
  so the name alone was enough to break it: a namesake that could raise
  crashed the compiler ("expected the StructValue variant"), one returning
  `()` where C returns a value was refused with a message about a body the
  program did not write, and a `khora_sleep` of the program's own let a
  canceled `clock.sleep` return early and run the statement after it. The
  same held for a program's own `extern fn` and a Khora function of the
  same name in another of its modules. Each call reaches the function it
  names: the program's own, or the C one.

- A function with no Khora body can be used as a value: a `std` intrinsic
  (`xs |> List::map(String::byte_length)`, `Int::xor`, `U8::of`), a
  runtime operation (`Fiber::wait`, `Shared::get`, `Channel::send`), or an
  `extern fn`, including one with a `with` clause. These passed
  `khora check` and failed to build as invalid LLVM IR, reported as a
  compiler bug.

- `Fiber::wait(f)! catch { .. }` runs the arm for the error `f`'s child
  raised, on both fiber backends; the arm never ran and the program exited 0.
  See Breaking.

- `Fiber::abort` starts every finalizer registered on the way out, and runs
  it until the first loop trip, `!` or blocking call it reaches, in its own
  body or in a function it calls. Calling a function does not stop it before
  then. Under `abort`, `acquire`'s release ran 0 times in 20, and so did a
  finalizer bound to a `let` before `Region::defer`, a named one, or one
  passed in as a parameter, when the function around it also called a
  function value; each runs 20 in 20, on both fiber backends.

- A nursery's failing child stops a sibling that is asleep or waiting, not
  only one that reaches a cancellation point after the nursery happens to
  look, and so does each later failure. See Breaking.

- A fiber failure that `Fiber::join` handed back and a `catch` handled
  printed `khora: a fiber ended with an error nobody was waiting for`. It
  prints nothing. See Breaking.

- A `catch` whose named arms take some cases of an error type, beside `_`
  or a binding arm, sends the other cases of that type to the `_` or
  binding arm. `catch { PaymentError::Declined(why) => .., _ => .. }` given
  a `PaymentError::GatewayTimeout` stopped the program with `Illegal
  instruction` (status 132). A case a named arm's field pattern or guard
  turns away goes there as well.

- A `match` or `catch` arm whose guard is false tries the next arm's
  pattern. It ran the next arm's body on a value of a different case,
  reading a string's address as an `Int`.

- A `catch` arm's `raise` of a value typed later in the function, inside
  another `catch`'s operand, is handled by that outer `catch`; it was
  refused as "nothing in this expression raises" the type. A `catch` whose
  operand is only such a `raise` reaches each of its named arms: it reached
  the first and stopped with `Illegal instruction` for the rest.

- `catch` arms that raise, and closures that join a rigid `'er` with
  another error row: see Breaking.

- Arrays and strings built from bytes are correct in WebAssembly builds.

- A WebAssembly library containing a loop, a `!` or a region links, and its
  region's finalizers run when the region ends.

- `print` in a WebAssembly library returns to its caller. The text is not
  written anywhere: the module has no standard output.

- `khora_live_count` and `khora_alloc_count` return a 64-bit integer on every
  target, as the generated C header declares them. In a WebAssembly library,
  `extern fn khora_live_count() -> Int;` returns instead of trapping.

- A WebAssembly link whose runtime function signatures disagree with the
  compiler's fails, naming the function, instead of producing a module that
  traps when the function is called.

- The WebAssembly runtime builds from source for `wasm32-unknown-unknown`;
  it did not compile for that target.

- The runtime's TLS library was rustls 0.23.43, which four advisories cover:
  TLS 1.3 handshake messages accepted across encryption levels
  (GHSA-2mjx-qc3c-rqvc), a forged ServerHello that leaves later handshakes
  to that host offering only a classical X25519 share (GHSA-w44r-93j7-qv28),
  session secrets in `Debug` output (GHSA-c8m5-c952-6cm4), and unbounded
  Brotli certificate decompression (GHSA-h2v8-394m-p7vv, a feature the
  runtime does not enable). Programs link rustls 0.23.46.

- A `khora test` or `khora bench` run whose executable was killed from
  outside the process (by `SIGKILL`, for one) ended with a failed status and
  nothing on either stream. One line on stderr names how it ended
  (`` ended with signal: 9 (SIGKILL), which it could not report ``), and for
  `khora test` in every `--format`.

- On macOS, a program, test runner or bench runner reused from the build
  cache could be killed at start with `SIGKILL` and nothing written, and so
  could a toolchain run after `khora toolchain link` registered the same
  version again: both copied over the executable already there, and macOS
  kills a process whose signed executable was rewritten in place. Each writes
  a new file beside it and renames it over the old one.

### Changed

- The packages in Khora's repository each declare a version of their own,
  where they inherited the workspace's: `ai`, `otlp` and `postgres` are 0.2.0 and
  `prometheus` and `plugin_host` 0.1.0, each released as the tag
  `packages/<directory>/v<version>` and depended on with `version`. The
  release that came with Khora 0.4.0 is tagged 0.1.0 for `ai`, `otlp` and
  `postgres`.

- These `std` items are previews (`pub unstable`), outside the compatibility
  promise until they graduate:
  - `std::net::http::Router`, and so every method of it: how a server is
    built and served is what a package could equally offer, and its shape --
    layers, `listen`, containment -- is the part most likely to change.
  - `std::resilience`'s drivers `retry`, `retry_while`, `retry_counting`,
    `repeat`, and `Tried`: how a retry is driven and what it reports back is
    still being decided; `Schedule`, the policy, is not marked.
  - `std::schema`'s `via`, `key` and `renamed`: two spellings of a wire key
    and a conversion whose name goes out as JSON Schema's `format` are the
    combinators whose shape is least settled.
  - `std::core::timeout`, which takes milliseconds as an `Int` before `std`
    has one duration type.
  - `std::core::race`, `Select` and `Selected`: new ways to wait on several
    things, whose shape follows from use not yet had.
  - `std::core::contain` and `Trapped`: what a contained trap answers, and
    the budget around it, are new.
  - `Channel::claim` and `Claim`: an abandon-on-cancel receive, new.
  - `std::core::Raised`: a failure held as a value, whose operations
    (`context`, `forget`, `only`) are new. A `catch` arm or `attempt` still
    produces one; only naming it, or calling one of its own methods, is
    reported.
  - `std::crypto`'s `Hex` and `Base64`: encodings whose home in `crypto` is
    not settled. The hashes, `Hmac`, `constant_time_eq` and
    `pbkdf2_sha256` are not marked.

- `khora check`, and the language server, report a file's errors in the
  order they appear in it, by line and then column, and one program prints
  the same report on every run. A file's errors had come out grouped by the
  pass that found them and, within a pass, in an order that changed from one
  run to the next.

- Compiler messages, `--help` pages and the C header `khora build --lib`
  writes cite pages on khoralang.com, or nothing, and name no file in the
  Khora repository. They cited design notes and setup notes by their path in
  the repository, which an installed toolchain does not have.

- A trap in a test's body fails that test, and `khora test` goes on with the
  rest. A trapping test ended the whole run, and the tests after it neither
  ran nor were reported. The test is reported `trapped`, with the trap's
  sentence, the test's name and, in a debug build, the line it happened on
  (`` khora: test `b` trapped: Int division by zero ``, then `` at
  ./src/main.kh:12:18 ``, with no column on Windows); every finalizer it
  registered runs and what it held is
  released. The exit status is 1, as for a failed assertion. These traps do not
  count against `KHORA_TRAP_BUDGET`, so a suite with any number of trapping
  tests reports each one, and a `contain` a test writes itself counts against
  a budget of that test's own, so one test's contained traps cannot end the run
  in another. What `contain` cannot contain still ends the run with
  the message naming the tests it did not reach: a trap in a finalizer, a trap
  on a fiber the test spawned without a `contain` of its own, running out of
  stack, and the runtime's own fatal errors.

- An error that reaches `main` uncaught is named, and when its type has
  `Show`, its value follows on a line of its own:
  `` khora: `SocketError` reached the entry point and nothing handled it ``,
  then `  value: SocketError::Denied(0.0.0.0:80)`. The value is whatever the
  type's `Show` returns, so a `Show` that writes a secret out prints it; it
  is one line, with control characters escaped, and cut at 4096 bytes. The
  name is printed before the `Show` runs, so a `Show` that traps or never
  returns still leaves it. A type with no `Show` is named alone, and a
  failure with context prints its `show()` on the `failure:` line.

- `HttpClient` calls have a deadline over the whole call: the lookup, the
  connect, the TLS handshake, writing the request and reading the headers and
  body. `HttpClient::within(millis)` and `HttpClient::bounded_within(limit,
  millis)` choose it; `real()` and `bounded(..)` give thirty seconds
  (`default_call_deadline()`), the same as the read limit. A call whose
  connect and reads together take longer is cut off where each step's own
  limit alone would have let it finish. Zero or less means no deadline over
  the call: each read then waits up to `default_answer_timeout`, thirty
  seconds, and the connect and the TLS handshake are bounded by that limit
  too, so an https call to a server that accepts and never answers ends as
  `CallError::TimedOut(30000)`.
  With a deadline, the deadline alone bounds every read, so a
  `within(60000)` call waits up to a minute for a slow first byte; the
  thirty-second read limit applies to a call with no deadline.
  A call that runs out is `CallError::TimedOut`, and whatever it had opened is
  closed. A refused connection is `CallError::Unreachable`, with or without a
  deadline.

- A build compiles only what its entry points reach: `main`, the `test` or
  `bench` blocks, and every `pub extern fn`, plus the `Show` of each error
  type a `Raised` can carry, which describes it. A hello world compiles 2
  functions instead of 1178, and the example query tool `khq` 694 instead of 1617. On a
  debug build (medians of three, release compiler, same machine and load):

  | | before | after |
  | --- | --- | --- |
  | hello world, clean | 8.69 s | 0.63 s |
  | hello world, after a one-line edit | 8.50 s | 0.77 s |
  | `khq`, clean | 15.20 s | 7.68 s |
  | `khq`, after a one-line edit | 13.84 s | 7.81 s |

  A function nothing reaches is still type-checked, and generates no code. So
  an error only code generation reports is reported only for code something
  reaches. A program whose only call to a generic function that calls itself
  at an ever larger type (`grow(Option::Some(a), n - 1)` inside `grow<A>`)
  is in a function nothing calls builds; it was refused
  with "needs endlessly many specializations". The same holds for
  `khora test` when no test reaches the call. No program that built before
  is refused after.

- `khora test` and `khora bench` reuse a cached test or bench runner when
  nothing that goes into it has changed, keyed as `khora build` is: the
  sources and `std`, the compiler, linker and runtime archive, the target,
  the profile and debug information. A program, its test runner and its
  bench runner are cached apart. One cached runner serves every `--filter`
  and both `KHORA_FIBERS` backends. A second `khora test` of a two-test
  package with nothing changed: 8.12 s before, 0.04 s after. `khora test
  --no-cache` and `khora bench --no-cache` build without asking the cache,
  as `khora build --no-cache` does.

- A build with `KHORA_EMIT_LLVM` set compiles rather than being served from
  the cache, and says so; a build served from the cache wrote no `.ll`.
  Whether `KHORA_TIMINGS` is on is part of the cache key, so a timed build
  after an untimed one compiles and prints its phases; it printed `reused`
  and no timings.

- Monomorphization resolves a call through a trait without copying the
  program's impls for each call, and computes the impls' associated types
  once per build rather than once per function. What it emits is unchanged:
  the LLVM IR of the 3,700-line example query tool `khq` and of four other
  programs is byte-identical, debug and release. On `khq` after a one-line
  edit (debug build, release compiler, medians of five, same machine and
  sitting) the monomorphize phase takes 0.02 s of a 7.1 s build, and a
  generated program with 400 instantiations of one generic function
  monomorphizes in 12 ms.

- `packages/postgres` draws its SCRAM client nonce from the operating
  system's cryptographic generator.

- A trait written where a type goes -- `fn render_one(item: Show)`, or
  `List<Show>` -- is one error at the trait's name, saying it is a trait and
  giving the signature with a type parameter in its place:
  `fn render_one<A: Show>(item: A)`. In a record field it gives the
  declaration with a bounded parameter, `type Box<A: Show> = { item: A }`; as
  a return type it says to name the type, because the caller would choose a
  type parameter there. It was reported as ``Show` does not implement
  `Show``, plus a mismatch at every caller, and `List<Show>` in a function
  that did not call through it was accepted. Other functions in the file are
  still checked in full.

- A capability used in a function that has no `with` clause for it --
  `clock.monotonic_millis()` -- is reported as a capability, with the
  `with { clock: Clock }` and `clock: Clock` spellings and the import when the
  effect is not in scope. In `main`, a `test` or a `bench`, which nothing
  calls to supply one, it gives `with { clock: Clock::real() } { .. }`. It was
  reported as ``cannot find `clock`; did you mean `Clock`?``. A label counts
  as a capability when a `with` clause or a `row` anywhere in the program,
  `std` included, gives it an effect, and no local or parameter with a close
  name is in scope: `log` beside a local `logs` is still
  ``did you mean `logs`?``.

- A closure passed to a function that wants a different result is blamed for
  its result, at its body, naming the function:
  ``what the closure passed to `Region::defer` returns: expected `()`, found
  `String` ``. Inside such a closure, a plain local argument of a call is
  checked before the result the closure is expected to have, and keeps its
  own type; in `Region::defer(r, fn () => Shared::update(state, ..))` the
  error was ``expected `Shared<()>`, found `Shared<String>` `` on `state`. A
  result somebody wrote, such as `let total: Int = first(names, 0)`, is
  applied first, as before, so the mismatch is reported at `names`.

- `discarded-result` advises `match` and `let _ =`, and offers `raise` in the
  `Err` arm only when the error type can be raised. It advised marking the
  call with `!`, which passes on what a call raises and leaves the `Result`
  unread. On a call already marked with `!` it says so.

- `khora new` writes `discarded-result = "deny"` into the new manifest's
  `[lints]` table, except inside a workspace that shares its lints.

- A method call on a value whose type was never imported adds no error of its
  own: ``cannot be the receiver of `#Map::len` `` was printed once per call,
  beside the one error about the unimported name.

### Added

- Preview items in `std`. An item declared `pub unstable` (`pub unstable fn
  race(..)`) is outside the compatibility promise: it may change or go away in
  a minor release. Graduating one deletes the word and keeps its path, so code
  using it is unaffected; the changelog says so under **Changed**. `unstable`
  is a contextual keyword between `pub` and the declaration's own keyword, on a
  function, method, type, trait, effect, constant, context or row. Only the
  standard library may write it, and only on an exported item: anywhere else
  it is an error naming why. `unstable` is otherwise an ordinary identifier.

- The `preview-api` lint, default `warn`: a use of a `std` preview item --
  an import, a call, a value, a type, a case, a `Type::f`, or a method call on
  a marked method or on any method of a marked type -- is reported where it is
  written, naming the item and saying it may change in a minor release.
  `preview-api = "allow"` in `[lints]` silences it; nothing has to be switched
  on to use a preview. `std` is not told about its own.

- `khora doc` puts a **Preview** badge and a sentence on the entry of every
  preview item, before its signature, and the editor's hover says the same
  under the signature.

- `[permissions] listen`: the addresses and ports a program may listen on,
  checked by `listen_on` and the `Router` functions that bind through it. An
  entry is a port (`8080`), a range (`8000-8099`, starting at 1), `0` for a
  port the operating system chooses, or `*`, alone or after an address:
  `127.0.0.1:8080`, `127.0.0.1:8000-8099`, `[::1]:*`, `[::]:9000`. An entry
  with no address covers every address; one with an address covers that
  address only, compared as an address, so `[::1]` and `[0:0::1]` are one
  entry. Binding `0.0.0.0` or `::` needs an entry naming that wildcard or
  one with no address. A listener on `::` takes IPv4 connections too only
  when IPv4 on every interface is granted for that port as well
  (`0.0.0.0:P`, or an entry with no address); under `[::]:P` alone it
  answers IPv6 only. Port 0 is granted by `0` or `*` and never by a specific
  port or a range. An entry whose address is a name, not written exactly as
  one, or IPv4-mapped (`[::ffff:127.0.0.1]`), and an entry that is none of
  these shapes, is refused when the manifest loads, naming it.
  `[workspace.policy] listen` caps which members may grant it.

- `std::net::socket::local_port(handle)`, the port a listening or connected
  socket is bound to, for both families; the port the operating system
  chose for a `listen_on(address, 0)`.

- `std::fs::real_path(path)`, where a path leads with its links followed and
  `.` and `..` resolved, as an absolute path, `with { reads: FsRead }`. The
  manifest's `[permissions.fs] read` decides whatever `FsRead` handler is
  installed: a path, or where it leads, outside the grant is `Denied`, a
  link loop or an unsearchable directory `Failed`, and nothing there
  `NotFound`. In a plugin it is always `Failed`.

- What each dependency reaches is recorded in `khora.lock` and held there.
  Each `[[package]]` entry gains `reach`, a sorted list of the capabilities
  the package's code names (`capability FsWrite`, whether in a row, a
  parameter or a field of another dependency's type), the raw network modules
  it imports (`network std::net::socket`, `network std::net::tls`), whether
  it imports something that binds a port (`listen`: `listen_on`, or `Router`,
  whose `listen` and siblings bind one with no capability) and the
  `extern fn`s it declares (`extern getpid`) or defines with a body
  (`export write`: a C symbol of that name, which in a native program takes
  the place of the C library's), read from every file of the
  package for every target. `khora check`, `build`, `run`, `test`, `bench`
  and `khora install` refuse a dependency already in the lockfile that
  reaches more than it approved, however it was resolved -- its code
  changed, its `rev` was edited, its parent moved it, its `subdir` changed --
  naming every package that grew, what pulled in each one the root did not
  name (`b` (pulled in by app -> a -> b)), each new item with the file and line
  it comes from, and the one command that approves them. A dependency new to
  the lockfile is recorded and its items printed; one that reaches less is
  recorded silently. In a lockfile where no entry has a `reach` (written by
  0.4) each is recorded with a one-line note and never refused; an entry
  missing its `reach` next to entries that have one is held to nothing
  approved, and refused under `--locked`. `--locked` writes nothing and
  still refuses growth. The package being built and `std` are not recorded.
  It is least privilege against careless code, not a sandbox: the current
  time read for an HTTP response's `Date` header does not show here.

- `khora approve <package>...` and `khora approve --all` record what
  dependencies reach, printing each item added and removed; at a workspace
  root they approve the members' dependencies.

- `khora tree` prints the dependency tree with each package's source and
  reach, marking items the lockfile has not approved.

- `khora test --format <human|json|junit>`. `human`, the default, is the
  line-per-test report.
  `json` writes one event per line: `run_started` (with every test's name),
  `test_started`, `test_passed`, `test_failed` (with `kind` `assertion`,
  `trap` or `error`, the `message`, and a trap's `location`), and
  `run_finished` with the counts and the run's duration. A run that a test
  ends early, through something `contain` cannot contain, ends with
  `run_ended`, naming that test with its message and what it printed up to
  the end, after a `not_run` event for each test with no result. Each test's
  result is written when it finishes. `junit` writes one JUnit XML document
  for the whole run, a `testsuite` per package, and finishes it even when a
  run ends early: the test that ended it is the one `error`, a test that
  passed first is a pass, and a test with no result is `skipped`. In both,
  what a test prints, from its own fiber or any it spawned, is captured into
  its own record, so it cannot break the report. The compiled test executable
  takes `--format json` too.

- Sandboxed plugins, experimental. `khora build --plugin` (target
  `wasm32-khora-plugin`) builds a library as a WebAssembly module that a host
  loads with a grant per instance: directories it may read, an explicit map of
  environment variables, a memory cap and a deadline. `FsRead`, `Env` and
  `Log` have the same types as natively and ask the host; writes, directory
  listing, the network and processes are not on the target. Only a plugin's
  `pub extern fn`s may make a capability; its other functions take one from
  their caller, and calling an export that makes one from inside the plugin
  is refused as well, under any name it is imported as. Only the package's own
  `pub extern fn`s are exported, not a dependency's.
  `KHORA_TARGET=plugin khora check` applies the same rules as the build.
  Only the standard library may declare a `khora_host_*`
  function. The host is a Rust library (in the `plugin-host` package, wasmtime
  and cap-std) that refuses an import outside the plugin's world, checks
  every pointer a plugin passes against its memory, and turns a plugin's trap
  into an error rather than an abort. A plugin's tables are held to 10,000
  entries and a 64-bit memory is refused; a granted path that is not a
  regular file is refused without blocking, and a read goes straight into the
  plugin's own memory; a call given a deadline of `D` runs for at least `D`
  and at most one 10 ms tick past it, even after its host is dropped; an
  instance reserves address space for its memory and 64 MiB of room to grow;
  and loading and calling leave the thread's alternate signal stack as they
  found it. Compiling a module is outside the grant, so a host caps the size
  of what it loads. `khora-rt`
  and `std` do not depend on the host. Worker modules
  (`--target wasm32-unknown-unknown`) still import nothing. See
  `/docs/deployment/plugins`.

- A Khora program hosts plugins, experimental, through the `plugin_host`
  package (`/docs/packages/plugin-host`): `load(bytes, grant)`,
  `call(plugin, export, args)`, `output` and `errors`, with every failure a
  case of `PluginError`, which derives `Show` and `Eq`. Hosting is a
  capability, `PluginHost`: only the program being built may make the real
  one, a dependency that makes it is refused by `check` and `build`, and a
  library's tests replace it with a `handler for PluginHost`. The real one,
  `PluginHost::real()`, takes the `FsRead` in scope. A grant is
  `Grant::limited(memory, deadline)` with `read(name, dir)`,
  `env(key, value)` and `pass_env(key)`; `read` checks the directory through
  the program's own `FsRead`, the real host checks it against the manifest
  again when it loads, and `pass_env` reads through the program's own `Env`, so
  a program cannot grant a plugin a directory its `[permissions.fs]` does
  not cover, however the grant was built, or a variable its
  `[permissions] env` does not list
  (`PluginError::NotHeld`). A plugin is
  closed when the scope it was loaded in ends, a canceled fiber included,
  and a call another fiber is making on it then is stopped and raises
  `PluginError::Closed`. Compiling runs on a pool of its own, one thread
  unless `KHORA_PLUGIN_COMPILE_THREADS` says otherwise, and a load canceled
  while it compiles returns at once; the grant's module cap,
  `allowing_module_bytes`, 16 MiB unless raised, refuses a larger module
  before compiling it (`PluginError::TooLarge`). Starting and calling
  plugins run on another pool, `KHORA_PLUGIN_CALL_THREADS`, apart from the
  blocking pool file reads use and from scheduler workers, and fibers
  waiting for a busy plugin hold no thread. Canceling the waiting fiber
  stops the plugin within about 10 ms, whatever its deadline. A `Plugin`
  cannot be made from a number outside the package. The sandbox is a
  native library attached to each release per target as
  `khora-plugin-host-<version>-<triple>.tar.gz`, with a `BUILD-INFO.txt`
  naming the Khora version and rustc that built it, which a hosting
  program names in its own `[build] link`; the toolchain does not carry
  it, and a program that hosts nothing links none of it.

- Every release archive carries the WebAssembly runtime, in
  `targets/wasm32-unknown-unknown/`, so a released toolchain links
  `khora build --lib --target wasm32-unknown-unknown` with nothing set. It
  needed a source checkout and `KHORA_RT_LIB`. `wasm-ld` is looked for in
  the LLVM installation the compiler was built against and then on `PATH`,
  as `clang` is; it was looked for only in the first, which a downloaded
  `khora` does not have. One from `PATH` must be LLVM 22's, as the
  compiler is, and another is refused naming both versions (on macOS,
  Homebrew's `lld@22` provides it). The release workflow builds a wasm module with each
  `.tar.gz` before publishing it.

- A negative integer is a pattern: `-128 => ..` matches an `I8`'s minimum,
  in any base (`-0x80`). It has to fit the value's type, as a negative
  literal in a `let` does: `-129` against an `I8`, or any negative number
  against an unsigned type, is refused.

- `Router::uncontained`: a router on which a trap in a handler ends the
  process with 134 instead of answering 500. See Breaking.

- `std::core::contain(body) -> Result<A, Trapped>`: a trap inside `body` on
  the same fiber -- an overflow, an index out of range, a division by zero, a
  narrowing that does not fit, a `todo()`, a `Decimal` that does not fit --
  answers `Err(Trapped { message })` instead of ending the process. The frames
  it abandons are left the way a cancellation leaves them: what they owned is
  released, their regions run their finalizers, and a `Shared::update` or
  `modify` whose change function trapped keeps the cell's old value. The trap
  is still printed to stderr, with `(contained; the fiber continues)`. An
  error raised in `body` comes out as an error and a cancellation as a
  cancellation. Still fatal, with 134: a trap on a fiber with no `contain` of
  its own (a spawned child does not inherit one), a trap in a finalizer, the
  runtime's fatal errors, and any trap once the process has contained 1,000 in
  60 seconds (`KHORA_TRAP_BUDGET=N` or `N/SECONDS`). `body` may not capture a
  `mut` record, an `Array` or a `Region`, as with `Fiber::spawn`. Nothing is
  contained on WebAssembly. [Traps](/docs/reference/traps/#containing-a-trap-with-contain)
  has the whole of it.

  **What it costs.** A place that can trap is a way out of its function, so
  a function with checked arithmetic or an index returns a tag its callers
  test. Measured in user instructions per iteration against 0.4, release:
  a loop calling a small checked-arithmetic function 20 -> 21 (the tag test
  is optimized away; the one instruction is a register move), `Array::get`
  in a loop 13 -> 13, and `Decimal::add` in a loop 170 -> 175 (+2.9%: four
  instructions checking whether the call trapped, and one jump inside
  `Decimal::add`). A `Router` request costs about 1.3% more, on both
  backends.

- `packages/prometheus`, a metrics package beside `otlp`: `Counter`,
  `Gauge` and `Histogram` with label names declared up front and values given
  per series (`counter.labels(["GET", "200"])!.inc()`), a `Registry` whose
  `render()` writes Prometheus' text exposition format 0.0.4, and `mount`,
  which adds `GET /metrics` to a `std::net::http::Router` with the content
  type `text/plain; version=0.0.4; charset=utf-8`. Names and label names are
  checked against Prometheus' rules when a metric is declared, and a wrong
  number of label values, a counter `add` below zero or of `NaN`, unordered
  histogram buckets and two metrics that would write a series of the same
  name (a histogram `lat` and a gauge `lat_count`; counters `jobs` and
  `jobs_total`) raise `MetricError`. `mount` raises
  `MountError::AlreadyMounted` on a router that already answers
  `GET /metrics`. Values too long for `Float::to_string` are written with an
  exponent and read back exactly. Every series is a
  `Shared` cell, so changes from many fibers are never lost. The method is
  `labels` rather than the `with` other clients use, since `with` is a
  keyword. No summaries, OpenMetrics, exemplars, push gateway or process
  metrics. Documented at `/docs/packages/prometheus/`.

- `std::net::http::HttpError` has a case `Denied(address)`, raised by
  `Router::listen`, `listen_quietly`, `listen_tls` and `bound` for an
  address `[permissions] listen` does not grant, before anything is bound.

- The toolchain runs on Alpine: `x86_64-unknown-linux-musl` and
  `aarch64-unknown-linux-musl` toolchains, each one statically linked
  executable that needs no C library, and `install.sh` chooses them on a
  musl system by reading `ldd --version`. On Alpine, `khora build` with no
  `--target` builds a static executable, which runs in a plain `alpine` or a
  `scratch` image; `--lib` builds a library against Alpine's own musl, given
  `build-base`, which a C program can link or open with `dlopen`. A
  build there needs `apk add clang lld`, and with no linker on `PATH` stops
  saying to install `lld`. `install.sh --print-target` prints which build a
  machine gets; `--from DIR` installs an archive already on disk; `--target`
  (or `KHORA_INSTALL_TARGET`) installs a named build without detection, and a
  glibc too old for the glibc build is offered the musl one, which runs on
  it. Each musl archive has a CycloneDX bill of materials naming the Alpine
  packages linked into it. `--target x86_64-unknown-linux-gnu` from Alpine
  is not supported.

- A static musl executable is a static PIE (`ET_DYN`, started by `rcrt1.o`),
  so the kernel loads it at a random address, as it does a glibc build. This
  holds for `--target *-musl` from every Linux toolchain as well as for the
  default build on Alpine.

- `for` walks a `Vector`, an `Array`, a `Map` and a `Dict`, as it walks a
  `List` and a `Range`, with the same `import std::core::{Iterator, Step}`.
  A `Vector` or `Array` yields its elements in index order; a `Dict` yields a
  `Pair<K, V>` per entry, smallest key first; a `Map` yields a `Pair<K, V>`
  per entry in the order `Map::entries` reports. The loop walks the
  collection in place: one allocation for a `Vector`, `Array` or `Map` and
  three for a `Dict`, however many elements. What it sees when its body
  changes the collection is defined per type and is in the language
  reference under `for`: a `Vector` loop stops at the length it began with
  or the current one, whichever is shorter; a `Map` that grows mid-loop
  still visits each entry it had once. A new trait, `Iterable`, is what
  makes these walkable; a type of your own implements it to hand out a
  cursor, and a loop never needs it imported. Calling `iter` yourself --
  `Vector::iter(v)` or `v.iter()` -- needs `Iterable` imported. A module that
  declares or imports a trait named `Iterable` other than `std::core`'s cannot
  `for` over the four `std` collections, and is told which one is in the way.
  A type of your own with `impl Iterable` is walkable in every module that
  imports it, including from a dependency package. Loops over a `List`, a
  `Range` or any other `Iterator` compile to the same code as before.

- `for x in e` where `e` is neither an `Iterator` nor an `Iterable` is refused
  at `e`, with a message naming the types that can be walked and the two
  traits that make a type walkable.

- Integer literals in hexadecimal, binary and octal: `0xFF`, `0b1010`,
  `0o17`, with either case for the prefix and the digits and `_` anywhere
  after the prefix. They are typed as decimal literals are -- an `Int`, or the
  narrower integer the context asks for, which the value must fit -- and the
  value is the number written, so `let b: I8 = 0xFF;` is refused and
  `-0x80` is the same `I8` as `-128`. A digit the base does not have (`0b12`)
  and a prefix with no digits (`0x`) are errors at the literal. In `0x1d` the
  `d` is a digit: the `Decimal` suffix applies to decimal numerals only.
  `khora fmt` keeps the literal as written, and the VS Code grammar colors it.

- `checked_add`, `checked_sub`, `checked_mul`, `checked_div` and `checked_neg`
  on `Int` and every fixed-width integer, and `checked_abs` on the signed
  ones, answering `None` exactly where the operator stops the program:
  overflow, a zero divisor, and a signed minimum over `-1`, negated or made
  positive. `Decimal::checked_add`, `checked_sub`, `checked_mul` and
  `checked_divide` do the same for `Decimal`; `checked_divide` is `None` for a
  zero divisor and for a quotient that does not fit. They are for arithmetic
  on a number from outside the program, where an absurd value is a request
  to refuse rather than a reason to stop a server. The operators and
  `Decimal::add` and its siblings trap as before.

- `+`, `-`, `*` and prefix `-` on `Decimal`: `price * quantity + shipping`
  is `Decimal::add(Decimal::mul(price, quantity), shipping)`, with the same
  answer, scale and stop. Both operands are `Decimal`s; `price + 1` is
  refused and names `Decimal::of_int`. `a / b` is refused and names
  `Decimal::divide(a, b, scale, rounding)`, because a quotient needs a scale
  and a rounding. No program that compiled before means anything different.

- `Array::to_list`: the elements, first to last, as a `List` -- a copy that
  can cross to another fiber, which the array cannot. The refusal of a
  captured `Array` names it.

- `std::core::timeout(millis, body)` runs `body` on the calling fiber and
  answers `None` if `millis` milliseconds pass first. The body is canceled
  where it waits -- a sleep, a receive, a read, a connect, the children of a
  nursery it opened -- and its finalizers run before `timeout` returns. Its
  answer needs no `Share`. Nested, the earlier deadline wins and each `None`
  is its own call's; a cancel of the whole fiber goes past every `timeout`
  and is never a `None`. A `millis` below 1 is `None` without running `body`.

- `std::core::race(branches)` runs each `SharedFn` branch on a fiber of its
  own, answers with the first to finish, and cancels and waits for the rest.
  The first branch to finish decides the race, whether it answered or
  failed. `race([])` is a compile error, and a list that is empty at run time
  stops the program with a message.

- `std::core::Select` waits for the first of several channels:
  `Select::new() |> Select::on(c, f) |> Select::within(millis) |> Select::wait()`
  answers `Selected::Got`, `Closed` once every channel is closed and drained,
  or `TimedOut`. One value from one channel per wait, fair when several are
  ready, canceled empty-handed as `receive` is, and receives only.

- The `postgres` package speaks TLS. It sends `SSLRequest` and runs the TLS
  handshake on the same connection before the startup message, checking the
  certificate chain and that the certificate names the host. A server that
  answers no is refused with `PgError::Refused` naming the setting; nothing
  past the 8-byte request is sent to it. `postgres::conn::Tls` is `Off` or
  `Verify(roots)`, where `roots` is the PEM text of an extra authority to
  trust (a provider's CA bundle). `Tls::sslmode(mode, rootcert)` reads
  libpq's `sslmode` names: `disable` is `Off`, and `allow`, `prefer`,
  `require`, `verify-ca` and `verify-full` are all `Verify`, so `require` and
  `verify-ca` check the certificate and the host name, and `prefer` and
  `allow` do not fall back to cleartext. `conn::open_tls`, `pool::open_tls`
  and `db::serve_tls` take a `Tls`; `open`, `open_within`, `pool::open`,
  `pool::open_with` and `db::serve` use `Tls::for_host(host)`. Each pooled
  connection carries its own session, closed with it. A refusal names its
  cause: no TLS offered (naming the call that connects without it), a
  certificate no trusted authority signed, one that does not name the host,
  or a handshake that broke off or ran out of time. A pool answers its
  callers with the first three at once rather than retrying them on its
  fast schedule. `SCRAM-SHA-256-PLUS` and client certificates are not
  offered.

- `std::net::tls::upgrade(client, socket, host)` and `upgrade_by(.., deadline)`
  run a client handshake on a socket already open, for a protocol that agrees
  to TLS in the clear first (PostgreSQL's `SSLRequest`, `STARTTLS`). They
  verify as `connect` does. The session owns the socket once it is returned;
  on a raise, including a cancel, the socket is the caller's and open.
  `std::net::tls::upgrade_saying` is the same handshake answering an
  `Option`, with the cause of a failure readable as a `tls::Refusal`
  (`Failed`, `RanOut`, `Untrusted`, `WrongName`).
  `std::net::tls::receive_now` reads what has arrived on a session without
  waiting, and `std::net::tls::transmit_bytes` writes an `Array<U8>`.

- `std::net::socket::expired(handle)` and `std::net::tls::expired(connection)`
  say whether a connection's deadline is what ended a read or write on it,
  rather than the peer.

- `std::net::socket::connect_by(host, port, deadline)` and
  `std::net::tls::connect_by(client, host, port, deadline)`, which give up
  once `clock.monotonic_millis()` reaches `deadline` and raise `TimedOut`
  (`SocketError::TimedOut`, `TlsError::TimedOut`); and
  `std::net::socket::set_deadline` and `std::net::tls::set_deadline`, which
  hold every later read and write on a connection to one instant, beside the
  per-read limit `set_receive_timeout` sets.

- **`aarch64-unknown-linux-gnu`** is a supported toolchain: built, released
  and tested on GitHub's `ubuntu-24.04-arm` runner, needing glibc 2.39 like
  the x86-64 one. `install.sh` on an arm64 Linux machine installs it.

- **Static executables**: `khora build --target x86_64-unknown-linux-musl`
  (or `aarch64-unknown-linux-musl`) links the program, the runtime and musl
  into one statically linked file that runs on Alpine and in a `scratch`
  image. Both Linux toolchains carry both architectures' musl runtime and C
  library, so an x86-64 machine builds arm64 static programs, given `clang`
  and `ld.lld`. `--lib` is refused for a musl target. A release hello world
  is about 9 MB static, against about 10 MB dynamic. Native libraries in
  `[build] link` come from `[build] link-search` only, never the machine's
  glibc-built ones; `m`, `pthread`, `dl`, `rt` and `util` are musl's `libc.a`.

- A runtime archive built for one target is refused, by name, in a build for
  another (a stale `KHORA_RT_LIB`), instead of linking a program that mixes
  two C libraries.

- `khora build --target <triple>`, which sets `KHORA_TARGET` for the build. A
  bare family name (`linux`) is refused rather than meaning the host.

- `Raised<'er>`, a failure held as a value: one error of one of the types in
  the row `'er`, which knows which. `attempt`, and a `catch` binding over
  more than one type, give one. `Raised::type_name`, `describe` and `show`
  read it; `Raised::only` gives back the error of a one-type `Raised`;
  `raise f` sends the error on as its own type, so a `catch` after it
  matches it by type and variant. A function that raises `A + B` can be
  passed to `attempt`, `retry` and `retry_while`. One allocation per failure
  bound this way; a `catch` that names its cases allocates nothing.

- `Raised::context(f, note)` adds a note to a failure without changing what
  a `catch` sees. The note goes with the failure through `raise`, `retry`,
  cancellation and fiber joins, and `show` prints it first. A program that
  attaches no context runs the same failure paths it would without it.

- `Raised::forget` turns any `Raised` into a `Raised<Opaque>`, one type for
  failures from many places. The error keeps its type, and a `catch` over
  `Opaque` matches it by that type beside a `_` or binding arm. `Opaque`
  exists only inside a `Raised`.

- A `Raised` stays on the fiber that caught it: a `Handoff`, `Channel`,
  spawn capture or spawned body's error holding one is refused when the
  program is checked, naming the field that holds it. Send its text
  (`show()`) or its error (`Raised::only`) instead.

- A failure with context that reaches the entry point prints it after the
  type's name: `failure: processing batch 3: ShipError::Embargo(XX)`.

- `Channel::claim(jobs, abandon)` takes a value off a channel as a `Claim`,
  with `abandon` registered before anything after the take can stop. A claim
  is settled with `Claim::done`, or with `Claim::give_back`, which puts the
  value back on a channel without waiting; an unsettled claim runs `abandon`
  once on every other way out, including a cancellation and the first
  SIGTERM. Over 200 cancels at jittered moments and 1,000 cancels delivered
  right after the take, on both fiber backends, it lost no job where the plain
  `receive` loop lost almost every one.

- `Channel::offer(value)`, a send that never waits: it answers `false` when
  the channel is full or closed. It is what an abandon handler requeues with,
  because a handler runs as cleanup and a waiting send there waits forever.

- `std::crypto`: `sha256` and `sha512`; `Hmac::sha256`, `Hmac::sha512`,
  `Hmac::verify_sha256` and `Hmac::verify_sha512`, which take the key as a
  `Redacted<Array<U8>>` and verify in constant time; `constant_time_eq`;
  `Hex::encode`/`decode`; `Base64::encode`/`decode` and the unpadded URL-safe
  `encode_url_safe`/`decode_url_safe`, whose decoders accept exactly one
  spelling of each value; `pbkdf2_sha256`, whose result is `Redacted`; and
  `SecureRandom`, a capability whose `real()` handler reads the operating
  system's cryptographic generator. Not available when compiling for
  WebAssembly.

- `std::net::tls::TlsError` derives `Show` and `Eq`, as `SocketError` does:
  `"${e}"` prints a case such as `TlsError::Unreachable(example.com)`, and
  `==` compares two errors, case and contents.

- `Router::serving_at_most(n)` sets how many connections `Router::listen`,
  `listen_quietly` and `listen_tls` serve at once; 256 when it is not called.
  A connection past the limit waits in the listening socket's queue until one
  ends. A literal below 1 is a compile error, and a computed one stops the
  program at status 134 with a message naming the value.

- `Response::streamed(status, headers, producer)`: a response whose body a
  producer writes while the client reads it, through a `BodyWriter`. An
  HTTP/1.1 client is sent `Transfer-Encoding: chunked`, a chunk per write; an
  HTTP/1.0 client is sent the bytes as they are, ended by the close; `HEAD`
  is sent the headers and the producer does not run, as is a 1xx, 204 or 304,
  which have no body. A `Content-Length` or `Transfer-Encoding` among the
  caller's headers is left out. A write to a client
  that has gone raises `StreamError::Closed`, a server stopping cancels the
  producer where it waits, and either way its `Region::defer`s run.
  `StreamError::Abandoned`, or a trap, ends the body without its last chunk.

- `Sse`, server-sent events over a streamed response: `Sse::response`,
  `Sse::event`, `Sse::event_with_id`, `Sse::comment` and `Sse::text`. Each
  line of an event's data is a `data:` line of its own, and a line break in
  a name or an id is left out.

- Versions for git dependencies. `colors = { git = "...", version = "1.2" }`
  resolves against the repository's tags: `v1.2.3` for a package at the
  repository root, `<subdir>/v1.2.3` for one in a subdirectory
  (`packages/postgres/v0.5.0`); tags that are not version tags, and tags with
  build metadata, are ignored. `"1.2"` and `"^1.2"` accept 1.2.0 or later on
  the 1.x line (before 1.0 each minor is a line), `"=1.2.3"` that version,
  `">=0.5, <0.7"` the range; a pre-release only when one of the same
  release is named. The version built is the highest minimum anybody in the
  program asks for (Minimal Version Selection), never the newest tag. One
  program holds one version of a package: requirements on two lines, a
  version some `=` or range refuses, and one name from two repositories are
  errors naming every asker; a requirement written by a version that is not
  the one chosen, and so is not built, conflicts with nothing. A lockfile
  that meets every requirement is used without listing any tag, fetching by
  commit id only what the package store lacks, so `--locked` works on a
  fresh machine; otherwise the locked versions are floors. A tag
  that moved since it was locked stops the resolution, naming both commits;
  a tag whose commit's manifest names another version is refused.

- `khora update [<dependency>...]` raises each `version` requirement in
  `khora.toml` to the newest release on its line and resolves again; a newer
  release on another line is named and not taken. Naming a dependency of a
  dependency adds a requirement for it. A `rev` that names a branch moves to
  the branch's head; one naming a tag that names another commit than
  the lockfile recorded stops the update, naming both commits. A dependency
  already in `khora.lock` whose new version
  reaches more than was approved is refused until `khora approve`, and the
  refusal names the command.

- `khora install <url> --version <requirement>` writes a `version`
  requirement.

- `--offline` (or `KHORA_OFFLINE=1`) resolves without the network: tags from
  the listings an earlier resolution kept under `KHORA_HOME`, commits from
  the package store, found through an index of the commits it holds. A
  repository that cannot be reached without `--offline` has its last listing
  used, with a warning.

- `khora tree` and `khora why` show the version a requirement selected.

- `khora search <words>` finds packages in the package index by name,
  keyword or description, a name match first, and prints the `khora install`
  line for each; `--versions` adds each package's newest release, and
  `--refresh` fetches the index whatever the age of the copy. The index is a
  git repository (`https://github.com/codyspate/khora-index`, or what
  `KHORA_INDEX` names), kept under `KHORA_HOME/index` and fetched again when
  the copy is a day old; offline, or with the server unreachable, the copy is
  read and its age said.
- `khora install <name>` looks the name up in the package index and writes
  the same `git`, `subdir` and `version` entry `khora install <url>` writes
  for that package, so a manifest names the repository and never the index;
  builds never read the index. A name the index does not list is refused
  with the names close to it; an entry whose package calls itself something
  else is refused before anything is written; `--subdir` with a name is
  refused. An entry whose `git` is not a `<scheme>://` address, whose
  `subdir` leaves the repository, or whose text carries control characters
  is skipped with a note. It was refused as "not a URL".
- `khora publish [--dry-run] [--path <package>]` releases a package: it tags
  the current commit `<subdir>/v<version>` (`v<version>` at the repository
  root) and pushes the tag to `origin`. It refuses, listing every problem: a
  version the manifest at that commit does not say, uncommitted changes in
  the package, a commit `origin` has no branch for, a version already tagged
  or not newer than its line, a line not started at `x.0.0` (`0.y.0`), a
  `path` dependency, a failing `khora check`, `fmt --check` or `test`, and a
  version smaller than the public API's change since the previous release
  allows, naming each removed or changed item and the smallest version that
  would do; it prints that smallest version either way. A pre-release is
  compared with the release before it, not with an earlier pre-release, and
  a capability a public `row` gains counts as a change to it. `--dry-run`
  checks and tags nothing. A package the index does not list gets a starting
  entry printed. A pinned toolchain older than 0.5 is not handed `publish` or
  `search`; the refusal names the pin.
- `khora doc` lists a module's public `row` declarations, under "Rows".

### Documentation

- The website lists every package in the package index at `/packages`, one
  page each with its install line, newest release, license and repository,
  rebuilt daily from the index; `/packages/index.json` serves the same list.
  A new reference page, "Publishing a package", covers releases as tags,
  every check `khora publish` makes and the API comparison; "Modules and
  packages" gains "Finding packages".

- The lexical-structure reference says what a backtick literal that starts
  on its opening line keeps: its indentation, but not a closing line of its
  own. It said nothing was removed in that form.

- Documentation examples that did not compile: a `handler for Clock` written
  with a `now` operation `Clock` does not have (Reference: capabilities,
  effects, expressions), a `Fiber::join` caught on `DbError` cases that do not
  exist (Reference: concurrency), `extern fn strlen(ptr: Ptr) -> U64`, which
  disagrees with the `strlen` `std` declares (Reference: declarations, lexical
  structure), `Fiber::wait` and `nursery` calls written without their `!`,
  `String::length` in `fold_lines`'s example (it is `byte_length`), and the
  TLS and `serve_forever` examples in `std::net::http`, which left out the
  capabilities and errors their calls need.

- The cookbook's "Take work off a queue safely" example could lose jobs: it
  bumped a counter with `Shared::update` between the receive and registering
  the job, and `Shared::update` is a cancellation point. The page is written
  around `Channel::claim`, and its hand-written pattern registers the job with
  nothing in between; both are tested over 200 canceled rounds.

- Cookbook: "Sign and verify a webhook", which signs a timestamp with the body
  and refuses deliveries more than five minutes old.

- `HttpClient::real`, the retrying cookbook page and the error a timed-out
  call shows each state that `HttpClient::real()` gives a call thirty
  seconds and that `HttpClient::within(millis)` sets another deadline.

- Known limitations has a section on name lookups: how many run at once, what
  a resolver that does not answer costs, `KHORA_LOOKUP_THREADS`, and that an
  asynchronous resolver is planned with no version promised.

- Capabilities has a section, "What the permission table is, and what it is
  not": the table limits a program you trust and is not a sandbox for
  untrusted code. Grants are per program, a dependency's own table is not
  read, any code can make a real capability and the manifest refuses at run
  time, and `extern fn` is the door out, governed by the `extern` key. For
  untrusted code it points at a separate process or a container. The manifest
  reference links to it.

- Known limitations lists what the permission model leaves open, the race
  between following a symbolic link and opening it included, a grant that
  names a link and moves with it, and hard links, which are not followed.

- `std::permissions::granted` says that a `..` path is refused unless a grant
  is a bare `**`, which it was always matched under.

- The documentation of a past release links the repository's files at the
  tag it was cut from, not at `main`, so a reader of a past release's
  documentation lands on the file that release published: 131 links in the
  0.1 to 0.4 documentation. Links that mean a living document -- the
  changelog, the contributing guide, the `curl | sh` installer -- stay on
  `main`, since a reader following one of those wants today's, not the
  tag's.

- The 0.1, 0.2 and 0.3 documentation showed the `postgres` dependency at
  `rev = "main"` and `khora install` with no `--rev`, which follows a branch
  that moves ahead of the reader's compiler. Each version's pages name its
  own release tag: `rev = "v0.3.0"` and `khora install <url> --rev v0.3.0
  --subdir <dir>` in the 0.3 documentation, and likewise for 0.1 and 0.2.
  The packages page of the 0.4 and current documentation advised pinning a
  tag and then showed `khora install` without one, which writes
  `rev = "main"`; it shows `khora install <url> --rev <tag> --subdir <dir>`.

- The systemd unit on the Linux deployment page sets `SuccessExitStatus=130`.
  The page said systemd reported a stop by `SIGTERM` as clean; a Khora
  program stopped that way exits 130, which systemd records as a failure
  without that line.

- The overview says the HTTP server is second on memory in the performance
  comparison, behind the Rust control. It said first.

- The fiber internals page and `KHORA_FIBERS` say that the two fiber
  backends answer alike under cancellation and differ in scheduling. They
  said a sleeping fiber ignored a cancellation under threads, and that a
  program could not tell the backends apart.

- The 0.4 documentation carries the corrections above that are true of 0.4.0:
  the systemd unit, the memory ranking, the fiber backends under
  cancellation, and how the installation pages describe a release candidate.

- The documentation site serves `/llms.txt`, an index for AI agents, and
  `/llms-full.txt`, the whole documentation in one file, for the current
  release and for each version under `/docs/<version>/`; each page's
  Markdown source is served beside it.

- The security policy names the supported series (the latest release, with
  fixes on `main`), a 7-day acknowledgment and 14-day triage, GitHub's
  private vulnerability reporting as the channel, and that the permission
  table is a program limiting itself rather than a sandbox. It said Khora
  had not had a release.

- Traits and lexical structure say what an operator and a `${..}` hole call in
  a module that declares its own `Eq`, `Ord`, `Show` or `Hash`.

- Known limitations says that a dependency's `extern fn`s and recorded reach
  are reviewed with `khora approve`; the FFI reference says what a static musl
  build for another architecture links and that a dynamically linked cross
  build is not supported; the deployment overview says a static executable
  needs no C library; the compatibility page says what measuring the
  scheduler on Linux found, and drops a count of `unsafe` blocks that had gone
  stale.

- The cookbook has a page on streaming a response: `Response::streamed`,
  server-sent events with `Sse`, when a producer stops, what each open stream
  costs against the connection limit, and testing a producer without a
  server. "Build an HTTP service" says how to set the connection limit and
  what happens past it.

### Editor

- The VS Code extension bundled brace-expansion 2.1.4, through the language
  client's glob matching, which three denial-of-service advisories cover
  (GHSA-6j4f-fj2g-mc7p, GHSA-qhr7-859c-m2p7, GHSA-q2hr-2g5m-vwhr); the
  patterns it expands are the extension's own. It bundles 2.1.8.

- The language server, started with no folder, refuses in a file that
  calls itself `std::..` what `khora check` refuses there: a bodiless
  `attempt` is reported. It reported nothing, because with no folder a file
  was taken for the standard library's by its `module` line.

- The VS Code grammar colors `unstable` as a keyword between `pub` and a
  declaration's keyword, and nowhere else: a variable named `unstable` is
  an ordinary name.

- Completion after `value.` and after `Type::` offers the methods of that
  type, not of another type of the same name; after `AEntry::`, for
  `import a::{Entry as AEntry}`, it offers `a::Entry`'s. A method only a
  namesake declared was offered, and an alias offered nothing. Import quick
  fixes, completions from other files, a parameter rename's edits and the
  diagnostics published after an edit come in the same order on every
  request. A method two traits declare for one type is offered once, naming
  the same trait every time; which trait it named changed from one start of
  the server to the next.

## 0.4.0 — 2026-10-09

Coming from 0.3.0, read three groups of entries first.

**What stops code compiling.** A record field is private to its module
unless it is marked `pub`. Glob imports and a second `with` or `raises`
clause are removed. A bare case name in a pattern, a constructor pattern of
the wrong type and two instantiations of one error type in a row are
refused. A `Region`, a `Scope` and a `Db` stay on the fiber that opened
them, and a spawned fiber's error must be `Share`. `Fiber::cancelled` is
spelled `Fiber::canceled`. A `handler for Db` needs `query_each`, `depth`,
`savepoint`, `release` and `rollback_to`. A `khora.toml` that does not load
stops `check`, `build` and the other project commands, and three shapes
0.3.0 warned about are refused.

**Wrong answers given with nothing to say so**, fixed, so code that ran on
0.3.0 may behave differently: a `postgres` query could return another
caller's rows; `std::db::transaction` could lose writes it had answered
`Ok`; a `transaction` inside another one committed or rolled back the outer
one; a `postgres` transaction whose body ignored a failed statement was
answered `Ok` with nothing committed; the type checker let through a pattern
of the wrong type, a `catch` that yielded 0 and a `raise` that no `catch`
saw; a case name written bare in a pattern matched every value; a `catch`
arm could read a generic error's field at the wrong type; and a lambda
handed to `scoped` inside a function with a scope of its own released what
it acquired at the outer scope's end.

**Crashes a server operator meets**, each of them in 0.3.0: every `Router`
server died after about 130,000 connections; one client that reset its
connection killed the whole server with `SIGPIPE`; the `otlp` exporter
crashed every traced service after about 20,000 spans; a 31 KB request body
of nested brackets, or other long input, ran the stack out and ended the
server; and a fiber on the scheduler backend had an eighth of `main`'s
stack.

Cancellation has its own channel. A canceled fiber stops at its next
cancellation point in every function, whatever the function's `raises` row,
which changes what `SIGTERM`, `Fiber::join`, `Fiber::outcome` and `catch` do
in code with no row. On the TechEmpower tests Khora serves more requests a
second than Go on JSON, as many on Fortunes, and fewer on the two database
tests (see Changed).

### Breaking

- **A `postgres` query could return another caller's rows** (see Fixed). A
  program that ran with a receive deadline, or on a network that dropped
  reads, may have acted on answers that belonged to other queries. The
  connection that caused it is closed instead of reused, and its pool slot
  reconnects it (see the pool entry below).

- **`std::db::transaction` could lose a write it had acknowledged with `Ok`**
  (see Fixed). A `transaction` whose fiber is canceled before its body
  finishes is rolled back, including one canceled while `COMMIT` waited for
  its reply, which changes nothing if the commit ran. A `Db` handler has a
  rule to follow for it; see the `Db` handler entry below.

- **A `transaction` inside a `transaction` committed or rolled back the
  enclosing one** (see Fixed). An inner `transaction` is a savepoint: its
  writes are committed with the enclosing transaction's or not at all, and
  its failure undoes only its own writes.

- **A `postgres` transaction whose body ignored a failed statement was
  answered `Ok`** (see Fixed). It is answered `DbError::RolledBack`.

- **A bare name in a pattern that is the name of one of its value's cases is
  refused**, in `match`, `catch`, `let` and `for`, at any depth, and for
  cases with a payload as well as without. `Red => ..` over a `Color` binds
  every color; the message names the pattern to write, `Color::Red`
  (`FsError::NotFound(_)` for a payload case, and the type's module where
  the file never imported it). A bare name that is a type's *only* case, as
  in `catch { Stop => () }` over a record `Stop`, matched what the case
  would have and is refused as well: write `_`. The check is against the
  value's type, so a case added to a type later makes a binding of the same
  name an error rather than a match. A capitalized bare name that is no case
  of the value's type is refused as well: a name in a pattern that starts with
  a capital letter must be a case. The message reads like an undefined
  name and offers the nearest case, "`Color` has no case `Gren`. Did you
  mean `Color::Green`?", when one is within two edits (or a third of the
  name, if that is more); the language server offers it as a quick fix. A
  `const` written as a pattern (`FAVORITE => ..`, which binds rather than
  compares) is told to use a guard, `n if n == FAVORITE`. Bind with a
  lower-case name. 0.3.0 built all of these with an `unused-binding`
  warning at most, and gave a wrong answer (see Fixed).

- **A constructor pattern of one type, matched against a value of another,
  is refused**, at any depth, in `match`, `catch`, `let` and a pattern inside
  a tuple or record pattern: "this pattern is a `Result` case, and the value
  here is a `Big`". This includes a pattern over a type parameter ("... the
  value here is a `T`"). Where both types were held on the heap, 0.3.0 built
  the program and read the field out of the wrong constructor (see Fixed).

- **`(raise X) catch { X => 7 }` is an `Int`**, the type its arms produce.
  0.3.0 typed it as the operand's, which never finishes, so it fitted
  wherever a value was wanted and yielded 0 there (see Fixed). A use that
  fitted only because of that is refused:
  `let s: String = (raise X) catch { X => 7 }`.

- **A `raise` of a value whose type is worked out later is charged to the
  `catch`es and the row around it**, as a `raise` of a value of known type
  is. On 0.3.0 such an error went past every `catch` (see Fixed). Programs
  this refuses:
  - the error escapes a closure's `catch` and the closure is called without
    `!`: "`k` can leave this function, so the call needs `!`";
  - the value turns out to be a second instantiation of an error type the
    `catch` beside it names: "a `catch` arm handles one instantiation of a
    type, and this operand raises two; catch them with `_`, or in two
    `catch`es". A program of this shape whose other branch was the one that
    ran happened to give the right answer, and is refused all the same;
  - the value's type is never worked out at all: "the type of this raised
    value was never worked out";
  - the value turns out to be an error type that the closure's row, already
    fixed by where the closure is passed (`attempt`, `retry`, a parameter
    written `() -> Int raises Nf`), does not carry: "this `raise` sends `Dn`,
    and the closure it is in had its error row closed to `{ Nf: Nf }`, which
    does not carry it", naming where the row was fixed and suggesting an
    annotation. Another closure calling this one beside a `Dn` of its own
    does not count: the row has to carry it.

  0.3.0 built these and crashed, or, where the raising branch never ran or
  the error happened to reach a `catch` that named it, gave the right answer.

- **An error type appears in a `raises` row at one instantiation.** An arm
  that reads a field of a generic error at a type other than the one raised
  is refused; on 0.3.0 it read the wrong type (see Fixed). So is anything
  that would put two instantiations of one error type in one row, wherever
  they meet:
  - one `catch` over `(if b { fi()! } else { fs()! })`, with `fi` raising
    `Gx<Int>` and `fs` raising `Gx<String>`, when it has a `Gx::..` arm or an
    arm that binds the failure (`catch { e => .. }`), including a `_` beside
    a `Gx::..` arm;
  - a closure whose body raises both, however it is then used: called,
    passed to `attempt` or a row-polymorphic function, or given to
    `Fiber::spawn`;
  - `raises E + F` instantiated with `E` and `F` two instantiations of one
    type;
  - two *different* error types that share a name, declared in two modules
    (an `m::a::E` and an `m::b::E`), wherever the same routes put them in
    one row. An error row is labeled by the type's bare name, so the two
    collide as two instantiations do; a named arm there read one type's
    field as the other's on 0.3.0. The message says they are two types of
    one name.

  One arm reads one layout, and the program cannot say which instantiation
  arrived. Catch each where it is raised, in a `catch` around each call, or
  with a `_` arm alone.

- **A lambda handed to `scoped` or `nursery` inside a function with a
  `scope` or `nursery` of its own used the enclosing one** (silent wrong
  answer). In `fn f() with { scope: Scope }`, `scoped(fn () => work())` gave
  `work` the `scope` of `f`, not the one `scoped` opens, so what `work`
  acquired was released when `f`'s caller's scope ended rather than when
  that `scoped` did. The capability `scoped` or `nursery` hands its lambda
  is the lambda's own, and a binding of that label outside the lambda does
  not shadow it. A capability the lambda writes by name, `scope.defer(..)`,
  is the binding of that name in scope where the lambda is written, as any
  name is.

- **On the scheduler backend, a finalizer could be skipped** (see Fixed). A
  program on `KHORA_FIBERS=scheduler` whose cleanup was silently skipped
  under load runs it.

- **A record field is private to the module that declares its type, unless
  it is marked `pub`.** Outside that module a private field cannot be read,
  assigned, named in a literal or an update, or bound in a pattern, and a
  value with any private field can only be built by its own module. A
  wrapper's value follows the same rule: `type Port = Int;` can be built with
  `Port(n)` and opened with `match p { Port(n) => .. }` only in its module,
  and `type UserId = pub Int;` opens one to everybody. A case's payload is
  always public. `derive(Decode)` is refused on a `pub` type with a private
  field, because it would build one from input without calling anything that
  checks. `pub` written in a row, on a case's payload or on an effect's
  operation is a syntax error, and so is `mut` written in a row, which was
  accepted and ignored.

  **The migration.** For each error `khora check` reports:
  - a record other modules read or build, with nothing to keep true (a
    request body, a report, a settings record): write `pub` before each
    field other modules use, as in `pub type Point = { pub x: Int, pub y:
    Int };`. Its `derive(Decode)` then compiles unchanged;
  - a record whose constructor checks something: keep the fields private and
    call the constructor and getters from outside. For a `derive(Decode)` on
    one, write `impl Decode for T` with `Schema::try_map` over the checking
    function;
  - an identifier wrapper built from other modules: `type UserId = pub Int;`;
  - a test in a separate `module foo_test;` that reads `foo`'s private
    fields: move it into `foo` as a `test` block, which is inside the module,
    or test through `foo`'s functions.

  In `std`, `Decimal`, `Map`, `Vector`, `Date`, `Time`, `Offset`,
  `std::net::http::Connection`, the iterator adapters `Mapped`, `Filtered`
  and `Taken`, the TLS handles and `Dict`'s `Least` keep their fields
  private. `Date::year`, `month` and `day`, `Time::hour`, `minute`, `second`
  and `milli`, `Offset::minutes` and `Decimal::scale` read them. Every field
  of `std`'s other public records is `pub`. In `postgres`, `Connection`'s
  fields are private; `transaction_depth` and `set_transaction_depth` in
  `postgres::conn` read and write the one piece of state `postgres::db`
  keeps there. `postgres::pool`'s `Pool` keeps its fields private; its
  `Health` and `Reconnect` records have every field `pub`, and
  `idle_count` counts the connections waiting to be lent.

  A record update, `{ ..base, field: value }`, whose base is a type
  parameter is refused: a type parameter is not a record, whatever it is
  instantiated at. One whose base is an unannotated lambda parameter is
  checked once the parameter's type is known, with the same rules as any
  other update, and one whose base's type is never known asks for an
  annotation. A value there that needs the field's type to be typed -- an
  integer literal for a `U8` field -- needs an annotation, because the
  field's type is not known yet when the value is. On 0.3.0 both kinds
  type-checked with none of their fields checked, so a field that did not
  exist, or a value of the wrong type, compiled.

- **A `Region` or `Scope` stays on the fiber that opened it.** Neither is
  `Share`: a fiber's body cannot capture one, a channel cannot carry one, a
  `Shared` cell cannot hold one, a fiber cannot answer or raise one, and a
  handler for another effect cannot capture a `scope`. So every finalizer runs
  on the fiber that deferred it. On 0.3.0 a child could defer a finalizer
  over a `mut` record into its parent's scope, and the parent's release could
  run it while the child was still writing the record: a data race on its
  fields, and a use-after-free when the child replaced a field the finalizer
  was reading. `Region::root()` and `Scope::root()` belong to the program's
  own fiber, and a spawned fiber that calls either stops with a fatal error
  (exit 134). A `test` or `bench` block has a root region of its own,
  released when that block ends. A region whose last reference goes on a
  fiber that did not open it stops the program with a fatal error too,
  rather than running its finalizers there.

  **The migration** is one line: a child that acquires something is given a
  scope of its own, `Fiber::spawn(fn () => scoped(work))`, instead of being
  handed its parent's. A lambda works as well,
  `scoped(fn () => work(connection))`, and so does a named function whose
  body calls `scoped`. What it acquires is released when the child's `scoped`
  ends. A resource that has to outlive the child is a shareable one (a pool,
  a channel, a `Shared` cell): acquire it in the parent and hand the value
  in. The refusal names the fix.

- **A `Db` stays on the fiber it was installed on.** A fiber spawned inside
  a `with_db` body cannot use that body's `db`; it takes a lease of its own,
  `Fiber::spawn(fn () => with_db(pool, work))`, and the refusal says so, at
  the use inside the fiber and with the line of the spawn. A `Db` cannot
  travel through a channel, a `Shared` cell, a certified closure or another
  effect's handler either. In exchange a `Db` handler may capture a record
  with `mut` fields, which is what lets a pool lend the borrower its
  connection. The rule is by name, so a module's own type called `Db` is
  held to it too.

- **A spawned fiber's error must be `Share`, as its answer must.** Every error
  in the `raises` row of a body handed to `Fiber::spawn` is held to `Share`,
  so raising a record with a `mut` field, an `Array` or a `Map` out of a
  fiber is refused at the spawn. `join` and `outcome` hand the raised error
  to whoever joins, and two fibers could join one handle: one wrote the
  error's fields while the other read them. `Fiber::outcome` and
  `nursery.adopt` take the same handle, so the spawn covers them. A
  `SharedFn::of` closure's error is not held to it, because it is raised on
  the caller's own fiber, and neither is a `test` block's. **The
  migration:** raise an error without `mut` fields, or with the data the
  joiner needs copied into immutable fields; a `Region` or `Scope` in an
  error is refused as before, with the message that names `scoped`. The
  error is judged by its own declaration, also when the spawning file never
  imports it: a body raising `ChildFailed` through `nursery` crosses without
  `ChildFailed` being named. For that, a file sees the declarations of the
  types an imported function's signature names, as it sees those an imported
  type's fields name. It sees them only to judge them; they are not in scope.

- **A capture whose type is settled after `Fiber::spawn` or `SharedFn::of`,
  or after the `handler for` that captures it, is held to `Share`.** A
  program where one such capture ends up a record with a `mut` field, or a
  `Region`, compiled and shared it between fibers; it is refused (see
  Fixed), as the same capture is when its type is known at the spawn.

- **Every function can be canceled, whatever its `raises` row.** A loop, a
  recursive call, a blocking operation or a call to a function that reaches
  one is a cancellation point in a function with no row, as it always was in
  one with a row. On 0.3.0 a fiber with no row ran to its end after a cancel;
  it stops, runs its finalizers, and is reported stopped:
  `Fiber::canceled` answers `true` and `Fiber::outcome` answers `Stopped`
  for such a child, where 0.3.0 answered `false` and `Answered` with whatever
  it had computed so far. A `main` with no row that reaches a cancellation
  point is stopped by the first `SIGTERM` or `SIGINT`, runs its finalizers
  and exits 130; on 0.3.0 it died at once, with status 143 and no
  finalizers.

- **`Fiber::join` on a stopped child stops the joiner**, whatever the child's
  row. On 0.3.0 a child with no row handed its joiner an answer it never
  computed. Use `Fiber::outcome` to get an answer if there is one without
  being stopped, or `Fiber::wait` to wait without asking for one.

- **`catch` never sees a cancellation**, `_` arm included, in any function.
  On 0.3.0 a total `catch` in a function with no row either handed back a
  zero nobody computed or, where the answer was a boxed value, ended the
  process with status 134. The cancellation passes through, finalizers run,
  and the fiber stops.

- **A fiber canceled before it starts does not run.** Its body checks for a
  cancellation as it is entered, so none of its statements run.

- **A `Shared::update` or `modify` change function that is stopped leaves the
  cell unchanged.** A change function runs to its end after a cancel. One
  that comes back stopped, because a `Fiber::join`, `wait` or `outcome`
  inside it was stopped, stores nothing; 0.3.0 stored a zero or a null.

- **`Channel::send` and `Channel::receive` lose `raises 'er`.** A closed
  channel is already the `Option` or `Bool` they return, and the row existed
  only to give a cancellation somewhere to go. A call needs no `!` --
  `Channel::receive(jobs)` -- and a leftover one is accepted.

- **Names are spelled in US English.** Every public name with a British
  spelling is renamed, with no alias for the old spelling:
  - `Fiber::cancelled` → `Fiber::canceled` (`std::core`);
  - `khora release --notes` writes its section as `## Behavior changes`
    (was `## Behaviour changes`).

  Diagnostics, documentation and the standard library's doc comments use
  US spelling throughout: color, behavior, canceled, initialize, recognize,
  analyze, license. No manifest key, lint name, CLI flag, environment
  variable or diagnostic code had a British spelling, so none is renamed.

- **A `std::db::Db` handler has five more operations, and its `rollback`
  must accept being called when no transaction is open.** A
  `handler for Db { .. }` written for 0.3.0 does not compile until it has
  `query_each`, `depth`, `savepoint`, `release` and `rollback_to`, and the
  error names the gap.
  - `query_each(sql, sets)` runs one statement once per set of values and
    answers what calling `query` once per set would, in order, one answer
    per set. A handler over a driver that can pipeline writes every set
    before it reads a reply, so twenty lookups are one exchange with the
    server instead of twenty; the `postgres` package's handler does, with a
    `Sync` after each set, so each set runs in its own implicit transaction
    and fails alone. A handler that cannot pipeline calls its own `query`
    once per set:
    `query_each: fn (sql, sets) => List::map(sets, fn values => my_query(sql, values))`.
  - A handler keeps how many transactions are open on its connection and
    answers `depth` with it; `transaction` opens a savepoint instead of a
    transaction when it is above 0. `rollback_to` is called for a savepoint
    that was never opened when a cancel lands before `SAVEPOINT` went out,
    and must answer `Ok` without undoing anything then. A handler that does
    not support nesting still answers `depth` truthfully (1 between `begin`
    and its `commit` or `rollback`, 0 otherwise) and refuses `savepoint`; a
    nested `transaction` is then answered with that refusal instead of
    opening a second transaction.
  - `transaction` registers its rollback before it sends `BEGIN`, so a
    cancel that lands before the `BEGIN` goes out, or while `COMMIT` waits
    for its reply, is followed by a `ROLLBACK`. A handler must answer `Ok`
    then; one that answers `Err` is told `broken`, and a pool built on it
    drops the connection. PostgreSQL answers a stray `ROLLBACK` with a
    warning, which the `postgres` package reads as `Ok`. The rollback of a
    body that failed runs as cleanup, which a plain cancel does not
    interrupt, so a handler whose rollback blocks is waited for.

- **A `postgres` pool reconnects the connections it loses, checks each one
  before lending it, and lends the connection itself.** A connection whose
  reply was cut off, that `std::db` called `broken`, that the server closed
  while it sat idle, or that an `abort` left inside a transaction, is closed
  and reconnected by its slot, with exponential backoff from 50 ms to a 5 s
  cap, with jitter, for up to 30 s. Callers wait for it rather than being
  lent it. A connection that opens and then fails its check before it is
  ever lent counts as a failed attempt on the same schedule, so a server
  that admits connections and spoils each one is retried on the backoff and
  not as fast as a slot can connect. The 30 s counts time spent
  reconnecting, not the time a connection sat open: one left idle for
  longer and then closed by a server restart is retried on the backoff like
  any other. A connection that cannot be reconnected in that time leaves the
  pool and retries every 30 s, and rejoins when it connects. A pool with no
  connection live or reconnecting answers `with_db` at once with
  `Disconnected` and the reason the last attempt failed, including callers
  that were already waiting. In 0.3.0 a connection the server closed stayed
  in the pool and every lease on it was answered `Disconnected` until the
  pool closed, and a connection that never opened answered every request
  with the reason.

  `with_db` receives a connection over a `Handoff`, checks it on the
  borrower's fiber (one the server reset while it sat idle, one mid-reply
  and one inside a transaction are never lent; one the server sent a
  notification, a notice or a parameter change is lent as it is), and
  installs `postgres::db::direct(c)`, a `Db` that writes the socket and
  reads the reply on the borrower's own fiber. A statement costs no channel
  round trip and no fiber switch. The connection goes back when `with_db`
  returns, however it returns, and every reply still arriving on it -- one
  per set of a `query_each` batch whose borrower was canceled part-way -- is
  read by its slot before it is lent again. `serve` and `over` keep the
  serving-fiber `Db` for one connection shared by several fibers.

  `open` therefore returns a pool that lends nothing until a connection
  opens. `open_with` takes a `Reconnect` plan: its `fast` schedule, its
  `slow` interval (`None` to stay out for good), and a `handshake` bound in
  milliseconds (10 s by default), after which a server that accepted the
  connection and has not finished the startup exchange counts as a failed
  attempt. `Reconnect::never()` makes one attempt and no retry. `health`
  reports how many connections are live, reconnecting and down.
  `postgres::db::Work` has a case for each new `Db` operation, so code that
  matches on it must follow.

- **`Response::json` writes a derived record's keys in the order the type
  declares them, not sorted.** It built a `Json` object, a hash table, and
  sorted its keys on every call; it writes the record straight to text, so
  `{ zebra: Int, apple: String }` goes out as `{"zebra":..,"apple":..}` and a
  `Rejection` as `{"path":..,"message":..}`. Declaration order is the one the
  author chose and costs nothing to keep. A `Map` and a `Json` object are
  written sorted by key, as is anything through `Raw::to_json`. `Encode`
  gains `encode_json`, with a default, so hand-written impls compile
  unchanged. A two-field record took 51 allocations to encode and takes 9.

- **`std::json::parse` refuses a document nested deeper than 512 levels.**
  A document of 513 levels or more parsed when the stack held it (about
  15,000 levels in a debug build on an eight-megabyte stack) and is a
  `JsonError` whose `expected` is "at most 512 levels of nesting". Listed
  here because a program that read such documents gets an error for them:
  `parse_with_depth(text, limit)` takes another limit, at about 620 bytes of
  stack a level in a debug build and 200 in a release one. See Fixed for why.

- **`std::net::socket::receive_now` answers `-1` only when nothing has
  arrived yet**, and a lower number when the read failed. A caller that
  treated every negative as "nothing yet" can tell a reset connection from a
  quiet one with `nothing_yet`; a caller that stops on any negative is
  unaffected.

- **Glob imports are removed.** `import a::b::*;` is a syntax error. Name
  what the file uses: `import a::b::{X, Y};`.

- **At most one `with` clause and one `raises` clause, `with` first.**
  `raises A raises B`, `with {..} with {..}` and `raises E with {..}` are
  syntax errors, in a signature and in a function type. 0.3.0 accepted a
  second clause and ignored it, which surfaced as an error about a correct
  line elsewhere (a `raise` "not raised", a capability "not in scope").
  Write one row, `with { a: A, b: B }`, and one union, `raises A + B`, in
  that order.

- **A name imported twice is refused**, with both imports named:
  `import a::{f}; import b::{f};` or two `as` aliases that give one name.
  0.3.0 used whichever import came first, so swapping two `import` lines
  changed which function the program called. Keep one import, or rename one
  with `as`. The same item imported twice is not an error.

- **A `khora.toml` that does not load stops `check`, `build`, `run`, `test`,
  `bench` and `fmt`**, with the file, line and key that are wrong. On 0.3.0,
  given a path to a project from outside it, these commands went on with the
  default lint levels and formatter settings, so one bad `[lints]` entry --
  a level spelled `"loud"`, a table without `level` -- turned every `deny`
  beside it into a `warn`, and `khora check` passed the program the manifest
  said must fail. Fix the entry the message names. The language server keeps
  running on the defaults, and reports the manifest as an error on the line
  to fix.

- **Three `khora.toml` shapes that 0.3.0 warned about and ran are refused**,
  because lint groups give them a meaning. Each stops `check`, `build`,
  `run`, `test` and `bench`, naming the file and the key:
  - a lint group written as a string, `idiomatic = "warn"` under `[lints]`.
    A group is always a table: write `[lints.idiomatic]`, with
    `level = "warn"` under it if you want one level for every lint in it;
  - a group named for a package, `"acme::strict"`, as a string or as a
    table under `[lints]`. Groups published in packages are not supported
    yet: copy the group file into the project and declare it under
    `[lint-groups]`;
  - a `[lint-groups]` entry whose file is missing or does not parse. 0.3.0
    ignored the whole table as an unrecognized key. Point the entry at the
    group file, or delete it.

- **A `with` clause that names two instantiations of one capability type
  under the type's own name** (`with Box<Int> + Box<String>`) is refused.
  0.3.0 kept the first and dropped the second without a word.

### Fixed

- **`khora release --minor` and `--patch` refused a workspace whose toolchain
  pin matched its package version.** Both fields carried the same `version =`
  text, so the writer found two matches and stopped. It selects only the
  `[workspace.package]` entry and leaves the toolchain pin untouched; the
  workspace must update its pin separately when adopting the new compiler.

- **On the scheduler backend, fibers sharing a `Shared` cell could hang.** A fiber
  waiting for the cell blocked its worker thread while the lock holder needed
  that worker to run. A long change function preempted while holding the cell
  could hang on one, two or four CPUs when enough fibers contended; a change
  function waiting on a channel could hang on one CPU. Cell waiters give their
  workers back instead. `Shared::update` and `Shared::modify` also stop waiting
  when canceled, without running the change function. Threads not running as
  scheduler fibers still wait on their own threads. 0.3.0 had the same hang.
- **A delayed cell wake could shorten a shielded cleanup sleep.** If a lock
  release chose a waiting fiber just as it was canceled, the wake could arrive
  after that fiber began a later sleep and end it before the deadline. A sleep
  checks its absolute deadline after every wake; ordinary cancellation still
  ends an unshielded sleep promptly.

- **A `postgres` query could return another caller's rows.** When a read
  failed partway through a reply, the caller was told `Disconnected`, but the
  connection went back into service with the rest of that reply still
  arriving on it. The next query on the connection read the old reply as its
  own, and every query after it got the answer to the one before: in one
  soak, 100 of 300 answers were wrong. In 0.3.0 this needs a read to fail in
  the middle of a reply, on either fiber backend: a receive deadline shorter
  than a slow reply is enough, and so is any other failed receive. A
  connection whose reply is cut off is closed and never used again, and its
  caller and anybody queued on it get `Disconnected`.

- **`std::db::transaction` could lose a database write it had acknowledged
  with `Ok`.** A fiber canceled just after `transaction` sent `BEGIN` (while
  it waited for the server's answer, or on its way into the body) stopped
  without rolling back, so its connection went back to the `postgres` pool
  inside an open transaction. The next caller to borrow that connection ran
  its statements inside the leftover transaction: an autocommit `insert` was
  answered `Ok`, then rolled back when that transaction ended, and the row
  was gone. Against a real server, with fibers canceled 1 to 4 ms into a
  loop of transactions, 0.3.0 left the connection inside a transaction after
  about half of the cancels, on both fiber backends, and lost acknowledged
  writes in every run. `transaction` registers its rollback before it sends
  `BEGIN`. A cancel that lands while `COMMIT` waits for its reply also rolls
  back, which changes nothing if the commit ran and ends the transaction if
  it did not, and the rollback of a failed body runs as cleanup, so a cancel
  cannot cut it short.

- **A `transaction` inside a `transaction` gave answers that disagreed with
  what was committed.** Both sent `BEGIN`, which PostgreSQL only warns about
  inside a transaction, so the inner `COMMIT` committed the outer body's
  writes and the inner `ROLLBACK` undid them. An outer body that failed after
  an inner one succeeded was answered `Err` with every row committed; an
  outer body that carried on after an inner one failed was answered `Ok`
  with its own earlier writes gone. An inner `transaction` is a savepoint: its
  `Ok` keeps its writes for the enclosing transaction to commit, and its
  `Err`, a raise or a cancel undoes only its own writes, after which the
  enclosing body can carry on and commit. A cancel in an inner body undoes
  the inner savepoint and then the enclosing transaction, and so does
  `Fiber::abort`. Two fibers sharing one `postgres` lease that run
  `transaction` at the same time could have a row committed for a
  `transaction` that answered `Err`; the driver refuses an operation for a
  level its connection is not at, so one of them is answered `Err` and
  nothing it wrote is kept. Fibers sharing a lease should not do this.

- **A `postgres` transaction was answered `Ok` when nothing had been
  committed.** A body that ran a statement which failed, ignored the
  failure and returned `Ok` had its `COMMIT` answered by PostgreSQL with a
  rollback and no error, and the driver reported that as a commit. The
  caller is told `RolledBack`. Inside an inner `transaction`, PostgreSQL
  refuses the savepoint's release instead; the inner body is told
  `RolledBack`, its writes are undone, and the enclosing body carries on.

- **A case name written bare in a pattern matched every value.** A bare name
  in a pattern binds, so `match c { Color::Blue => "cool", Red => "warm" }`
  answered `warm` for `Color::Green`. Unless an arm after it was left
  unreachable, the only thing said was that `Red` was never read, and that
  went away once the arm read it. A `catch` of the same shape,
  `load(n)! catch { LoadError::Broken(_) => 1, Missing => 2 }`, built a
  binary that died with `Illegal instruction`. Both are refused at the name
  (see Breaking).

- **A constructor pattern was never checked against the type of the value it
  matched.** In 0.3.0, `match o { Option::Some(Result::Ok(v)) => .., _ => .. }`
  over an `Option<Big>` built, ran, and read `v` from the `Some`'s layout,
  printing an answer with nothing to say it was wrong; so did the same
  pattern inside an error's `catch` arm (`Ng::A(Option::Some(Result::Ok(v)))`
  over `type Ng = | A(v: Option<Big>)`). Where the value was an `Int` --
  `match 3 { Option::Some(v) => v, _ => 0 }`, or an `Option` pattern over an
  `Int` field of an error -- and for a generic error's arm, the compiler
  itself crashed. Each is refused, with the two types named (see Breaking).

- **A `catch` whose operand always raises yielded 0.** In 0.3.0,
  `(raise F::W) catch { F::W => 7, .. }` used as a function's result or an
  argument gave 0, and a `let` of it was refused; with an `if` around the
  `raise` it gave 7. It gives what the arm produces, in every position,
  including a block that ends in a `raise`, a nested `catch`, and a `raise`
  in every branch of an `if` or `match`.

- **An error raised through a value whose type was worked out later escaped
  every `catch`.** In 0.3.0, `raise e` with `e` a closure's parameter, beside
  a call the `catch` handled, was charged to nothing: the error went past the
  `catch`, and the program ended with status 130 and nothing printed, or with
  "khora: the stack ran out" and status 139. The raise is charged like any
  other, so the `catch` handles it or the closure's row carries it to the
  caller.

- **A `catch` arm could read an error's field at the wrong type.** Over an
  error `Gx<Int>`, the arm `Gx::X(s, v) => String::byte_length(v)` compiled
  and read the `Int` as a `String`, ending the process with a segmentation
  fault. The arm's fields have the types of what was raised, and that arm is
  refused. The same held for an arm that binds the failure (`catch { e => .. }`)
  and for `attempt`, over an operand that raised two instantiations of one
  error type: one was read at the other's layout, printing a pointer as a
  number or ending with a segmentation fault. Those operands are refused (see
  Breaking).

- **A lambda handed to `scoped` inside a function with a `scope` of its own
  released what it acquired at the outer scope's end** (see Breaking).
  `scoped(fn () => work())` there released when the enclosing function's
  caller's scope ended, after the line following `scoped`. It releases when
  that `scoped` ends, as `scoped(work)` does, and
  `Fiber::spawn(fn () => scoped(fn () => work()))` compiles there and
  releases on the child.

- **A fiber could capture a `mut` record through a type settled after the
  spawn.** In
  `let go = fn x => Fiber::spawn(fn () => { let _k = x; 3 }); go(h)`,
  `x`'s type was not yet known at the spawn and passed the `Share` check;
  `go(h)` then made it a record with a `mut` field, and the child and the
  parent shared it with nothing said. The same held for `SharedFn::of`, and
  for a `mut` binding captured while it still held `List::Nil`, and for a
  `handler for` operation's captures: `fn x => handler for Log { record: fn
  (..) => { let _k = x; () } }`, called with a `mut` record, gave a
  shareable handler holding it, which a spawned fiber then logged through.
  Every capture is asked again once the function's types are settled, and
  refused with the message a capture known at the spawn, or at the
  handler, gets. A capture whose type nothing ever settles has no value to
  cross; `khora build` refuses the program because the closure's type was
  never pinned down.

- **On the scheduler backend, a finalizer that blocked kept the next fiber's
  finalizers from running.** A fiber whose cleanup was parked (a `receive`
  nobody answers, say) left its worker's release queue open, and every
  release the next fiber on that worker made waited behind it forever: its
  own finalizers never ran, a canceled parent's child was never told to
  stop, and none of it was freed. The fiber still reported that it had
  finished. On the thread backend, a region released inside a finalizer
  waited for that finalizer to return.

- **A `Router` server died of a segmentation fault after about 130,000
  connections.** `Router::listen`, `listen_quietly`, `listen_tls`,
  `serve_forever` and `serve_secured` took each next connection by a call that
  kept its stack frame, so a server on an 8 MB main stack crashed after
  roughly 130,000 connections over its life, however few were open at once
  and on either fiber backend, with nothing on stderr. For a busy service
  whose clients do not keep connections alive, that is minutes. The accept
  loops are loops: a server accepts any number of connections.

- **One client that reset its connection could kill a whole Khora server.**
  After a peer's RST (a killed browser tab, a load balancer, `kill -9`), the
  server's next write to that connection raised `SIGPIPE`, whose default
  action ended the process on Linux and macOS, on both fiber backends. Every
  other client lost its connection with it. A write to a reset connection
  fails like any other failed write: `std::net::socket::transmit` returns a
  negative number, and the server goes on serving. Only sockets are
  affected: a program whose output is piped into `head` still stops on
  `SIGPIPE`, as Unix programs do.

- **Long input ran the stack out in `std` and in the OpenTelemetry
  exporter.** Each function below took its next item by calling itself, Khora
  does not promise tail calls, and so each kept a stack frame per item for as
  long as its input ran. On the default eight-megabyte stack, which is also a
  fiber's:
  - `std::fs`: `fold_chunks` and `fold_lines` ended the process on a file of
    about 4 GB; `fold_lines` on a 64 KiB stretch of 40,000 short lines, and
    there it also held memory in the square of the line count -- about 2 GB
    for a chunk of blank lines; `read_dir` on a directory of 52,000 entries;
    `file_name`, `parent`, `extension` and `stem` on an 88 KB path.
  - `Env::arguments` with 112,000 arguments.
  - `std::json`: `parse` on 130,000 bytes of whitespace or digits in a row,
    an array of 52,000 elements or an object of 37,000 members; `encode` on an
    array of 75,000 or an object of 47,000; `quote` on a string with 65,000
    characters to escape. A router raised to `Router::holding(1048576)`
    accepts any of these in one request.
  - `std::net::http::matches`, and so every routed request, on a path of
    87,000 `/` -- 87 KB, which such a router also accepts.
  - The permission checks behind every file, environment and network
    operation, on a path or host of 87,000-130,000 bytes.
  - `String::chars` and `String::char_length` on 87,000 and 104,000
    characters, and `Float::of_string` on 87,000 digits.
  - A `Map` whose keys share one bucket, at about 2,600 such keys under a
    256 KB stack: one lookup, insert or growth walked the bucket a frame per
    entry. Integer keys that differ only in their top sixteen bits all land
    in one bucket.
  - `packages/otlp`'s exporter, after about 20,000 spans: the fiber that
    batches them took each report by calling itself, so every traced service
    crashed after minutes to hours.

  All of them are loops, and each is tested with 20,000 items (10,000
  arguments, and 100,000 spans) under a 256 KB stack, where the recursive
  version died at between 1,100 and 3,900. Nesting is the one shape left
  that takes a frame per level, and `parse` limits it; see the next entry.

- **A JSON document of nothing but `[` ended the process.** `std::json::parse`
  took a stack frame per level of nesting with no limit, so 15,375 `[` -- 31
  KB -- ran an eight-megabyte stack out, and any service that parsed a
  request body under a `Router::holding` of 32 KB or more could be stopped by
  one request. `parse` refuses nesting deeper than 512 levels with a
  `JsonError` at the bracket that opens level 513, whose `expected` is "at
  most 512 levels of nesting"; a megabyte of `[` is that error. `Raw::of_json`,
  `Raw::to_json`, `Raw::json_text` and derived `Decode` walk what `parse`
  produced, so the limit covers them. `encode` and `Show for Json` have no
  limit: a `Json` deeper than 512 is one the program built.

- **A fiber could recurse less deeply than `main`, and how much less depended
  on the backend.** A recursive walk of twenty thousand list cells finished in
  `main` and on a thread fiber and crashed on `KHORA_FIBERS=scheduler`,
  because the stacks were eight, two and one megabytes. A fiber's stack is
  eight megabytes on both backends, the same as `main` with a default
  `ulimit -s`; idle fibers cost the same memory as before, because a stack is
  committed only as it is used. On Windows an executable's main thread has
  eight megabytes too, where it had the linker's default of one.

- **Running out of stack off `main`'s own path ended the process with no
  message.** "khora: the stack ran out" was printed only for an overflow on
  the main thread. An overflow on a fiber or in a `khora test` block ended
  the process with a bare signal and empty stderr, on Linux and macOS, as
  did one on Linux on the main thread while it started a fiber or ran
  another program. The last is how a server whose main thread overflowed
  died, at every stack size from 256 KB to 8 MB, on the default fiber
  backend. Each of these prints the message. The runtime checks for 16 KB
  of stack before each thread or process it starts and, when that is not
  there, stops there with the message, so a program that had between 2 and
  16 KB left at that point stops at it where it survived the start on 0.3.0.

- **On the scheduler backend, a fiber reading or writing a file could wait
  forever once the blocking pool's queue had filled.** File-system calls run
  on a bounded pool of threads, and a fiber that finds the pool's queue full
  waits for a slot. A waiting fiber woken by something else -- canceled, for
  one -- kept its place in the line for slots, so the next slot that came free
  went to it rather than to the fiber behind it, and that fiber was never
  told. With nothing more queued, it waited with the pool idle. A fiber
  gives up its place whenever it is woken, and waits again at the back if
  there is still no room.

- **On the scheduler backend, a fiber preempted while holding a `Shared`
  cell's lock could hang the program on a busy pool.** Inside
  `Shared::update`'s change function, a fiber that yielded at a loop, or
  waited on a channel, kept the cell locked and went back onto its own
  worker's queue. If the next fiber that worker ran read the same cell, the
  worker's thread blocked on the lock, and while every other worker had work
  of its own none of them looked at that queue, so the holder never ran again.
  A busy worker takes work from a worker that has not started a fiber in
  about thirty-one of its own turns, so the holder is found and the cell
  released. That needs one worker whose thread is not blocked: with one
  worker, or when every worker's thread blocks on the same cell, the program
  still hangs.

- **On the scheduler backend, a fiber waiting on a `Channel` could lose the
  value it was woken for to a fiber that had not waited, over and over.** A
  send woke a waiting receiver, but another fiber that ran first and called
  `receive` took the value, and the woken one went back to waiting. A
  connection pool's waiters are exactly that line. A value sent to a waiting
  receiver is that receiver's; only values beyond those go to whoever asks
  first. A receive or poll from a thread that is not a fiber still takes any
  value, and the fiber it was meant for waits again. Measured on this
  release's TechEmpower server before and after the fix, scheduler backend,
  one CPU, 64 connections and 16 database connections: `/db`'s
  99th-percentile latency went from 50-97 ms to 3.5-5 ms against a median of
  3 ms, with the same throughput, and Fortunes' from 13-18 ms to 6-7 ms.

- **A `postgres` pool lost a connection when a fiber waiting in `with_db` was
  canceled just as a connection reached it.** The connection was handed over,
  and the fiber stopped before its return to the pool was arranged, so nothing
  gave it back. Each such cancel shrank the pool by one for good; once it was
  empty, every `with_db` and `Pool::close` waited forever. A service whose
  request timeouts cancel handlers meets this under load. A borrower stopped
  by `cancel`, `abort` or `cancel_within` anywhere in `with_db` -- waiting,
  holding the connection, mid-statement, inside a transaction's `ROLLBACK` --
  gives its connection back, on both fiber backends, and a caller stopped
  while it was being told the pool is down leaves the next caller to be told
  the same.

- **A socket write bigger than the socket's send buffer went out only in
  part.** That is about 2.6 MB on Linux over loopback. A write sent what
  fitted in the kernel's buffer and reported that count, and every write in
  `std::net::socket` took any count that was not negative as the whole
  message. A `postgres` statement that size hung: the driver sent the first
  part, the server waited for the rest, and the driver waited for the
  answer, forever or until a receive deadline ended it with
  `Disconnected`. An HTTP response that size, written to a client that read
  it slowly, could be cut short with nothing reported. Both fiber backends.
  `transmit` and `transmit_bytes` send every byte or report a failure.

- **On the scheduler backend on Linux, a connection could go unanswered
  forever after a receive deadline expired.** A wait that ended at its deadline
  left its socket recorded as watched. When that connection was closed and a
  new one was given the same descriptor number, the new connection's data
  was never reported, and the fiber waiting for it never woke. An expired
  wait is forgotten along with its socket.

- **A commit that lost its connection said only "disconnected".** The
  `COMMIT` may have run on the server before the connection went, so a caller
  that read the error as "not committed" and retried could apply the
  transaction twice. The error is still `DbError::Disconnected`, and its text
  says it is not known whether the transaction committed.

- **`let p: Pt = {};` passed `khora check`.** An empty record literal where a
  record with fields was expected (an annotation, a return type, an argument)
  got no error from the checker, the editor or `khora check`. `khora build`
  then refused a record held inline with "`x` was not given", and built one
  held behind a pointer -- any record with a `String`, a `List` or more than a
  few fields -- with nothing in the missing fields, so the program crashed on
  the first read of one. The literal is refused at the `{}` with "this `Pt`
  is missing `x`", once per missing field, by `check`, `build` and the
  language server alike.

- **A closure chosen by `if`, `match`, `loop` or `catch` crashed when it was
  called**, with "the stack ran out", on both fiber backends. In 0.3.0,
  `let k = if c { k1 } else { k2 }; k(x)` built and died at the call,
  whatever `k1` and `k2` raised, and whether they were lambdas, named
  functions or fields of one record. A function whose body ended in such a
  choice (`fn pick(c: Bool) -> (Int) -> Int { if c { .. } else { .. } }`)
  was refused as a body that "does not produce" its return type, or, with a
  `raises` row, built and crashed when called. A choice called on the spot,
  passed straight to a function or discarded stopped `khora build` itself
  with an internal error. A closure chosen this way and never called was
  never freed. The chosen closure is the value of the expression.

- **A canceled `clock.sleep`, `accept`, `recv` or `send` ran the caller's
  next statements.** The call came back early, as it should, and the code
  after it carried on as though the call had succeeded. The fiber stops at
  the call. `clock.sleep` is woken by a cancellation on the thread backend as
  well as the scheduler.

- **A cancellation was lost after a nursery's wait and inside a change
  function.** A cancel that arrived while a nursery was collecting its
  children, or while a blocking call inside `Shared::update` or `modify` was
  waiting, let the fiber run on to its end and report that it had not been
  canceled.

- **A bounded nursery's `adopt`, waiting for room, could not be canceled.**
  The fiber waited until an older child finished, then ran on and reported
  that it had not been canceled.

- **A loop whose only way round was `continue` could not be canceled.** In a
  function with a `raises` row, a `while`, `loop` or `for` that went round
  only by `continue` never checked for a cancellation, and ran to its end.

- **`Fiber::outcome` could end the process with "refcount is already zero"**
  (status 134) on a fiber that can fail whose answer is held inline and owns
  a counted field -- a small record holding a `List` or a `String`, say. The
  answer was freed twice.

- **A `Shared` cell holding a record, or an enum laid out flat, whose fields
  include a `String`, `List` or other counted value ended the process after it
  was read.** `Shared::get`, the value `Shared::update` hands back, and the
  value a change function is given under `update` or `modify` each left the
  reader and the cell sharing one reference, and the process aborted with
  "drop of an object whose refcount is already zero" once both let go.
  Setting `KHORA_UNBOXED=0` avoided it.

- **Joining twice a fiber that failed with a small error holding a `String`
  ended the process** with "drop of an object whose refcount is already zero"
  (status 134), on both fiber backends. Each join has its own copy of the
  error.

- **A closure raising two instantiations of one error type, caught by
  `catch { Gx::Y(n) => n, _ => .. }`, ended the process with an illegal
  instruction** (status 132). Such a closure is refused at build time (see
  Breaking).

- **A function with a `raises` row whose body produces no value of its
  declared type built, and crashed** with "the stack ran out" at its first
  call. `khora build` refuses it, as it already refused the same body in a
  function with no row.

- **An argument that left early leaked the arguments evaluated before it.**
  In `List::reverse_onto(acc, load()!)`, when `load` raised, `acc` was never
  released: every cell of it that nothing else held, on each call, on both
  fiber backends. The same happened
  with `return`, `break` or `continue` inside an argument, with a
  cancellation while a later argument ran, and in every shape that evaluates
  several operands before using them -- a method call's receiver, a
  constructor, a pipe, a closure call, a record, list or tuple literal, an
  interpolation, `+` on strings, a nested call. Every early exit releases the
  operands evaluated so far. Evaluation order is unchanged: left to right,
  each once.

- **A fiber that failed leaked what its error held** when nobody joined it,
  when it was joined twice, when its error was one of several carrying
  variants, and, with `KHORA_UNBOXED=0`, when it was joined once. A program
  that ran work in a fiber of its own and let it fail lost memory on each
  failure. A server built on `std::net::http`'s `Router` did not. The error
  is released with the fiber's handle.

- **An error whose type has a type parameter leaked what it held** every
  time one holding a `String` or other counted value was caught, with or
  without a fiber: `type E<A> = | Bad(v: A, n: Int)` raised as an
  `E<String>` left its `String` behind, and joined twice from a failed fiber
  with the `String` kept, it ended the process with status 134. Two
  instantiations of one such type, an `E<Int>` and an `E<Big>`, were
  released as though they had one layout.

- **`Fiber::join` and `Fiber::outcome` on a handle that is not bound to a
  name** (`Fiber::join(Fiber::spawn(..))`) leaked one object per `String` or
  other counted field of a small record the fiber answered.

- **`Shared::modify` leaked one object per call for each counted half** of
  its `{ state, result }` answer when both halves are small enough to be held
  without a heap object: a `Shared<String>` whose change function answers the
  old or new `String`, say.

- **A `SharedFn` whose closure captured a `String` or other counted value
  leaked the capture** when it was released.

- **Two modules that each declared an error type of the same name failed to
  build**, with "not valid LLVM IR". Each module's type is its own.

- **A named `catch` arm over an error such as `Gx<() -> Int>`, or one that
  read a field of a `Gx<Big>`, was refused** with "the type of this
  expression was never worked out". It compiles.

- **In a toolchain built from source, a socket read, write or accept on the
  scheduler backend could fail although nothing was wrong.** This affected
  programs linked against the development-profile runtime -- `khora build`
  from a source checkout, and the test suites -- and not the released
  toolchain, whose runtime is built differently and did not have it. A fiber
  that waited for a socket and resumed on a different worker decided whether
  to wait again by reading the error number of the worker it had left, so a
  read could fail in the middle of a live stream. The error number is read
  on the thread that made the call, in every build.

- **The editor's "Write it as one interpolated string" assist changed what
  a `$` and a `{` meeting across a join print.** On `"$" + "{a}"` it offered
  `"${a}"`, which prints the value of `a` where the original prints `${a}`.
  The assist writes `"\${a}"`. If you applied it to such a join, check the
  line: the program prints the value.

### Changed

- **On the TechEmpower tests, Khora serves more requests a second than Go
  on JSON, as many on Fortunes, and fewer on the database tests.** Khora's requests
  a second against Go's, on Khora's scheduler backend, measured on one laptop
  in one run, the two servers given the same CPUs and the same database:
  JSON 1.14 (40.6k against 35.5k), Fortunes 1.00 (10.9k against 11.0k), one
  query 0.74 (13.7k against 18.5k), twenty queries 0.84 (1,614 against
  1,928). The 99th-percentile latency is at or below Go's on every test but
  one query, 6.7 ms against 6.4. **The database tests are a known limit of
  this release:** a query costs more in the `postgres` driver and pool than
  in Go's `pgx`, and that is the next performance work. The entries below
  are what got it here.

- **Objects one fiber owns are counted with plain instructions, not locked
  ones.** In a program that started a fiber, 0.3.0 counted every reference
  with a locked instruction: 6,635 per request in a JSON service. An object
  is local to the fiber that made it until the runtime hands it to another
  fiber -- what a spawn captures, what a fiber answers or raises, what a
  channel or `Handoff` sends, what a `Shared` cell holds -- and marks it
  shared before handing it over. A local object's count is an ordinary load
  and store, and a shared object's stays locked. `KHORA_RC_LOCAL=0` counts
  every reference locked instead, for comparison against the locked path or
  to rule this out while chasing an unrelated bug; the switch is part of the
  build cache key. It rests on no fiber reaching a record with a mutable
  field that another fiber holds. The checker refuses the three routes known
  to do that, each listed under Breaking: a capture whose type is settled
  after a spawn or a handler, and a fiber's error. If one is missed, a write
  to that field races the counts of what it holds, which can crash a release
  build. A debug build records the fiber that made each object and stops
  with `khora: object made on fiber N was counted on fiber M without being
  shared -- a runtime entry published it without marking it` if another
  fiber counts it unmarked. Measured on an idle 16-thread laptop, the JSON
  service used 6% less CPU per request on the thread backend and 1.5% less
  on the scheduler. A release build takes about 20% longer, and the binary
  is about 1.6% larger. Bit 63 of an object's count word is the shared mark:
  a C caller reading the count word directly has to mask it, and
  `khora_refcount` answers the count alone.

- **On the scheduler backend, a fiber woken by another fiber runs on the
  waking fiber's worker.** A channel send that releases a receiver, a pooled
  connection handed back, a join: the woken fiber goes to the queue of the
  worker the waking fiber is running on, and that worker runs it when the
  waking fiber waits, with no signal to any other thread. If the waking fiber
  keeps running, or blocks its thread, another worker takes it by stealing:
  an idle worker as soon as it looks for work, and a busy one once that
  worker has not started a fiber in about thirty-one of the busy one's
  turns. A wake from a timer or a thread that is not a fiber wakes an idle
  worker, and so does a fiber's wake when its worker's queue already holds
  512 fibers. `KHORA_WAKE_LOCAL=0` sends every wake to the shared queue.
  Measured on the TechEmpower server, four CPUs, 256 connections: server CPU
  per request 226 -> 190 us on the single-query test, 4,162 -> 2,850 on
  twenty queries and 322 -> 245 on Fortunes, with the work spread across the
  four workers as evenly as with the switch off. Nothing a program computes
  is different. `KHORA_SCHEDULER_REPORT` lines carry the counts of each path
  and each worker's turns.

- **On the scheduler backend, workers find ready sockets themselves.** A
  worker checks for ready sockets between fibers, every eighth fiber it runs
  and whenever it runs out of work, and runs what it finds on its own queue
  with no signal to another thread. The scheduler's watcher thread checks
  only when no worker has for 2 ms, as when every worker is held by a
  long-running fiber, and wakes an idle worker for what it finds. The timer
  thread sleeps while no fiber is waiting on a deadline. `KHORA_WAKE_LOCAL=0`
  sends what a worker finds to the shared queue, like every other wake.
  Measured on the TechEmpower server, one CPU, 64 connections, per
  request: kernel instructions 42.3k -> 28.7k on `/json` and 116k -> 76k on
  `/fortunes`, context switches 0.99 -> 0.09 and 3.2 -> 0.4, user
  instructions unchanged. `KHORA_SCHEDULER_REPORT` lines carry
  `worker_polls`, `backstop_polls` and `timer_passes`.

- **A channel send wakes one blocked receiver, not every one**, on both
  backends. On the default thread backend every fiber is a thread, and a send
  woke every thread blocked on the channel, all but one of which found nothing
  and blocked again; on the scheduler backend a send woke every fiber parked
  on the channel, with the same result. A connection pool is a channel, so
  with more requests than connections, each connection given back woke every
  waiting request. A send wakes one blocked receiver and a receive wakes one
  blocked sender, in the order they began waiting; a receiver or sender that
  stops waiting for any other reason, a cancellation included, takes no later
  value's wake with it. `close` still wakes everyone, and a canceled fiber is
  still woken at once. Measured on Linux x86-64, thread backend, the
  TechEmpower single-query test (64 connections, a pool of 16): server CPU
  per request 368 -> 229 us, 1.6× the requests per second.

- **A server on the scheduler backend answers about a quarter more requests
  at 256 connections.** Every socket wait, wake and poll scanned one list of
  every watched socket behind one lock, and workers queued on it while
  requests waited. Measured with a small `std::net::http` `Router` service on
  Linux x86-64, scheduler backend, server on 4 CPUs and load generator on 2:
  71.6k -> 88.9k requests per second at 256 connections, +2% at 32. The
  thread backend does not use this code and is unchanged.

- **Performance: the `postgres` driver prepares each statement once per
  connection and copies each message once.** A statement's later runs send
  Bind, Execute and Sync with no Parse or Describe, a refusal forgets the
  statement, and a connection keeps at most 512, closing the least recently
  used. Building a query pushed every byte three times and copied it into an
  array three times, and reading a reply copied the rest of the buffer once
  per message, so a reply of n rows cost n copies of its tail. Each message
  is built in a byte array that doubles and copies in bulk, and read where
  it arrived. A row's cells are built as a `List` directly, integer columns
  are read from their digits, and a reply's column names are built once
  rather than once per row. `postgres::wire::Message` has `buffer`, `from`
  and `width` in place of `payload`. The bytes sent for a statement's first
  run are unchanged. Measured on Linux x86-64 against PostgreSQL 17, 64
  connections, the copying alone took the single-query test from 229 to
  187 us of server CPU per request on the thread backend and from 244 to 196
  on the scheduler, and Fortunes from 415 to 350 (thread backend); prepared
  statements and reading messages in place took a further 12.7% off the
  instructions per single-query request and 16.9% per twenty-query request.

- **Performance: the allocation, copying and counting on a server's request
  path.** The same answers with less work, measured on the TechEmpower
  server:
  - a new array's fill is written in bulk: nothing for a zero fill, one
    `memset` for a byte, and doubling copies for anything wider, where it was
    one `memcpy` call per element. HTTP connections keep one read buffer
    each;
  - `Int::to_string` builds one buffer; a `String`'s order is one `memcmp`;
    `List::sort_by` sorts in an array and rebuilds the list, so it is stable
    as before and recurses nowhere;
  - `String::join` measures the pieces, allocates one buffer and copies each
    piece into it once: 68 allocations to join 64 pieces, against 380;
  - a `+` chain on strings, `"<${a}|${b}>"` or `a + b + c`, allocates the
    result once and copies each piece once, where each `+` allocated and
    copied the text so far; every piece stays alive until the result is
    built;
  - `with_data` given a lambda written in place builds the closure in the
    caller's frame, not on the heap: one allocation fewer per call;
  - a field read or write through a local or parameter counts nothing on the
    record, unless the value written assigns something or reads that
    binding;
  - a `match` arm that passes what it bound to a function hands over its own
    reference, in a body that can raise and in a loop as well as elsewhere:
    in `match receive(h) { Option::Some(c) => consume(c), .. }` the value
    arrives at `consume` held once, so `consume` can rebuild it in place,
    where it arrived held twice and was copied;
  - releasing the last reference to an object frees its children by
    recursion up to 24 levels deep, and queues whatever lies deeper, so a
    list of any length is still freed in bounded stack;
  - `std::net::http` reads a request's `Content-Length` in place: finding
    where a request ends allocates nothing per header;
  - the scheduler's fiber tables hash an id with a multiply, folding the high
    half into the low so ids a power of two apart spread across the table.

  Every value these produce is unchanged, including the text of the most
  negative `Int` and the order of strings with bytes above `0x7f`. The array
  fill and copies alone took server CPU per request on the thread backend
  from 47 to 34 us on JSON, 219 to 141 on one query, 3,634 to 2,497 on
  twenty queries and 409 to 204 on Fortunes, measured on a loaded machine;
  each of the others took between 3% and 13% off the instructions per
  `/json` request.

- **An HTTP `Transport`'s `receive` is handed the same buffer on every read
  of a connection.** The buffer is lent for the call: a custom transport
  that keeps the array it was given (a recorder, a tee, a TLS shim that
  decodes later) finds it holding the latest read, and has to copy the
  bytes it keeps before returning. The transports `std::net::http` provides
  copy at once and are unaffected.

- **String literals and constructors with no fields are never reference
  counted.** Every fiber that touched `""` or `Option::None` wrote the same
  count, so on several cores those writes contended. They are immortal and
  live in read-only memory. Each count operation pays one more load and
  compare, and skips the write for them. Measured in release builds on
  Linux x86-64, on the thread backend, as paired throughput against the
  same build without it:
  - a handler that parses and re-encodes a 350-byte JSON document:
    1.07× on one core, 1.38× on four;
  - a handler that lower-cases, splits and joins 64 strings: 1.11× on one
    core, 1.83× on four;
  - a `std::net::http` `Router` service answering a constant health check:
    1.02× on one core, 1.06× on four.

  Object code grows by about 15%, the linked binary by about 0.5%, and a
  release build of that service takes about 13% longer. The scheduler
  backend and non-x86 targets are unmeasured.

- **Cancellation costs something in functions with no `raises` row, and less
  in functions with one.** A function that can reach a cancellation point
  returns a small tag beside its answer, and its caller checks it. Measured
  in release builds on Linux x86-64, on the default thread backend:
  - a tight loop is about 1.2× slower, recursion about 1.6×, and a very
    short loop inside a function called in a hot path up to about 3.8×.
    Ordinary iteration over collections is unchanged;
  - the cancellation check in a loop in a function that can fail went from
    8.7× the cost of the same loop without a row to 1.15×;
  - a single `Fiber::spawn` anywhere in a program made every call-free loop
    in it about 1.8× slower. The same loop took 530 ms in such a program,
    and takes 344 ms.

  Object code grows by about a fifth. The scheduler backend and Windows are
  unmeasured.

- **`Fiber::wait` needs no `raises` row.** `wait` is accepted in any
  function; it and `join` need a `!` only when the child's own row is
  non-empty. 0.3.0 refused a `wait` in a function with no `raises` clause,
  and refused a generic one only at build time.

- **A segmentation fault is reported as one.** The message that said "the
  stack ran out" for every segmentation fault says it may also be the
  runtime touching memory that is not the program's, and asks for a report.
  Its note names the recursion that can still follow its input: the
  program's own functions, a derived `Eq`, `Ord` or `Show` on a deeply
  nested value, and `std::json::encode` on a `Json` the program nested very
  deeply. 0.3.0's note named `std::json::parse`, which limits its nesting
  (see Fixed).

- **`khora fmt` ends a list broken across lines with a comma**: a parameter
  or argument list, a list, a record literal or type, and type arguments and
  parameters, so adding an element changes one line. Never a tuple or a
  parenthesized expression, where `(e,)` is a one-tuple, and never after a
  comment or a row tail. A file `khora fmt --check` accepted before may need
  formatting again; `std` and the `postgres` and `otlp` packages have been.

- **Lockfiles write a `path` dependency outside the project relative to the
  lockfile**, as `../../packages/postgres`, never as an absolute path. A
  committed lockfile named the checkout it was last resolved in, and a
  build in any other checkout rewrote it.

### Added

- **Labeled arguments.** At a call to a named function an argument may be
  written `name: value`, where `name` is the name the declaration gives the
  parameter at that position: `reply(connection, "ok", keep_alive: false)`.
  The compiler checks the label and nothing else changes: arguments are
  still matched by position and evaluated in the order written, so a label
  that names a different parameter is refused, as are an unknown label, a
  duplicate, `_:` and `self:`. A trait method is labeled by the trait's
  parameter names however it is called, and an impl's own names stay local
  to its body. A case with a named payload takes labels; a call through a
  function value, a closure or an effect operation takes none, because a
  function type has no parameter names. Labeled arguments are not named
  arguments in the Python or Kotlin sense: there are no default values, and
  a label cannot reorder or skip an argument. Defaults are a separate design
  question. A public function's parameter names are part of its interface:
  renaming one breaks any caller that labeled it, and
  `reference/compatibility` lists it as breaking. The editor offers the
  label for the parameter at the cursor, and signature help shows the names
  a call may use, `extern fn` included (see Editor for rename).

- **`if`, `for` and spread inside list literals.**
  `[header, if debug => trace, for r in rows => render(r), ..footer]`: `if c =>
  x` is `x` when `c` holds and nothing otherwise, with an optional `else`;
  `for p in xs => e` is one `e` per item; `..xs` is every element of `xs`. The
  forms nest and are evaluated left to right. `=>` is what marks an element
  form, so `[if c { x }]` is a one-element list holding an `if` expression. A
  `for` element needs `Step` and `Iterator` in scope, is a cancellation
  point, and refuses `break` and `continue`.

- **`std::core::Handoff<A>`: a queue that gives values away.** A `Channel`
  carries only `Share` values; a hand-off carries anything, including a
  record with `mut` fields, an `Array` or a `Map`, because the sender keeps
  nothing. `Handoff::bounded`, `send`, `receive` and `close`. A send checks
  by reference count that nothing else holds a writable part of the value,
  and stops the program naming the type if something does; `Share` parts may
  be held elsewhere and are marked, as a channel marks what it sends. The
  receiver counts what it received as its own, with plain counts. The check
  walks every object in the value not already shared: about 2,400
  instructions per send for a record of about a dozen objects.

- **`Fiber::abort(handle)`** stops a fiber at its next cancellation point
  *including inside its cleanup*, and the children of any nursery it holds.
  Cleanup otherwise runs to completion, and canceling again does not change
  that. A finalizer written as a lambda directly in `Region::defer`'s
  argument runs until its first cancellation point; one bound to a `let`
  first, registered through `Scope::defer` or `acquire`, or whose first step
  calls a function that itself calls a function value, can be skipped
  whole. `std::db::transaction`'s rollback and the `postgres` pool's
  give-back are written so that `abort` cannot skip them.

- **`Fiber::cancel_within(handle, millis)`** cancels at once and aborts the
  fiber if it is still running after `millis` milliseconds. There is no
  built-in deadline: the caller always chooses the number.

- **`std::net::http` writes `Date` on every response** a `Connection`
  sends, including the `Router`'s: the current second as an IMF-fixdate
  (`Sun, 06 Nov 1994 08:49:37 GMT`), formatted once a second per
  connection. A response that sets its own `Date` header, in any case, is
  sent with that one alone. `Connection::timed(transport, most, clock)`
  takes the time from a `Clock` of your choosing, so a test can fix it.
  `Response::rendered` has no clock and writes no `Date`.

- **`String::escape_html`**: `&`, `<`, `>`, `"` and `'` replaced by `&amp;`,
  `&lt;`, `&gt;`, `&quot;` and `&apos;`, for text going into an HTML element
  or a quoted attribute. Plain runs are copied whole in one runtime scan, and
  text with nothing to escape comes back without a copy.

- **`Array::copy_into(source, from, target, at, count)` and
  `String::copy_into(from, target, at, count)`** copy bytes into an
  `Array<U8>` in one move. The ranges are checked once, and one that does
  not fit stops the program with the index-out-of-range trap; the source
  and target may be the same array and may overlap.

- **Lint groups.** A group is a TOML file naming built-in lints and the
  level each runs at when the group is on. `[lints.<group>]` in `khora.toml`
  switches a group on, and an optional `level` sets every lint in it. A lint's
  own `[lints]` entry beats the group, whatever order the tables are in. One
  group's `level` also decides a lint that another enabled group holds, and
  two enabled groups that disagree at the same step are an error naming
  both. The toolchain ships `idiomatic` (below). A project declares its own
  groups by path under `[lint-groups]`, and a workspace member with
  `lints.workspace = true` takes the root's `[workspace.lint-groups]` with
  its lints. A group file that is missing, does not parse or names something
  that is not a lint stops `check` and `build` with the file and the key.
  The editor applies groups at the same levels. `// @klint allow <group>` is
  reported by `unknown-allow` as naming a group, with the group's lints
  listed.

- **Eight lints in the `idiomatic` group**, each flagging correct code
  written in a second form where Khora has a first one. Each is `allow`
  unless `[lints.idiomatic]` is in the manifest, and `warn` in the group:
  - `concatenated-string` (`"a " + x` for `"a ${x}"`), `needless-return` (a
    last `return e;` for the tail `e`), `subtraction-from-zero` (`0 - 1` for
    `-1`, `Int` literals only), `parenthesized-parameter` (`fn (x) =>` for
    `fn x =>`), `bool-comparison` (`b == true` and `b == false` for `b` and
    `!b`) and `module-path` (`module main;` in a package for
    `module <package>::main;`);
  - `method-call`: `x.m(a)`, where `T::m(x, a)` says it. `T` is the type
    that declares `m`, or the trait for a trait's method, including one
    reached through a bound on a type parameter. `x.m(a)` still compiles; a
    project with the group at `deny` refuses it;
  - `unlabeled-flag`: a `true` or `false` passed without a label to a
    parameter declared `Bool` that is not the first. `reply(c, "ok", false)`
    is reported, and the message names `keep_alive: false` as the edit. A
    parameter whose type is a type variable (`fold(true, step)`) and a
    first parameter (`assert_that(false, "..")`) are not reported. It has
    no automatic fix.

- **`khora check --fix`** rewrites what those lints report, in place, and
  checks again. It fixes only lints at `warn` or `deny` under the manifest,
  never a line a `// @klint allow` covers, and only the package's own files.
  Each fix is made only where the rewritten program means the same thing:
  a `$` that meets a `{` across a join is escaped, `0.0 - x` and `0 - x` are
  left alone, `module-path` is fixed only in `src/main.kh` and
  `src/bin/*.kh` and only when no other file imports them, and no fix is
  made where its first token would continue the statement before it. The
  fixed package is checked before anything is written, and a fix that would
  leave it failing to parse or type-check is not made and is printed as
  `not fixed`. A fix is not made where it would remove the only thing that
  gives a local with no written type, or a call's result, its type. Nothing
  is fixed while a file in the package does not parse. Each pass is written
  whole or not at all, through temporary files renamed into place.
  `method-call` is rewritten with the receiver as the first argument, labels
  kept, a piped value kept in its slot, and an `import` of `T` added where
  the file lacks one. That fix is withheld, and the finding kept, where
  `T::m` would reach something else (a type parameter or another type of
  that name, a constructor named `m`), where the import would clash with a
  name the file has, and where the receiver's type is not settled.

### Documentation

- The concurrency, sharing, effects, fiber-internals, traps, debugging,
  compatibility, limitations, migration-from-Go, bounded-concurrency,
  timeouts-and-cancellation and HTTP-service pages describe cancellation as
  it is: every function can be canceled, the `raises` row on a nursery's
  children is for failures only, channel operations take no `!`, a helper
  that only waits needs no row, `abort` and `cancel_within` are how a stuck
  cleanup is ended, and a child's failure cancels the siblings still running
  when the nursery sees it, which depends on the order they were adopted in.

- The reference, the guide, the cookbook and `std`'s documentation write a
  call as `Type::f(x)`. `x.f()` is accepted everywhere it was and is
  documented as the second form, which the `idiomatic` group's `method-call`
  reports.

- The lints and manifest reference pages describe lint groups. The grammar,
  declarations and modules-and-packages pages describe imports without
  globs and the one-`with`, one-`raises` rule. The `postgres` package page
  and the database-transactions cookbook describe how a connection is given
  back to the pool and how `transaction` rolls back after a cancel.

### Editor

- **Imports from dependencies check in the editor.** `khora lsp` read only the
  opened folder and the standard library, so every file importing a package
  from `[dependencies]` showed `cannot find module` and errors on each
  imported name, while `khora check` accepted it. The server reads installed
  git and path dependencies from the lockfile and package store, without
  fetching or writing anything. A dependency that is not installed yet gets a
  message naming the command to run, and files that don't need it are still
  checked. Dependency code outside the opened folder gets no diagnostics, and
  rename and formatting never edit it.

- **The language server starts.** The VS Code extension 0.3.0 launched
  `khora lsp --stdio`, which every released toolchain refuses, so the server
  exited before it answered and nothing but syntax coloring worked. From
  extension 0.3.2 it launches `khora lsp`, and works with every released
  toolchain.

- **`khora lsp --stdio` is accepted.** Editor clients that name the stdio
  transport, `vscode-languageclient` among them, add `--stdio`. `khora lsp`
  refused the unknown flag and exited before answering, so those editors
  showed nothing. The flag is accepted and ignored: stdin and stdout are the
  only transport.

- **The extension's ID is `khora.khora`.** Version 0.3.0 was published as
  `khora-lang.khora`, which VS Code treats as a different extension, so
  remove it first or both will run:
  `code --uninstall-extension khora-lang.khora`. "Install Khora", offered
  when no `khora` is found, opens the installation page on khoralang.com;
  0.3.0 opened a domain that does not resolve.

- **Hovering a binding's name shows the binding's type.** On the name a
  `let`, a pattern, a `for` loop, a lambda parameter or a `match` arm binds,
  hover showed the type of the block, lambda or loop around it, highlighted
  over that whole construct: `let s = "hi"` inside a function returning
  `Int` said `Int`. It says `String`, over `s`.

- **A rename that would change the program is refused.** Renaming a local or
  a parameter to something that is not a usable name (`_`, `self`, a
  reserved word, anything that is not an identifier), or onto a name already
  bound in the same function, is refused and changes no file. On 0.3.0 the
  rename was made, and renaming one local onto another's name could build a
  program that computed a different answer. Renaming a parameter renames the
  labels written against it in every file.

- **"Apply idiomatic fixes" in the editor**, a `source.fixAll.khora` code
  action, makes the same fixes as `khora check --fix`. Editors run it on save
  when configured to run `source.fixAll`; it is not offered in the lightbulb
  menu.

- **The extension's page in VS Code and on the Marketplace** says how to get
  started, and lists every feature, both settings with their defaults, the
  commands, and what to do when the server does not start.

- **The "add this error to `raises`" quick fix writes the clause after a
  `with` row.** On a function with a `with` clause it wrote
  `raises E with {..}`, a shape that is a syntax error in this release and
  that 0.3.0 accepted without reading all of it.

- **Publishing the extension checks that the packaged `.vsix` starts a
  language server before anything goes out.** The check spawns `khora lsp`
  with the arguments the extension passes and sends it an `initialize`
  request, so a release that would again ship a server that cannot start
  fails before publishing rather than after.

- **The packaged extension carries a license file**, and is one bundled
  file instead of several hundred unbundled ones. Neither changed what the
  extension does; both were warnings from the packaging tool with nothing
  to show for them in the installed extension.

## 0.3.0 — 2026-09-23

Graceful shutdown, a way to ask a cancelled fiber what it ended as, native
libraries on the link line — and another round of strangers building real
programs against the published documentation, in which the tools that tell you
whether your program works turned out to be the ones lying.

The one to read first is signal handling. `SIGTERM` and `SIGINT` used to end a
Khora program where it stood; they now cancel it, its finalizers run, and it
exits 130. That is the reason for this release, and it changes the exit status
a supervisor sees, so it is under Breaking as well as Added.

### Breaking

- **On Linux and macOS, `SIGTERM` and `SIGINT` unwind the program and exit
  130, where they used to kill it outright.** A program whose `main` has a
  `raises` row now runs its finalizers on `systemctl stop`, `docker stop`, a
  Kubernetes rollout or `Ctrl-C`, and ends with exit status 130 rather than
  being killed by the signal. Added, below, has what the program observes.

  Listed as breaking for two reasons. The status changes: a wrapper script, a
  health check or a restart policy that matched on "killed by signal 15" or on
  exit status 143 sees an ordinary exit 130 instead. And the first signal is
  now a request: a program busy in work with no cancellation point — see the
  limits under Added — keeps running until that work ends or a second signal
  arrives, where it used to die at once. A program whose `main` has no
  `raises` row is unaffected: it still dies at the first signal, exactly as
  before, with no finalizers.

- **`Fiber::wait` is a cancellation point, and needs a failure channel.** A
  fiber parked in `wait` could not be stopped before, which would have made
  graceful shutdown work for some programs and not others. The waiter can be
  cancelled while it is parked even when the fiber it waits on cannot fail, so
  `khora check` refuses a `wait` in a function with no `raises` clause and no
  enclosing `catch`, at the call, with or without a `!`. Inside a closure that
  raises nothing, put a `catch` around the call or give the closure a failing
  type. A generic function whose only channel is a row variable is refused by
  `khora build` rather than `khora check`; Limitations has the shape.

  A `wait` on a fiber whose body can fail raises that fiber's row, as `join`
  always has: write `Fiber::wait(f)!` in a function that raises it. Give
  `main` a `raises` row and catch the cancellation where the program can
  answer it; that row is also what signal handling needs.

- **A test suite that was green may be red after upgrading.** `khora test`
  reported verdicts under the wrong names when `test` blocks were spread across
  files — Fixed has the details — so a failing test could be reported `ok`
  under another test's name. Three tests in Khora's own standard library suite
  had been failing all along and reporting success this way. A test that fails
  now was failing before; read it rather than the report you had.

- **Listing a directory that exists but cannot be read raises
  `IoError::Failed`, not `IoError::NotFound`.** Code that reads `NotFound` as
  "absent, so create it" or "absent, so skip it" now takes the other branch on
  an unreadable directory. Fixed has the bug.

- **A row written in a local type annotation is checked, so `khora check`
  refuses programs it used to accept.** A `let` annotation naming a function
  type with a `with` or `raises` clause, or a type argument carrying a row —
  `List<Job<Int, { Bad: Bad }>>` — was read as a type that agrees with
  anything. Passing such a value to a parameter declaring a different row
  compiled clean. It is now refused: at the `let` when the annotation disagrees
  with the value, and at the call when the parameter does.

  Listed as breaking because a program that compiled may not; it was already
  wrong, and the annotation it wrote was never being read. Fixed, below, has
  the other half: programs this reading accepts that were refused before.

- **`where`, `yield`, `macro`, `unsafe` and `unstable` are reserved.** Khora
  has no editions, so a keyword claimed after 1.0 would break every program
  that used the word as a name with no way to migrate. These five are held
  back now, while it is cheap; none of them means anything yet, and none is
  highlighted as a keyword. Using one as a name is an error saying so, rather
  than a parse error:

  ```text
  error: `yield` is reserved for a future version of Khora and cannot be used as
         a name. ...
  ```

  Rename the binding, field or function.

- **A dependency contributes only the modules under its own name.** A package
  named `csv` publishes `csv` and every `csv::*`; a module beside it with any
  other name — a `csv_test` holding the author's tests, or a `helpers` the
  author never meant to publish — is no longer compiled into your build. It
  was, with three consequences: a consumer could `import` a library's test
  module and use types written for tests, `khora test` in a consumer ran every
  dependency's suite — so somebody else's failing test failed your run — and
  `khora doc` published a page for each test module in a library's public API.

  Listed as breaking because a program that imported such a module no longer
  compiles, and a library whose public modules are not rooted at its package
  name cannot be imported until its author moves them under it. A library that
  puts its tests in the same file as its code, as `khora new --lib` does, is
  imported as before.

- **A directory named `build` is skipped when collecting sources**, at any
  depth, alongside `target` and `.git`. `khora build` writes its output to
  `build/`, and a stray `.kh` file there was compiled and its errors reported
  against your program. The Getting started page already said `build/` was
  skipped; the compiler now agrees.

  Listed as breaking because a package that keeps modules in a directory named
  `build` — `src/build/` — will find them missing. Rename the directory.

### Fixed

- **`khora test` and `khora bench` reported results under the wrong names when
  blocks were spread across files.** Test keys were numbered per file, so the
  nth block of one file and the nth of another shared one, and the lookup that
  paired a compiled body with its name ignored which file it came from.

  The visible effects: a failing test reported `ok` with the run exiting 0, a
  test that cannot fail reported as failing, totals that described a suite
  that did not exist, and a `Dict` insertion benchmark that appeared to run six
  times faster with four times the keys. The measurements themselves were
  correct; only the
  names on them were wrong, so there was nothing in the output to suggest a
  mix-up. Also under Breaking, because a verdict you have been reading may not
  say what you thought it said.

- **A record returned from a fiber could abort the process.** Joining a fiber
  whose answer was a record holding a computed `String` printed the right
  answer and then `khora runtime: drop of an object whose refcount is already
  zero`, exit 134, with `khora check` clean. The value's contents were not
  counted when it was read out of the fiber, so two owners released them.
  20000 spawn-and-join cycles now hold steady in memory, so this is fixed
  rather than traded for a leak.

- **A path containing a non-ASCII character took the program down.** Every
  filesystem call checks its path against the permission grant, and that check
  cut multi-byte characters in half: one `Résumé.pdf` in a directory being
  walked ended the program with `this slice cuts a character in half`, from
  inside `std`, uncatchable, naming no path. Any path is now accepted, and a
  path outside the grant is still refused.

- **A directory that cannot be read was reported as not there.** Listing a
  locked directory raised `IoError::NotFound`, which sends somebody to check a
  path that is exactly where they left it instead of at the permission bit.
  Files already drew this distinction; directories now draw it too, and an
  absent directory still raises `NotFound`. Also under Breaking, because code
  that branched on `NotFound` behaves differently.

- **Cancelling a fiber whose body is a nursery returns.** It hung:
  `Fiber::cancel` returned and `Fiber::wait` never did, with no message,
  because the nursery's children were never told. The cancellation now reaches
  them, and cancelling through a nursery costs what cancelling a directly
  spawned child does. This is what makes a deadline expressible — see the new
  Timeouts and cancellation recipe — and what signal handling is built on.

- **Cancelling a fiber that is serving connections stops it.** `Fiber::cancel`
  on a fiber in `Router::listen` hung the process for ever with nothing on any
  stream, even for an idle listener: `main` ran to its last line and never
  exited. A fiber waiting to accept a connection or to send now stops when it
  is cancelled, on both fiber backends. The documentation had described this as
  an abort with a named message, which it never was, and recommended
  `Fiber::detach` instead, which leaves the listener just as stuck; both are
  corrected.

- **A `let` annotation that names a row is read.** Annotating a list of
  closures with the row they actually raise —
  `let handlers: List<(Int) -> () raises Boom> = [...]` — and then iterating
  it failed with an error about `Iterator::next` and impl resolution, three
  lines from anything you wrote. The row was being thrown away. It now checks
  clean, and a `for` over a list of row-carrying values is no longer refused.

  The same annotations were accepted when they named the *wrong* row, which is
  the silently wrong half of this, and is under Breaking.

- **A wrapper type is constructed by name wherever it is imported.**
  `pub type Money = Int;` is built `Money(499)`, as the Types page teaches, but
  from any module other than the declaring one that failed with *the type of
  this expression was never worked out*. It now resolves everywhere;
  `Money::Money(499)` still works too.

- **`khora new --lib` generates the module declaration consumers expect.**
  It wrote `module <name>::lib`, which forced every consumer to write
  `import <name>::lib::{...}`. It writes `module <name>`, so consumers write
  `import <name>::{...}`, which is what every page and README shows.

- **A trapping test no longer reports the run as passing.** A suite of four
  tests, one dividing by zero, printed one `... ok` line and a bare
  `Int division by zero on fiber 5`, then stopped: no summary, no failure
  count, and no indication that two further tests never ran. The trap's output
  interleaved with the harness's badly enough to produce the line
  `khora: test a ... ok`.

  A trap still ends the process, but the run now names the tests it did not
  reach and says why they did not run, and the two streams no longer land
  inside each other.

- **Backtraces no longer print the build machine's paths.** Under `khora test`,
  thirteen of sixteen frames were the runtime's own, carrying
  `/rustc/<hash>/...` and absolute paths from the machine the compiler was
  built on. The frames above the trapping line were trimmed; the ones below
  were not, and under `khora run` the tail is short enough that nobody had
  looked.

- **On Windows, running out of stack sometimes said nothing.** The process
  ended with empty stderr where `khora: the stack ran out` should have been,
  intermittently, because the handler that prints it had no stack of its own to
  run on there. Room is now reserved for it, as it already was on Linux and
  macOS. The message covers the main thread; a fiber's stack is separate, and
  the Traps page says so.

- **`khora doc` dropped the type parameter from headings.** A heading for
  `Option<A>` rendered as the bare word `Option`, because the `<A>` was passed
  through as an HTML tag, and every link to it was dead — twenty-eight of them
  on the `std::core` and `std::schema` pages. Generated pages now escape it.

- **`khora std search` finds methods.** `Int::of_string`, which is what
  somebody looking to parse a number types, was not indexed; nor was any other
  method in the standard library, because only top-level items were. Methods
  are indexed as `Type::method`. The same index serves the MCP server, so
  tooling could not see them either.

- **A lambda with unbracketed parameters gets one error that names the fix.**
  `fn acc, row => acc + row` produced twelve diagnostics, none of them about
  the missing parentheses. It is one error at the comma, saying
  `fn (a, b) => ...`.

- **A `Show` error names the type you can fix.** Printing an `Option<Count>`
  where `Count` has no `Show` advised writing `derive(Show)` on `Option`, which
  is impossible. It now says `Option<Count>` has no `Show` because `Count` has
  none, and suggests `derive(Show)` on `Count`.

### Changed

- **The status-130 message says how to keep a cancelled fiber's progress.**
  When a `join` on a cancelled fiber ends the program, the message named the
  calls that do not end it and stopped there. It now describes publishing to a
  `Shared` cell and reading it after `cancel` and `detach`. `Fiber::outcome`,
  under Added, is the typed way to ask.

### Added

- **Graceful shutdown on `SIGTERM` and `SIGINT`.** A signal becomes a
  cancellation at the root of the program. There is no new API and nothing to
  spell: nursery children are cancelled, scoped finalizers run, a `std::db`
  transaction sends its `ROLLBACK`, and the process exits **130** — including
  when a nursery absorbed the cancellation and `main` returned normally, so a
  supervisor can tell a shutdown from a clean finish and `restart: on-failure`
  fires. A run that was not signalled keeps the status `main` returned.

  **The second signal is forceful.** The default disposition is restored and
  the signal re-raised, so the process dies the way the platform says. The
  deadline belongs to whoever sends the signals — `TimeoutStopSec`,
  `terminationGracePeriodSeconds`, `docker stop --stop-timeout` — and the
  runtime adds no timer of its own to disagree with it.

  What it does not reach, all on the Limitations page with measurements:

  - **`main` needs a `raises` row.** A cancellation travels the failure
    channel, so a `main` without one has nowhere for it to go; such a program
    dies at the first signal as it always did.
  - **A loop with no cancellation point finishes first.** A compute-bound loop
    with no fallible call stops only when it ends; until then the first signal
    has no visible effect, and a second one kills it.
  - **A long `clock.sleep` delays the shutdown or returns normally from it**,
    depending on the fiber backend. Chunk long sleeps into short ones.
  - **A blocking `connect_to` is not a cancellation point** until the operating
    system gives up on the connection, which can be minutes.
  - **Windows has none of this.** There is no `SIGTERM` there, and console
    events are not wired up in this release.

- **`Fiber::outcome` and `Outcome<A>`**, which wait for a fiber and say what it
  ended as — `Outcome::Answered(value)` or `Outcome::Stopped` — without
  unwinding the caller. `join` on a cancelled fiber unwinds its caller, and
  from `main` that ends the program at 130, so a supervisor that wanted the
  answer and could tolerate a stop had no safe call. A child that *failed*
  still raises its failure by name on the fiber's own row; only a cancellation
  comes back as a value. A stopped fiber's partial answer is not handed back,
  because it is not one the program chose — publish partial progress to a
  `Shared` cell.

- **`Fiber::cancelled`**, which answers whether a fiber was stopped, without
  waiting and without joining it. A supervisor loop asks it beside
  `Fiber::finished`. A detached fiber answers `false`, so ask before detaching.

- **A build can link against a native library.** `extern fn` could declare a C
  symbol, but nothing could put the library on the link line, so importing
  from C failed with `undefined reference`. Two keys in `[build]`:

  ```toml
  [build]
  link = ["pq"]
  link-search = ["./vendor"]
  ```

  **Only the root package's manifest is read.** A dependency may ship an
  archive and declare `extern fn` against it, but it cannot add a library to
  your link line; it documents the line for you to add, so every native
  library a program links can be read off its own manifest. Declaring the
  `extern fn` a library satisfies still needs the `extern` permission; the link
  keys are refused for wasm. A changed archive makes a fresh build rather than
  reusing a cached one.

- **The build cache has a ceiling.** It grew without limit — every distinct
  build kept a linked executable, and a machine that rebuilt often could fill
  its disk. The default budget is 2 GiB, set with `KHORA_CACHE_BUDGET` in
  bytes. Past it, the least recently used entries are evicted down to half the
  budget. Eviction is best-effort: a cache that cannot be trimmed makes a build
  slower, never a failure.

- **`Response::of(status, content_type, body)`**, which sends a body that is
  already serialised, as it is. `Response::json` encodes its argument, and a
  `String` encodes to a JSON string, so hand-built JSON passed to `json` was
  sent quoted and escaped. Prefer `derive(Encode)` and `json`; use `of` when
  the bytes were serialised somewhere else.

- **The `nested-verdict` lint.** `std::db::transaction` commits whenever its
  body returns `Ok`, so a body typed `Result<Result<(), Refusal>, DbError>`
  commits when the business refuses — and whatever it wrote before the refusal
  stays written. The lint warns on exactly that call. Raise the refusal
  instead, or write `// @klint allow nested-verdict` where committing a
  `Result` value is what you meant.

- **The `postgres` package speaks `scram-sha-256`**, the default
  authentication on PostgreSQL 14 and later, so it connects to a stock server
  rather than only to one set to `trust` or `password`. The server is made to
  prove itself too, and a server asking for MD5 is refused with a message
  saying how to move that role to `scram-sha-256`.

### Documentation

- **A deadline is buildable, and there is a recipe for it.** Timeouts and
  cancellation shows the shape — the work in a fiber, sleep the deadline,
  cancel, wait — and the trap beside it: work with no failure channel has no
  cancellation point, so it is not interrupted and the symptom is a hang with
  no message.

- **Environment variables have a reference page.** Every `KHORA_*` variable the
  toolchain reads, with its default and legal values, including `KHORA_HOME`,
  which decides where every cached artifact lands and was on no page. Two are
  not what a reader would guess: `KHORA_LOCKED=0` turns locking *on*, because
  only presence is read.

- **Performance has a page for your own program.** The existing page is about
  Khora's HTTP benchmark and now says so; the new one covers `--release`,
  `KHORA_PROFILE` for `test` and `bench`, `khora bench`, timing stages with
  `Clock::monotonic_millis`, and the absence of a sampling profiler.

- **Packages are documented, and `std::db` says it ships no driver.** Several
  pages implied first-party SQLite, PostgreSQL and D1 packages that did not
  exist. A new Packages section lists what is maintained alongside the
  compiler — `postgres`, `ai`, `otlp` — and how to depend on one by `git`
  and `subdir`, since there is no registry.

- **A refusal nested inside `Ok` commits a transaction**, and the
  `std::db::transaction` documentation says so with the shape to use instead.
  Its example uses PostgreSQL's `$1` placeholders, which is what the `postgres`
  package takes. A PostgreSQL `numeric` arrives as `Cell::Text`, which was
  documented only in the driver's README.

- **The runtime's unobserved-failure message was described wrongly.** It is
  printed when the fiber ends, not at process exit, and joining the fiber does
  not silence it; a cancellation is not reported. Three pages said otherwise.

- **A bare nullary constructor in a pattern binds.** `Ready => 1` matches every
  value and names it `Ready`; the Patterns page said the reverse. A single-arm
  or last-arm match compiles and warns only that `Ready` is never read — treat
  that warning as an error in a match over a variant.

- **A library's layout is documented.** Modules and packages says which file a
  library's code goes in, what module to declare, that `khora build` has
  nothing to build for one, and how to depend on it by path.

- **New limitations, stated plainly.** A `forall` function value can be passed
  but not yet called. A bound of exactly one is not expressible:
  `bounded_nursery(0)` is unbounded and `bounded_nursery(1)` admits two.

- **The absence of a prelude is stated where a reader will meet it.** Every
  `std::core` name needs an `import`, including `List`, `Dict` and `Option`,
  which look built in. The rule was on Declarations; the snippets that omit the
  import line are on Types and Modules and packages, and two separate readers
  lost time to the same surprise.

- **A record literal needs a declared type, and the four ways it can get one.**
  `{ hit: false, value: "none" }` as a `fold` seed fails with `no record type
  has exactly the fields ...`; Types showed an annotated example without saying
  the annotation was what made it work.

- **Testing says what a trap does to a run.** A failed `assert` is a reported
  failure and the run continues; a trap ends the process.

- **A backtrace prints the qualified symbol**, `btrace$main$deep`, not the
  bare source name the Debugging page promised.

- **Smaller corrections from reading the site against the compiler.**
  `print` accepts a `String` and nothing else. The `raises` row is called the
  failure row and the `with` row the capability row, everywhere. Cookbook
  recipes have the same title in the index and the sidebar. The `std::fs`
  `read_text` example imports what it uses and compiles as written.

### Editor

- **The VS Code extension has an icon and a gallery description** — keywords,
  a homepage and an issue link — so a marketplace listing is findable and the
  extensions pane shows the Khora mark rather than a blank tile.

## 0.3.0-rc.1 — 2026-09-23

The candidate for 0.3.0, built from the same compiler source. Everything it
contained is in the 0.3.0 entry above; between the two, only documentation
changed.

## 0.2.0 — 2026-09-11

Editor work, a manifest change, and -- from five rounds of strangers building
real programs against the published documentation -- four runtime failures and
an installer that could not be run as root.

The one to read first is the denial of service in `std::json::parse`: a service
built the way `cookbook/json-api` describes could be stopped by a single
request carrying a long string.

### Breaking

- **`std::fs::fold_lines` raises `IoError` on bytes that are not UTF-8, where
  it used to trap.** The old behaviour was `SIGABRT` and exit 134, which no
  program could catch; `read_text` on the same file already raised. A tool that
  means "this file is not text" can now say so and choose its own exit status.

  Listed as breaking because a program written around the trap — a wrapper
  script watching for 134, or anything relying on the process dying — sees a
  catchable failure and exit 1 instead.

- **`[toolchain] version` is now required, and `edition` is gone.** Both halves
  of one change: two fields were answering the question *which Khora builds
  this?* and only one of them could.

  `edition = "2026"` named a year rather than a compiler. Nothing read it — it
  was inert by design, waiting for an editions mechanism that does not exist —
  so an unknown value had nothing to go wrong with, which is why it took until
  `0.1.0` for anybody to notice that `edition = "1999"` built without a word.
  It is removed. A manifest that still carries the line gets a warning naming
  what replaced it, and builds.

  `[toolchain] version` names a compiler that exists and selects the binary that
  runs: the build, the tests, `khora fmt` and the editor's language server all
  follow it. Requiring it is what makes "this project builds the same way on
  your machine" true by default rather than by convention. A project without one
  now stops, with the two lines to add in the message — the table name, the key
  and the quoting are not things anybody should have to guess at.

  Two consequences worth knowing:

  - **In a workspace the pin belongs at the root.** The search walks up from
    wherever you are to the nearest manifest that has one, and it no longer
    stops at the first manifest it finds — which it did, so a member with no
    `[toolchain]` reported that the project pinned nothing while the root above
    it pinned something.
  - **The machine default now only governs directories that are not projects.**
    Inside a project the pin answers, because there is always a pin.

  `khora new` writes the pin, and does not write one into a member of a
  workspace that already has it. Run it against an existing project and the
  message tells you what to add.

- **A pin may be `latest` or `latest.rc`.** The newest toolchain installed on
  this machine, release candidates excluded or included.

  **They are deliberately not reproducible**, which is the opposite of what a
  pin is for, and they exist anyway: the project that most wants to build
  against whatever compiler was installed this morning is the one developing the
  compiler. Write a version for anything you want built the same way twice.

  Both resolve against installed toolchains and never over the network — a
  channel that asked GitHub for the newest release would put an HTTP request in
  front of every `khora` invocation, including the ones an editor makes on every
  keystroke.

  This needed the version ordering fixed first. `Version` derived `Ord`, which
  compares `pre: Option<String>` with `None` below `Some` — so `0.2.0` sorted
  *below* `0.2.0-rc.1`, and "the newest stable release" would have chosen a
  release candidate. It now implements the precedence rules from the
  specification, including that `rc.2 < rc.10`.

- **Two rules moved from the code generator into the type checker, so
  `khora check` now refuses programs it used to accept.** Raising a type no
  `type` declaration names — `raises String` — and an integer literal wider
  than an `Int`. Neither has ever *built*: the code generator refused both, and
  the only thing that changed is when you are told.

  It is listed here rather than under Fixed because of one workflow: a project
  whose CI runs `khora check` and not `khora build` will see a failure it did
  not see before. That project was already broken; it just had no way to know.
  It is also why this is `0.2.0` and not `0.1.1`: before 1.0 the minor is
  where a breaking change goes, and a new refusal is breaking to somebody even
  when every program it refuses was already wrong.

  The reason it matters beyond the two rules is that `khora-lsp` publishes what
  the parser, the checker and the lints say and nothing from lowering — so a
  rule enforced during code generation is one **no editor can show**, at any
  point, on any platform. `scripts/check-backend-rules.sh` is a new gate that
  makes every one of the 52 remaining backend refusals a decision somebody has
  recorded, so a third does not arrive unnoticed.

### Fixed

- **`std::json::parse` could be killed by one long string, which made it a
  remote denial of service.** The scanner inside a string literal recursed once
  per ordinary character, so the depth of the recursion was the length of the
  string: 50 KB was fatal on the main thread and about 11 KB inside a request
  fiber, where the stack is smaller. No malformed input was needed, only a long
  one — and `cookbook/json-api` tells the reader to set
  `Router::holding(1048576)`, so any service accepting a name, a description or
  a base64 field could be stopped by a single unauthenticated request. Inside a
  fiber there was no message at all, just a dead process.

  It is a loop now, and 2 MB parses. Escapes still recurse, once per escape,
  which is bounded by how many the document has rather than by its length.

- **The stack-exhaustion note said the cause was most likely your own code.**
  It named `std` as walking "lists and strings with loops", which was true of
  everything except `json::parse` — the one function in `std` that could
  actually do this. A reader whose service died parsing a request body was sent
  to audit their handlers. The note now names both possibilities and neither as
  the likely one, because without a backtrace it cannot know which.

- **A listener that could not bind said nothing and the process did not stop.**
  Two halves. The runtime's `a fiber ended with an error nobody was waiting
  for` now prints when the fiber *finishes*, not when its handle is released —
  a server holds its handle and polls a stop flag, so the one shape every
  service is written in was the one the message could not reach. And
  `Fiber::finished` is new, because nothing could ask whether a spawned fiber
  was still running: `join`, `wait` and letting the handle go all block. A
  supervisor loop can now notice its listener died and exit instead of turning
  for ever.

- **A service could not be restarted on the same port for about a minute.**
  `listen_on` set no `SO_REUSEADDR`, so a port left in `TIME_WAIT` by the
  program's own previous run was refused. First start worked, every restart
  inside the window did not, which is the edit-stop-start loop. Fixed on Linux
  and macOS — with the BSD constants there, which are not Linux's — and
  deliberately not on Windows, where the same option permits binding over a
  *live* socket and the rebind being worked around is not refused anyway.

- **`khora check` and `khora test` passed where `khora build` failed on the
  same source.** A package with anything under `src/bin` built each program
  with the package's own `src/main.kh` correctly excluded, and its test modules
  left in — so a `src/main_test.kh` imported a module that was no longer in the
  compilation. A test module is now excluded too, recognised by containing a
  `test` block rather than by its file name.

- **`install.sh` and `khora toolchain install` failed when run as root**, which
  is how a container, a `Dockerfile` `RUN` line and most CI steps install
  anything. `tar` restores an archive's stored ownership when it believes it is
  root, the release archives carry the build machine's uid, and every entry
  failed with `Cannot change ownership to uid 1001`. At uid 1000 tar ignores
  stored ownership, which is why installing by hand always worked. Both now
  pass `--no-same-owner`.

- **An unreadable token is reported where it is.** `0xFF`, `0b1010` and `1 @ 2`
  all used to come back as ``this `{` is never closed``, naming a brace on the
  line above — an underline your editor drew on code that was correct. Numeric
  bases Khora does not have are now named as such, and say what it does have:
  decimal digits, with `_` free to separate them.
- **An unreachable `match` arm names its cause.** `Red => 1` where
  `Colour::Red` was meant reported the *next* arm — the one written correctly —
  as unreachable. A bare name in a pattern is a binding, so it had matched
  every colour. The message now says so and gives the line to write.
- **A declaration keyword from another language is redirected.** `struct`,
  `class`, `enum`, `interface`, `func`, `var`, `namespace` and `async` name the
  Khora spelling instead of *expected a declaration*. `enum` shows the variant
  syntax, because being told only "write `type`" leaves you looking for a
  separate word for cases; `async` is told the distinction does not exist here
  rather than that it is a rename.

### Changed

- **A span knows what it is inside, and `std::log` correlates by itself.**
  `std::trace::current` is the span the running fiber is in: `around` installs
  one for the duration of a body and restores the enclosing one on every path
  out, a handler's `start` takes the trace id, the sampling decision and the
  parent from it, and a fiber inherits its spawner's span when it is created,
  so work that fans out stays one trace. Until now `Span::parent` was `0`
  everywhere and a nested `around` began a second trace.

  **This changes what a `Log::json` line looks like.** A line logged inside a
  span now carries `"trace_id"` and `"span_id"` after `"message"`; a line
  logged outside every span is unchanged, because the fields are absent rather
  than zero. Anything parsing those lines by position rather than by key will
  need to look again; anything indexing them by key gains two fields it
  probably already expects.

  A handler written outside `std` keeps working and keeps its old behaviour —
  starting a fresh trace per span — until its `start` calls `current`.
  `packages/otlp` does now.

### Added

- **`Fiber::finished`**, which answers whether a fiber has finished without
  waiting for it to. The question a supervisor loop needs and the only one
  every other entry point answered by blocking.

- **`std::trace::current`**, `Context::trace_id` and `Context::span_id`. The
  last two render the ids as OpenTelemetry writes them, thirty-two and sixteen
  lower-case hex digits, which is the form a collector's search box takes.

### Documentation

- **Cancelling a fiber whose body is a nursery never returns**, and that is now
  on the limitations page with a reproduction and the workaround. The runtime
  has described it in a comment since before 0.1.0 — a nursery checks for its
  own cancellation between rounds of waiting, so one already blocked on
  children that never finish never checks again — but the page listing nursery
  surprises did not mention the only one that hangs. `Ctrl-C` handling built on
  `Fiber::cancel` deadlocks; cancel through a flag the work itself reads.

- **The installation page names what the install script needs.** `curl` or
  `wget`, `tar`, and CA certificates: a slim container image has none of them,
  so the first command on the page could not run there and the page said
  nothing about it.

- **`khoralang.com/docs/` serves `v0.1`, the documentation for the released
  compiler**, with `next` beside it for the one being written. `/docs/` used to
  redirect to `next`, which after `v0.1.0` published meant the front door sent
  every reader to pages marked as describing a compiler they could not install.
  A released tree is cut from its tag and records which one; a section is per
  release allowed to break, so the major from 1.0 and the minor before it.

- **Cutting a release now cuts its documentation tree.** `release.yml`
  mentioned the documentation nowhere, so the versioned tree was two `git`
  commands a maintainer was trusted to remember, described in a comment.
  `scripts/cut-docs.sh` does it from the tag and the workflow opens a pull
  request rather than pushing.

### Editor

- **Sixty-two new assists**, bringing the total offered under the cursor from
  two to sixty-four. They are in ten groups: control flow, bindings,
  capabilities and failures, matching, patterns, imports, declarations, types,
  calls and pipelines, statements, literals and documentation.

  The ones worth finding first:

  - **Extract into a function**, on an expression or a block. The `with` and
    `raises` clauses are written from what the calls inside actually demanded —
    the checker records that at every call site, so the signature is correct by
    construction rather than inferred a second time by an editor.
  - **Write out the cases a `_` arm covers.** A wildcard is how a `match` stops
    being exhaustive without stopping compiling: add a variant, and every
    `match` that names its cases fails loudly while every `match` ending in `_`
    sends the new one down the default path in silence.
  - **Lift a lambda into a function**, with the parameter and answer types the
    checker gave it.
  - `catch` and `attempt` in both directions, a `with` in both spellings, and a
    handler written from an effect declaration.

  Every editor gets all of them. There is one implementation and it is
  `khora lsp`; `editors/` is configuration.

## 0.1.0 — 2026-09-03

### Breaking

- **`khora doc` no longer defaults to this repository's layout, and no longer
  claims the directory it writes to.** `paths` defaulted to `std` and `--out`
  to `website/content/docs/stdlib/api`, both resolved against the caller's
  working directory, so the command documented nothing a user owned and wrote
  into a path that meant nothing to them -- and its stale sweep deleted every
  markdown file there it had not just generated, which is data loss for a
  directory that is not a generated tree. The defaults are package-relative
  now: the nearest `khora.toml` decides, sources come from its `src`, pages go
  to its `docs/api`, and outside a package the command refuses and says what to
  type. The sweep is scoped by a `.khora-doc` record written beside the pages,
  so a page whose module was deleted still goes and a file the command did not
  write is left alone and reported. Projects that passed both arguments
  explicitly, this repository included, are unaffected.
- **`std::ai::Extract` is deleted; `extract` asks for `Decode`.** A type that
  derives `Decode` is extracted with nothing else written: its shape,
  rendered as a JSON Schema by the new `Shape::to_json_schema`, is what the
  model is told to produce, and its decoder reads the answer back.
  `ModelError::SchemaExtractionError` carries `List<Rejection>` -- every
  problem with what the model said -- rather than a `String`. The
  associated type `Spec`, `spec`, `described` and `parse` go with the trait.
- **`Row` carries its column names.** `std::db::Row` is
  `{ columns: List<String>, cells: List<Cell> }`; every `Db` handler and test
  double that builds a row supplies them, and `packages/postgres` passes on
  the names it had been dropping. `Row::to_raw` is the row as a source hands
  it over, keyed by column, and `Row::sequence` is every row at once, so
  `list(Entry::schema()).decode(Row::sequence(rows))` reads a query's answer
  through the same schema that reads a request body and reports a bad row
  as `[2].amount should be a whole number` rather than dropping it.
  `Row::named` reads one cell by column.
- **`std::config` reads a schema.** `string`, `int`, `decimal`, `bool`,
  `secret`, `or_default` and `ConfigError` are deleted; the module is
  `read(schema) -> Validated<A, Rejection> with { env: Env }`, `variables(shape)`
  for the names a deployment needs, and `report(problems)` with each path
  spelled as the variable it came from. The shape decides the names: a
  nested record's field is `LISTEN_PORT`, a list is split on commas, a
  variant is `MODE` with its payload beside it as `MODE_URL`, and `key`
  renames one segment. A denied variable is `Problem::Denied` and still
  names the `[permissions] env` line to add. A record written once with
  `derive(Decode)` now reads from the environment, a request body and a
  test fixture alike.
- **`std::json` no longer decodes; `std::schema` does.** `FromJson`,
  `ToJson`, `DecodeError`, `decode`, `field_as` and the `variant_*` helpers
  are deleted, and `derive(ToJson, FromJson)` is refused. The replacements
  are `derive(Decode, Encode)`, `Raw::of_json` in and `Raw::to_json` out; a
  decode reports every problem as a `Rejection` rather than the first as a
  `DecodeError`. `parse`, `encode`, `Json` and its accessors, `Field`,
  `member` and `object` are unchanged. The variant wire format changes with
  the derive: a payload-free case is a bare string and a payload case is an
  object tagged with `type` and keyed by its payload names, where
  `derive(ToJson)` wrote `{ "case": .., "fields": [..] }` for every case.
- **`Response::json` takes `A: Encode` rather than `A: Show`.** It encodes
  the body as JSON rather than printing it, so a derived record, a `Json`
  built by hand and a list of `Rejection`s all serve, and a record holding a
  `Redacted` cannot be sent. A pre-serialized `String` is now sent as a JSON
  string; build the response with `Response::text` and its content type, or
  `parse` the text first.
- **`struct2`..`struct5` are gone; a record schema is `struct({ .. })`.**
  `struct({ host: string(), port: between(int(), 1, 65535) })` is a
  `Schema<Listen>` when `Listen` is the record with those fields, decided
  from the type the expression is asked for -- an annotation, a parameter,
  the declared return type -- or from the labels alone, the way any record
  literal is. It is not a function that runs: its argument is a record of
  schemas and its result a schema of the record they decode, so a call to
  it is rewritten before it is typed into `Schema::record` over `Fields`,
  which is what the arity family had become. A call with anything but a
  record literal is refused and says what to write; a field whose schema
  decodes the wrong type is reported at that schema. There is no arity:
  `Fields::zip` nests a tuple, however many fields there are.
- **`std::schema`'s primitives are strict where the source could label the
  value.** `string()` no longer reads a `Raw::Number`, and `int()`, `float()`
  and `bool()` no longer read a `Raw::Text`: a JSON body with `"port": "8080"`
  is refused, as serde and `encoding/json` refuse it. Text a source could not
  label -- the environment, the command line, a query string -- arrives as the
  new `Raw::Untyped`, which every primitive reads, so `PORT=8080` still
  decodes. `decimal()` reads text as well as a number, because money travels
  as a string on most wires. `bool()` reads `true`, `false`, `1` and `0` and
  no longer `yes` or `no`.
- **`Raw` has three new arms, `Null`, `Untyped` and `Denied`**, so every
  exhaustive match over it gains three. A JSON `null` in a required field now
  reads `rate should be a number, and is null` rather than `rate is not set`;
  `optional` treats both as `None`, and `nullable` is the field that must be
  present and may be `null`.
- **A rejection quotes text in double quotes and writes a number bare.**
  `port should be a whole number, and is "8080"` says the value arrived as
  text; `and is 8080` says it did not. Before, both were written in
  backticks and could not be told apart.
- **`many` is `list`**, on the rule that a constructor is named after the type
  it answers, and `Shape`'s arms follow every constructor one for one:
  `Many` is `List`, `Maybe` is `Optional`, and the new arms are `Any`,
  `Float`, `Dict`, `Cases`, `Nullable`, `Default`, `Keyed`, `Closed`,
  `Described` and `Lazy`. `Shape::Refined` carries a structured `Rule` rather
  than a sentence, and `Problem::Refused` carries the same. `Lazy` holds a
  thunk, so `Shape` no longer derives `Show`; its `Show` is written by hand.
- **`Problem` has two new arms.** `Unexpected` is a key a closed record did
  not declare, produced only by `Schema::closed`; `Denied` is a value the
  source was not granted, kept apart from `Missing` because the fix is in
  `khora.toml`.
- **`Rejection::where_` is `Rejection::at`.** `where` is not a reserved word in
  Khora — not a hard keyword, not a contextual one, not a token the lexer knows
  — so the underscore was avoiding a collision that does not exist. It is `at`
  rather than `where` because `where` is reserved in Rust, Haskell, SQL and C#
  for roughly the clause Khora might one day want for trait bounds, and a name
  that needs decorating to be legal is a name to replace.

- **Every `std::schema` constructor is named after the type it answers.**
  `text` is `string`, `whole` is `int`, `exact` is `decimal`, `truth` is
  `bool`; `secret`, `optional`, `refine` and `struct2`..`struct5` are
  unchanged (`many` became `list` afterwards, above). `Shape`'s arms follow the constructors (`String`, `Int`,
  `Decimal`, `Bool`, and `Struct` without its trailing underscore) and `Raw`'s
  follow `std::json`'s (`Text`, `Number`, `Bool`). `std::config`'s `integer`
  and `boolean` are `int` and `bool` for the same reason, so `std` no longer
  holds three vocabularies for four concepts. Rejection messages are unchanged:
  one still reads `listen.port must be a whole number`, because a person
  reading a failure wants a sentence and a person writing a schema wants a
  type.

- **`Db` has a sixth operation, `broken`.** Every handler must implement it —
  `handler for Db { .. }` without it is a compile error naming the gap. It is
  called when a `ROLLBACK` fails, which leaves a connection that may still hold
  a transaction open, and the handler is the only thing that can act on that.
  `packages/postgres` closes the connection; a test handler can count it.

- **A `loop` with no `break` has type `Never`, not `()`.** It could not be the
  body of a function that returns something — `fn serve() -> Int { loop { .. } }`
  was a type error against a body that cannot return at all. A `loop` with a
  bare `break` is still `()`, and one whose `break`s carry a value is still
  their type. Widening a type is not usually breaking; this is listed because a
  program that relied on a `loop` being `()` in a value position now sees
  `Never` unify with whatever is around it.

- **A JSON number keeps its token's text.** `Json::Number` holds a `String`
  rather than a `Float`. `Json::number` still answers a `Float`, `Json::integer`
  is new and exact, and `Json::literal` hands over the text for
  `Decimal::of_string`. Build one with `Json::of_int` or `Json::of_float`.
  Encoding writes the literal back, so `parse("1e3")` re-encodes as `1e3`
  rather than `1000` — a round trip now preserves the document.
  *Silently wrong before:* `9007199254740993` decoded as `9007199254740992`,
  and `10.10` was never exactly recoverable.
- **A nursery raises `ChildFailed` when a child fails.** `nursery` and
  `bounded_nursery` are `raises 'er + ChildFailed`, so callers must handle or
  declare it — including `Router::listen` and `Router::listen_tls`. The first
  failure now cancels the siblings.
  *Silently wrong before:* an adopted child that raised was ignored, its
  siblings ran to completion, and the program exited 0.
- **`Fibers::wait` answers `Int`** — how many children ended with an error —
  rather than `()`.
- **Build output goes to `<package>/build/`**, named after the package, instead
  of landing beside the source. `khora build .` writes `build/hello.exe`, not
  `src/main.exe`. `khora test` and `khora bench` follow. A loose file outside a
  package still gets its executable beside it.
- **`undocumented-export` is `deny` in this repository's own manifest.** Not a
  language change; it is a `[lints]` default nobody else inherits.

### Fixed

- **A diagnostic that told you to make things worse.** A type that derives `Eq`
  but is not imported reported ``\`Money\` has no \`Eq\` impl ... Write
  \`impl Eq for Money\``, which would have a reader hand-write a duplicate impl
  for a type their module does not own. An evaluator hit exactly that and called
  it the worst message in the toolchain, in the tone the good ones had earned
  trust with. It now says the type is not in scope and to import it, keeping the
  old advice for the case where that really is the answer.

- **`khora test --filter` exited 0 when it matched nothing.** A typo in a filter
  is a CI step that tested nothing and went green. It now exits 1 when a filter
  matched none of the declared tests, and still exits 0 for a package that
  simply has none — the two print nearly the same sentence and mean opposite
  things.

- **`khora build` on a library said the wrong thing.** A `--lib` package has no
  `main`, and got `this program has no \`main\` function, so there is nothing to
  run` pointing at an arbitrary file. It now says the package has no program to
  build, that a library has none by design, and names `khora build --lib`.

- **Three concurrency claims the runtime does not honour** are recorded in
  `/docs/limitations/` rather than left in the reference as promises: a bounded
  nursery admits `limit + 1` children, because `Fiber::spawn` starts the child
  before `adopt` can block; a child's failure is noticed in adoption order, so
  cancelling the siblings can be arbitrarily late and how many are still running
  is a race; and the two fiber backends are distinguishable, since `clock.sleep`
  is interrupted by cancellation under `KHORA_FIBERS=scheduler` and not under
  threads. All three were found by measurement.

- **`reference/capabilities` never showed a real handler.** The page contained
  `real()` zero times: every example installed an invented one, so a reader
  finished the canonical page on capabilities knowing the syntax and unable to
  write `main`. It has an `Installing the real thing` section now, with the
  table of which label each `std` capability expects — labels are load-bearing
  and were documented nowhere.

- **Smaller documentation gaps found by the same exercise**: that `+` joins two
  `String`s and there is no `++`; `Fiber::wait`, which is what you need after
  `cancel` and was missing from the concurrency reference's own `impl` block;
  and a pointer to `khora std search` in Getting Started, which one evaluator
  never found and another used three times.


- **Windows was told to install something that does not provide a linker.**
  Khora links through `clang` -- deliberately, since a MinGW `gcc` emits a
  different ABI from the MSVC-targeting objects the backend produces -- but the
  error and `installation.md` both named the Visual Studio Build Tools'
  "Desktop development with C++" workload first, and that workload does not
  include one. Its "C++ Clang tools for Windows" component is separate. Two
  evaluators installed exactly what was asked for and still could not link; one
  extracted strings from `khora.exe` to work out what was really probed for.
  Both now name LLVM first and say what the workload does and does not bring.

- **`reference/capabilities` contradicted itself about `is_dir`.** One line said
  a denied path answers `false`; forty lines later the same page said it raises
  `Denied` and explained why it had changed. `FsRead::is_dir` checks the grant
  before it looks, so the second is true and the first is what it changed from.

- **The tooling list omitted `new`, `build` and `run`** -- the three commands a
  newcomer needs -- listing six of twenty-one. It also now says there is no
  `khora lint` and that the lints run inside `check`, which was discoverable
  only twenty entries into a reference page.

- **Two adjacent getting-started pages disagreed on the first line of every
  program.** `khora new` and one tutorial write `module <package>::main;`; the
  other wrote `module main;`. Both compile, so nothing was broken -- but a
  reader following the two in order met both spellings without being told they
  were the same thing.


- **Closing a connection waited for a peer that had nothing to say.** `shut`
  closes politely -- say there is nothing more coming, read off what is still
  arriving, then close -- because closing while the peer is still writing sends
  an RST and an RST discards the answer just written to it. The drain read with
  `receive`, which suspends until something arrives, and for a peer that is
  open and silent nothing ever does: the half-closed connection sat in
  `FIN_WAIT_2` until the kernel abandoned it, 120 seconds on Windows and
  `tcp_fin_timeout` on Linux.

  A receive deadline hid it wherever one had been set, which is why it lasted:
  the HTTP server sets ten seconds, so every connection it closed took ten
  seconds and nobody called that a hang. Anything using `std::net::socket`
  directly got the kernel's timeout instead. `khora_net_recv_now` is one `recv`
  with no retry and no suspension, `receive_now` exposes it on all three
  platforms, and the drain uses it -- 120.216s became 203.7ms. The conformance
  check for the case the drain exists for, a 9 KB header refused while the
  client is still sending the ninth, still passes. `docs/errata.md` 78.

- **A cancelled fiber left its socket open, and a server never gave its port
  back.** `std::net::socket` registered no release at all, so a socket was
  closed only by a normal return -- which is the one exit a server never takes.
  `Router::held_open` registers the listening socket's close with a region and
  `Router::served` registers the connection's, so both are closed by a raise
  and by a cancellation as well as by returning. `HttpClient`'s transport is
  registered the same way, in the region the call already ran in.

  The close moved rather than being added twice: `shut` on a TLS transport
  frees the session, so closing it a second time would be a double free.
  `net_cancel.rs` proves both ends -- a cancelled fiber's port binds again,
  which it could not while the first listener was open, and a peer sees the
  connection close.

- **An `https` client had no read deadline, so a quiet server held a fiber for
  ever.** The plain path has set one on the socket since the reactor did;
  `set_receive_timeout` takes a *socket* and a TLS session owns its socket
  rather than handing it back, so `https` had nothing. That is the shape of a
  slowloris, and it worked over `https` and not over `http`.
  `std::net::tls::set_receive_timeout` sets the deadline on the socket
  underneath, where the reactor's timer lives, and `dial` uses it for `https`
  exactly as it does for `http`.


- **Only the first import was ever consulted for a bare imported name.**
  `resolve_through_imports` used `?` where it meant `continue`, so a file that
  said `import std::core::{print};` before `import app::helper::{twice};`
  could not resolve `twice`: looking for it in `std::core` failed and ended
  the search. Every real file has more than one import, so this was the common
  case, and it was invisible because the tests each had one import.
  Go-to-definition, hover, references and rename were all affected.
- **Go-to-definition on a method landed nowhere.** `khora_hir` did not collect
  impl members at all, so `Int::to_string` -- the commonest shape of call in
  the language -- resolved to nothing and hovering one showed a type where its
  author had written a sentence. `ItemMap` records the functions inside `impl`
  blocks now, with their ranges, kept apart from `items` so two impls for one
  type still cannot collide. An inherent method is preferred to a trait one,
  because that is what a call resolves to.

- **A backtick string had no rule in the editor grammar, so its contents were
  highlighted as code.** Not merely uncolored: the template's keywords and
  numbers lit up, and a `"` inside one opened a string that ran on and
  mis-colored the rest of the file. `std/core.kh`, `std/json.kh` and
  `std/schema.kh` each contain one, so the standard library was the worst
  affected thing anybody was likely to read. Five more gaps went with it:
  decimal literals `1d` and `0.01d` (both numeric rules end in `\b`, which
  fails against the suffix), bare `<` and `>` (so every type bracket and every
  `a < b` was uncolored while `a <= b` was not), `${}` holes, the `..` record
  spread, and `///`, which had no scope of its own. Postfix `!` no longer
  reads as logical negation.
- **The VS Code extension declared a version of VS Code it cannot run on.**
  `engines.vscode` said `^1.75.0` while its only runtime dependency requires
  `^1.82.0`, so on anything in between it installed cleanly and then failed to
  activate. `khora.runTest` is also hidden from the command palette now: it is
  a code-lens callback, and run without its arguments it opened a terminal
  filtering on nothing.
- **The language server dropped the file-watcher notification the extension
  was already sending.** A `.kh` file created by `git checkout`, `khora new`
  or another editor never joined the source root, so every name it defined
  read as unresolved until somebody restarted the server.
  `workspace/didChangeWatchedFiles` is handled; a file open in the editor is
  left alone, because the buffer is the truth and the disk is behind it.
- **Diagnostics went stale in every file but the one being edited.** A build
  is whole-program, so deleting a function from one file breaks another, and
  the server published only for the file that changed. Every open document is
  republished now. Closing a file also clears its diagnostics, which it never
  did, so a closed file used to stay in the Problems panel for the session.
- **The agent-facing formatter ignored the project's settings.** `khora_format`
  over MCP used the defaults while `khora fmt` and the language server both
  read `[fmt]` from the manifest, so an agent editing a four-space project
  produced two-space output that the project's own `--check` then rejected. It
  takes an optional `path` naming the package.
- **Four documentation claims that were not true of the code.**
  `docs/project.md` advertised sub-15ms completion that has never been
  measured, workspace-wide semantic rename when rename is locals-only, match
  pattern stub generation that does not exist, and a `khora lint` command that
  was never built. The editor setup page called Emacs and Sublime support
  "ready-to-use" when both are untested snippets, and never said how to
  install the VS Code extension.

- **The first table from the new benchmark rig had every memory figure wrong.**
  `tasklist` on Windows prints a process's memory with a thousands separator,
  and both samplers took the text after the last comma -- reading 468 KB from a
  process using 4,468. Everything was understated by roughly ten times and the
  biggest servers most, so the JDK's 699 MB was published as 948 KB. The field
  separator is quote-comma-quote, which the number's own comma is not. The
  corrected column is the one Khora leads: 8.4 MB against Go's 21.8, Node's
  86.8, Kestrel's 240 and the JDK's 699. Errata 77.

- **Every throughput figure this project published was two to twelve times too
  high.** `bench/load.py` ran one process per connection, each timing itself,
  and divided the total by the duration it was *asked* for rather than the one
  it took -- and forty-eight Python processes on Windows take fifty-two seconds
  to get through a four-second run. The workers barely overlapped, each
  measured a nearly idle server, and the report was one connection's rate
  multiplied by the number of connections. A rig whose output is proportional
  to its own worker count cannot flatten, which is why no ceiling was ever
  found and why the spread between sittings looked like 1.85x. Errata 77.
  `bench/loadgen.rs` and `bench/measure.py` replace `load.py` and `compare.py`;
  every published number has been retaken; `README.md`, `/docs/performance/`,
  `/docs/limitations/`, `bench/README.md` and `docs/design/fibers.md` are
  corrected. `std::net::http` answers **174,201 req/s**, p50 161us, p99 554us,
  peak RSS **8.4 MB**, which is a little under Go's `net/http` and a third
  under Kestrel on rate where this repository had claimed 10x Go and 6x
  Kestrel -- and between three and eighty times less memory than any runtime
  it was measured against, which is the column nobody had instrumented and
  the one Khora is actually ahead on.

- **The traps reference told people to set the wrong environment variable,
  and called a failed assertion a trap.** `RUST_BACKTRACE` is honoured but
  `KHORA_BACKTRACE` is the name the runtime's own note gives, and the
  reference named only the first. A failed `assert` reports its line and lets
  the run continue: it prints no backtrace and does not end the process, so
  listing it beside a checked overflow described something the runtime does
  not do. Both pages say the same thing now, and the reference enumerates the
  operations that trap rather than gesturing at them.

- **Checking a package a few imports away from a large module no longer
  takes a minute.** The bodies an imported type reaches were appended to a
  file's view once per import that reached them, and a module exporting that
  view handed every copy to whoever imported from it, so each hop along an
  import chain multiplied the list. `packages/postgres`, three hops from
  `std::schema` once `std::db` imported it, took forty-six seconds to check;
  it takes one.
- **An impl written apart from its type arrives with its trait.** `impl
  Encode for Json` is written in `std::schema`, because `std::json` cannot
  import it. A file that imported `Json` and, from `std::schema`, only a
  type whose impl brought the trait `Encode` along was then refused
  `Response::json(200, Json::Object(..))` for `Json` not implementing a
  trait it implements: the bound had become strict against the one impl
  that had arrived. A trait that arrives with an imported type now brings
  the module's other impls of it, as importing the trait would have.
- **A function's declared return type reaches its body.** `fn f() -> U8 { 200 }`
  was refused, because the literal had settled on `Int` before anything
  mentioned `U8`, and a record literal in tail position had to be found by
  its labels when two records shared them even though the signature had
  already said which. The return type is now the hint for the body root, the
  way an annotation is for a `let`. A mismatch is therefore reported where it
  is: `fn f() -> Bool { id(1) }` says the argument `1` is not a `Bool` rather
  than that the body is not.
- **A `return` inside a closure returns from the closure.** Lowering and code
  generation always treated it so; the checker compared it with the enclosing
  function's return type, so `fn f() -> Int { let g = fn b => { if b { return
  "early"; }; "late" }; .. }` was refused for a disagreement with a signature
  the closure never answered to.
- **A function type written as a `let` annotation is checked.** It was echoed
  as opaque and became `Unknown`, so `let g: (Int) -> Int = fn x => "s";`
  checked clean and the annotation was a comment that was believed. It now
  reaches the closure as its expectation, and a closure that raises against an
  annotation with no `raises` clause is refused, as it is against a parameter
  written the same way. An annotation *with* a `with` or `raises` clause is
  still not echoed.
- **`Validated::zip`** is new: both values together as a pair, keeping both
  sides' failures. `zip(a, zip(b, c))` is three values in a nested tuple, and
  `let (x, (y, z)) = t;` takes it apart, however many there are.
- **A capability offered to a closure is no longer one it has to use.**
  `nursery(fn () => 1)` was refused with ``nursery: Nursery is required here but
  not provided`` — about a nursery that was being provided. Every parameter
  written `with { 'ef | cap: Cap }` behaved that way: a lambda's capability row
  came out closed, so it could not absorb a label nobody asked for. The error
  row beside it had been left open since it was written, for the same reason.
  Errata 69.
- **`unused-import` sees a name used inside a `${..}` hole.** The mention walk
  is over the token stream, and a hole's contents live inside one string token —
  so `"${quoted(c)}"` was a string to the lint and a call to everybody else.
  Following the advice deleted an import the program needed.

- **The documentation site had not built for a week.** `sync-docs.mjs` refuses
  a link written to a `.md` source file rather than to the route it renders as
  — a good check — but asked that before asking whether the link was external,
  so three links to `CONTRIBUTING.md` and friends on GitHub broke the build.
  `scripts/baseline.sh` now assembles the site, which is why nothing caught it.
  Errata 68.

- **A non-ASCII character beside a `${..}` hole panicked the compiler.**
  `print("café ${n}")` ended in a Rust panic from `split_interpolation`, which
  copied the text around a literal's holes one byte at a time. A literal with
  no hole never reaches that code, so plain non-ASCII strings were always fine
  and it needed both in one literal. Errata 67.

- **`khora check` and `khora build` disagreed about `src/bin/`.** The
  `misplaced-main` lint exempted it, the lint's own message recommended putting
  a second program there, and the backend compiled every `main` it found into
  one program and refused — so `check` passed on the layout the message
  suggested and `build` then failed with the error the message was trying to
  help with. All three now say the same true thing: a package builds one
  program, and a second is a package of its own. Multiple binaries per package
  is Roadmap #162.

- **A new project's first build no longer reports a key that moved.** The build
  cache is one directory for the whole machine, and a miss was classified by
  asking whether that directory was empty — so the first build of a *second*
  project opened with `the key moved. Nothing is stored under this one, and the
  cache holds 1751 other(s)`, in which nothing had moved, no input had changed,
  and the keys listed belonged to somebody else. The question is now asked about
  the target being built. A key that really did move still says so, and names
  what the target built under before; an emptied cache says the entry is gone
  rather than blaming an input. Errata 66.
- **A `numeric` column arrives as `Money`.** `postgres`'s decoder mapped
  `numeric` to `Text` because a value that failed to parse would have had to
  become a wrong number or a lost value. `Decimal::of_string` answers an
  `Option` and refuses a numeral too wide for the significand, so neither is
  needed: it parses or the server's own digits are kept. `float4` and `float8`
  stay `Text` — `Cell` has no float variant, for the same reason `std::json`
  stopped using one.

- **Two modules may each declare a type of the same name.** An impl was
  identified by its type's head as a bare string, so the second `Show#Entry`
  was dropped at the whole-program merge, the search returned the wrong one,
  and the call was emitted against the trait's bodyless method — a build
  failure reported against a blank line, in a program that had type checked.
  Errata 62.
- **A `catch` arm may bind the failure value**, which four documentation pages
  already said it could.
- **A `!` no longer takes a pending cancellation before its call runs**, so a
  value just received off a channel is not silently lost.
- **Cancelling a fiber parked on a channel wakes it.** It used to hang forever.
- **`khora test` no longer hangs after a trap in a test fiber.**
- **`Env::arguments()` survives a non-ASCII argument** instead of killing the
  process.
- **Draining a large channel no longer overflows the stack.**
- **`nursery.adopt` in a nested block, then another `adopt`,** is no longer a
  double free.
- **The list combinators carry the caller's rows**, so a raising closure can be
  passed to `List::map` — which the Guide had been showing all along.

### Added

- **`std::log`, and a way to write to standard error at all.** Khora had none:
  everything went to stdout, so a program's diagnostics and its answer shared a
  stream and the first `> out.txt` anybody typed swallowed the diagnostics. Two
  independent evaluators building ordinary command-line tools reported it.

  `eprint` is the primitive. `Log` is the capability over it, for the reason
  everything reaching outside is one: a function that logs writes to a stream
  somebody else owns, so it says so in its row — which also makes it testable,
  since a test installs a logger that collects into a list with no global to
  reset. Five levels, `Trace` through `Error`, filtered by the handler rather
  than the caller.

  The format is one JSON object per line, with `timestamp`, `level` and
  `message` in that fixed order and attributes as typed fields after them.
  Assembled rather than built as a `Json::Object`, because an object is a `Map`
  and a map has no order. `timestamp` is epoch milliseconds as a number —
  nanoseconds would be about 2^60 and JSON numbers are doubles in most readers,
  which would round it. `level` is lower case, which is what ECS, `slog`, `zap`
  and `structlog` all emit, so a collector's default filter matches without
  configuration. `Log::plain` is there for a terminal.

  `Log::json_using` takes the clock, so a test can fix it and compare the line
  byte for byte; `Log::json` uses the real one. Attributes are `std::trace`'s
  `Attribute`, so a line can carry `trace_id` and `span_id` in the field names
  OpenTelemetry expects — passed in, because `std::trace` still has no notion of
  a current span. `/docs/cookbook/logging/` covers all of it.


- **`khora std search <query>`, which was an agent-only facility.** `khora mcp`
  has exposed a searchable view of the standard library to coding agents since
  it existed, and a person had no equivalent: no subcommand, and a website
  built from `main` while the installable compiler was a release behind it.
  Four independent evaluators, given the published pages and a released
  toolchain, each concluded the compiler was broken rather than that the pages
  were ahead of it; the one who recovered did it by reaching for the agent's
  tool and said so.

  It answers out of the same index, which is the compiler's own item map over
  the `std` beside it -- signatures sliced from the declarations, descriptions
  taken from their `///` comments. Nothing to regenerate and nothing to keep in
  step: a function added to `std` is findable the next time it runs, and one
  that was removed stops being. Private items are left out, because writing
  code against one produces `not exported`, and that is a worse teacher than
  never having seen it.

- **`Router::listen_quietly`**, which is `listen` without the line it prints on
  standard output. `listen` announces `listening on <port>` as a readiness
  signal, which is what a supervisor or a test harness can read without being
  taught a protocol -- and is one unsolicited line in the wrong format for a
  server whose output is structured logs. `listen`'s own comment had predicted
  this; both now share one serving half, and `listen` documents that it prints.


- **`std::core::todo`, a hole that type-checks anywhere and refuses to run.**
  It is generic in its result, so it answers whatever is wanted: an unwritten
  `match` arm compiles beside a `String` arm and an `Int` arm alike and the
  rest of the program still builds. Generic rather than `-> Never` because a
  body that *is* a `Never` call has no value for the backend to return. Running one stops with
  `khora: this is not written yet` and status 134, the same as every other
  trap: a placeholder that returned a plausible value would let a half-written
  program answer, and a wrong answer is the one outcome worse than a refusal.
  The backend emits `unreachable` after any call whose type is `Never`, which
  is what lets a function whose whole body is one of these have a return type
  it never returns.
- **Six assists the diagnostics already half-wrote.** Each is offered only
  where the message names one edit and there is nothing to choose:
  - the call that needs its `!` gets it;
  - a `match` that is not exhaustive gets every missing case at once, qualified
    the way the arms already there are written -- a bare constructor name is a
    *binding*, so `Green => ..` would match everything and compile, which is
    the one outcome worse than an error -- with `todo()` for a body;
  - an unused import is removed together with one separating comma, since
    deleting the name the diagnostic covers and nothing else leaves
    `{List, , print}`;
  - an unused binding is renamed to `_name`. The message names a deletion too,
    and that one is not offered: it means deciding what to do with the
    initializer, which may be the call that does the work;
  - `cannot find `prnt`; did you mean `print`?` becomes the name it meant;
  - a record literal missing a field gets the field, with `todo()` in it, found
    by counting braces forward from the field the checker did read.
- **The trait members an impl has not written, written out.** `this impl is
  missing `cmp`` names the member; what it takes and what it answers are in a
  trait declaration in another file, spelled against `Self`. The action copies
  the declaration's own text, swaps `Self` for the type being implemented, and
  gives it a `todo()` body -- copied rather than rendered from a type, so what
  lands is what the trait author wrote rather than the checker's normalisation
  of it. Nothing is offered when any one of the named members cannot be found,
  because half an answer here leaves the reader working out which half.
- **Assists, which answer where the cursor is rather than what is wrong.** A
  quick fix is applied by somebody who read four words of a message they did
  not go looking for, and `fixes.rs` holds a hard rule about that; an assist is
  asked for, so it may restructure code. Two to begin with: writing an inferred
  `let` type down as text, which the inlay hint could only draw, and lifting a
  selected expression into a `let` above its statement. The extraction refuses
  where the walk from the selection to its statement crosses anything
  conditional -- an `if` branch, a `match` arm, a lambda body, the far side of
  `&&` -- because hoisting code out of those runs it when the program said not
  to.
- **Completion inside a `with { .. }` writes the whole handler.** A `with`
  block is where a capability stops being a requirement and becomes something
  the code supplies, and writing one by hand means naming the effect, then
  every operation it declares, then a closure of the right arity for each --
  all of it in a declaration usually in another file. Now the effect's name is
  enough: `Clock` inserts
  `clock: handler for Clock { now: fn () => todo() }`, arities read from the
  operations' own types.

  **The label comes from the requirement where there is one.** `std` installs
  `LLMService` as `ai`, which no rule derives from the type -- but the calls
  inside the block say what they still need, and an entry that answers a
  requirement has to be spelled the way the requirement is. An outstanding
  `ticker: Clock` is offered as `ticker: handler for Clock { .. }`, sorted
  ahead of everything else, because it is not one of several plausible entries
  but the one.

  A signature's `with` is told apart from an expression's and offers types
  rather than handlers -- the same three characters open both rows and want
  opposite things. Both are read from the token stream backwards rather than
  from the tree, because `with {` with nothing after it is a syntax error and
  the node that would say what the brace belongs to is exactly the node that
  does not exist yet.
- **Completion offers names the file has not imported, and writes the import.**
  A name had to be in scope before it could be completed, which is the wrong
  way round: the import is the thing you wanted the editor to write. Every
  public name in the workspace is offered now, shown with the module it comes
  from, and accepting one inserts the name and the `import` together --
  merged into an existing `import` of that module where there is one, and
  placed in sorted order among the others where there is not. They sort below
  everything already in scope, so a local named `rows` is not outranked by
  three hundred names from `std`.
- **The `///` on a completion arrives when the item is looked at.** The server
  answers `completionItem/resolve`, and the list itself now carries a name, a
  kind and the module. Reading the documentation of every public name in a
  workspace to fill a list where one of them gets read cost 100ms a keystroke
  against something the size of `std`, measured; on resolve it costs one lookup
  for the one item highlighted.
- **The server says which code action kinds it has.** `codeActionProvider` was
  a bare `true`, which tells a client nothing and gets the server asked for
  everything every time; it now names `quickfix`, `refactor.rewrite` and
  `refactor.extract`. A client filling one menu asks for that menu, and the
  assists it did not ask for are skipped rather than computed and discarded.
- **A lens for what a function absorbs**, in both halves. Khora's rows are
  transitive, so a lens repeating a signature would be noise -- except where a
  `catch` stops a failure reaching it, or a `with` block answers a requirement
  before it gets there. `installs { db } · catches DbError` above a function
  whose signature mentions neither is the line the type system deliberately
  hides. The capability half needed `CallRows::declared`: `requires` is what a
  call *still* owes, so inside a `with` block it is empty and the discharged
  capability was invisible at exactly the call that discharged it.

- **The server takes messages in batches, and honours `$/cancelRequest`.** It
  is still one thread doing one thing at a time; what changed is that it can
  see the queue before it starts. Typing ten characters used to be ten
  `didChange` notifications and so ten full type-checks, nine of whose answers
  were obsolete before they were computed. Every edit is still applied, since
  each is measured against the last, and the file is checked once at the end.
  A request the same batch cancels is answered with the protocol's
  `RequestCancelled` rather than computed, which a strictly serial loop can
  never do: the cancel always arrives after the work it wanted to stop.

- **Rename reaches the whole workspace.** It refused to leave a body until the
  two things that made it unsafe were answered: a declaration's range covers
  its whole body, so renaming through it would have replaced the body too, and
  an import list is not a `::` path so nothing looked at it. The name is
  narrowed out of the declaration, import lists are searched directly, and
  every edit is checked against the declaration's own spelling — so
  `import m::{foo as bar}` renames the `foo`, leaves the `bar` and its uses
  alone, and still renames a fully qualified `m::foo` in the same file. A
  trait member and a constructor are refused, each with a sentence saying why.
- **Go to the type, and go to the implementations.**
  `textDocument/typeDefinition` answers from the checked type rather than the
  path, so on `let mixed = Colour::make()` it lands on `Colour` where
  go-to-definition lands on `make`; a function type is followed to its result,
  since the callee's own type is `() -> Colour` and the question is about what
  it produces. `textDocument/implementation` lists every `impl` of a type or a
  trait, one result per block rather than one per method.
- **Folding and expand-selection.** A fold is offered for anything with a body
  worth collapsing and for a run of imports, which nothing gives you by
  accident: each import is its own declaration, so no node spans them. A
  region that starts and ends on one line is not offered, because an editor
  asked to draw one puts a chevron beside a line that cannot collapse.
  Expand-selection walks the ancestor chain, discarding steps that do not
  widen the selection so the key press never appears to do nothing.

- **Hovering a generic call shows what the type variables became.** A
  declaration says `A`; at the call site `A` is something in particular, and
  which one it is cannot be read off the declaration. The instantiated type
  leads and the generic form sits under it as *declared as*, which is the
  order TypeScript uses and for the same reason: the substitution is the part
  a reader cannot work out. Shown only for a generic declaration, since for
  anything else it repeats the signature in a second notation.

- **"did you mean" on an unresolved name.** An unresolved `prnt` now ends its
  message with *did you mean `print`?* when exactly one name in reach is close
  enough. Edit distance against the locals, this file's declarations and what
  it imported, with two guards: the distance has to be small relative to the
  name, so a two-letter name gets nothing, and a tie suggests nothing at all,
  because two equally close names is a menu rather than an answer.

- **`textDocument/documentHighlight`.** Every mention of the name under the
  cursor, in the file being read. The same search `references` runs, narrowed
  to one document, because an editor asks for this on every cursor move.

- **`KHORA_TIMINGS=1` says where a build's time went**, splitting it into
  check, monomorphize, lower, optimize, object and link. The split is the
  finding: for the largest program in the corpus, monomorphization is 8.0 of
  the 11.5 seconds a cold build takes, the object file 2.5 and the linker 0.5.
  `scripts/compiler-perf.py` reads those lines and measures cold build, warm
  rebuild, check-only time, peak compiler memory and how monomorphization
  scales; `--write-baseline` records them in `docs/compiler-perf-baseline.json`
  and `--check` fails when one has moved by more than 1.5x. Monomorphization is
  linear -- about 2.4 ms per instantiation over a 40x range -- on a fixed cost
  of three seconds that is `std` being compiled whole-program before the build
  reaches the program.

- **Provenance, a toolchain bill of materials, and release notes, published
  with the archives.** Every release archive is attested with
  `actions/attest-build-provenance`, so `gh attestation verify <file> --repo
  <repo>` says which workflow at which commit produced those bytes; there is no
  maintainer key to trust or to leak. `scripts/toolchain-sbom.py` renders the
  compiler's own dependencies as CycloneDX 1.5 from `cargo metadata --locked`,
  including the pinned LLVM and the Rust toolchain that built it, and it is
  attached as `khora-<version>.cdx.json` with a checksum. `khora sbom` already
  answered the same question for a Khora package. Release notes are cut from
  this file by `scripts/release-notes.sh` rather than written twice, and a
  version with no entry here stops the release instead of shipping a blank
  body.

- **A load generator that is not what it is measuring.** `bench/loadgen.rs` is
  a few threads each driving many non-blocking connections, instead of a thread
  or a process per connection. The change that mattered was not the language: a
  blocking read parks the thread and the kernel wakes it on every response,
  about 120 microseconds on a round trip whose median is 29, so the same
  connection spinning on a non-blocking socket answers five times as many
  requests. It reports latency percentiles from a probe connection competing
  with the load, samples the server's resident memory with `--watch-pid`, and
  prints the machine and the date beside the figure. `bench/measure.py` walks
  the ladder, repeats the rung, checks all four conditions from
  `/docs/performance/` and prints what failed instead of a number when one does
  not hold.

- **Server guidance for traps.** A trap in a request handler ends the server
  process, not the request: it does not unwind, so the `catch` the router
  wraps a handler in never sees it. That was documented only as one sentence
  in a section about C exports, while the code around a handler reads as
  though a request-level safety net existed. `/docs/reference/traps/` now has
  what it means for a service and what to do about it, the HTTP cookbook
  carries the short form, and `tests/traps_in_a_server.rs` holds the claim
  from both sides: a raise is a 500 and the server carries on, a trap in the
  next handler ends it with status 134.

- **A derived schema carries the type's `///`.** `derive(Decode)` reads the
  doc comment above the type and above each record field into
  `Schema::described`, so the JSON Schema a model is prompted with, and the
  one an API is documented by, say what the author already wrote next to
  the field. The comment is the description; there is nothing to write
  twice, and nothing to drift.
- **`Raw::of_arguments_for(shape, arguments)`** reads a command line the
  way a shape says: a flag whose field is a `Bool` is a switch and never
  takes the word after it, so `khq -c '.name' f.json` reads `c` as `true`
  and the query as the first argument. `-c` is a flag as well as `--c`.
  `Raw::of_arguments` is the shape-blind reading, kept for a program without
  a schema in hand. `khq` reads its flags through a schema now, which
  deleted its hand-written flag grammar.
- **`Shape::to_json_schema`** renders a schema's shape as a JSON Schema
  document, draft 2020-12: a derived type is a `$defs` entry and a `$ref`,
  which is what terminates a type that mentions itself; a rule is its
  keyword; a secret is `writeOnly`; an optional or defaulted field is left
  out of `required`; a variant is an `enum` or a `oneOf` over the two forms
  the decoder reads. What a model is prompted with, and what an API is
  documented by.
- **`derive(Decode)` and `derive(Encode)`.** The declaration is the schema:
  a record reads its fields under their names, a variant reads a bare string
  for a payload-free case and an object tagged with `type` for the rest, a
  newtype is transparent, a generic type bounds its parameters by the trait,
  and a type that mentions itself needs nothing written, because a derived
  schema is built when it is first read. A field whose type has no `Decode`
  is refused at the derive line, and so is a case whose payload has no field
  names, because the wire needs a key. `Encode` is the mirror, and a record
  holding a `Redacted` derives `Decode` and refuses `Encode`.
- **`std::schema` reaches a schema through the type.** `Decode` is the trait
  whose one function is `schema() -> Schema<Self>`; `std` implements it for
  its own types and a program implements it for a record or a variant with
  the constructors, and every schema that contains that type then finds the
  impl through the trait. `Settings::schema()` names the type; `decode(raw)`
  is chosen by the type the surrounding expression asks for. `Encode` is the
  other direction, `encode(self) -> Raw`, kept apart from the schema because
  a secret has no representation on the wire: `Redacted` implements `Decode`
  and not `Encode`. `Rejection` implements `Encode`, so a list of problems is
  a response body with a `path` and a `message` per problem. `Decimal` is
  written as text, which is how money travels on most wires, and `None` is an
  absent key.
- **Every hand-written documentation example is compiled by the gate.** All 580
  blocks in the Guide, the Reference and the Cookbook, which nothing had ever
  compiled — 55 of them did not. Most were legitimate shapes the checker had to
  learn (a bodyless signature, a list of types, the arms of a `match`, one entry
  of a handler); six were rot, including a `handler for Db` that went stale two
  commits earlier. `scripts/check-docs.sh` takes page arguments, so one page can
  be checked while it is being written.

- **A package's other programs go in `src/bin/`.** One file per program, each
  built with the package's modules and not with the others, each named after
  its file: `src/bin/backfill.kh` becomes `build/backfill.exe` beside
  `build/<package>.exe`. `khora build .` builds all of them; `khora run .` runs
  the package's own and names the others when there is no `src/main.kh`.

- **`examples/khq`**, a query language over JSON: about 3,600 lines across ten
  modules, with thirty-four tests. The largest Khora program written, and the
  first to put weight on the language rather than demonstrate a feature. What
  it found on the way is in errata 67 and Roadmap #164.
- **Every documentation page says which commit it was built from**, linked to
  that commit on GitHub, with the release beside it.
- **Short paths on the site**: `/install`, `/guide`, `/reference`, `/stdlib`,
  `/versioning`, `/limitations`, `/releases`, `/source`, `/security`,
  `/contributing`, `/changelog`.
- **`/docs/performance/`**, which publishes the benchmark methodology and no
  numbers — the load generator is currently the limit and the same
  configuration does not repeat to within 1.85×.

- **`Float::of_string`.** `Float` was the only primitive with no way in from
  text. It existed privately in `std::json`, whose comment said it belonged in
  `core` as soon as a second caller appeared; `examples/khq` is that caller.
  The shape is JSON's, so `+1`, `1.`, `1e`, `1 2` and `inf` are refused.
- **`String::chars_between`.** How many characters lie between two byte
  offsets — what a caret needs, and what neither `char_length` nor
  `byte_length` could answer.

- **The rollback-failure policy is tested, and its one gap is written down.**
  `std::db` discards a failed rollback on purpose: the caller is told
  `RolledBack` with the body's reason, because the engine's complaint about a
  rollback is a worse thing to report than the reason it was needed. On the
  cancellation path there is no caller to tell, so a connection can return to a
  pool having neither committed nor, as far as anything knows, rolled back.
  Named in `std::db`'s module documentation.
- **A pooled connection is proved to come back rolled back.** `with_db` opens a
  region for the lease and `transaction` opens one for the rollback inside it;
  the whole of the pool's correctness is that the inner finalizer runs first.
  Asserted now as an ordered transcript.

- **A `Char` type, written `'a'`.** One Unicode scalar value in thirty-two bits,
  with the string escapes and `Eq`, `Ord`, `Show`, `Hash`. `Char::code` and
  `Char::from_code` cross to and from `Int`; `from_code` stops the program on a
  surrogate or a number past `0x10FFFF`, because neither is a character.
- **A character-boundary string API**: `String::is_char_boundary`,
  `next_boundary`, `previous_boundary`, `char_at`, `chars` and `char_length`.
  `String::slice` counts bytes and stops the program when a cut lands inside a
  character; until now there was no way to *ask*, so a program truncating text
  it did not write was one non-ASCII input from dying.
- **`std::schema`**: a `Schema<A>` that describes a value and knows nothing
  about where the bytes came from, reporting every problem rather than the
  first. `std::config`'s types are its first client.
- **A misplaced-main lint.** A `main` outside `src/main.kh` or `src/bin/` is
  reported, which is the convention the toolchain assumes.
- **`Eq`, `Ord`, `Show` and `Hash` for the fixed-width integers** — 28 impls
  that were missing.
- **Auto-import quick fix** in the editor: the compiler already named the
  module, and now the editor can apply the import.
- **A toolchain indicator in the editor's status bar**, showing which compiler
  answered and why that one.
- **`khora --version` carries the commit and the target triple**, so a bug
  report names a compiler somebody else can find.
- **`CONTRIBUTING.md`, this file, and a public compatibility policy.**

### Changed

- **The published documentation stopped explaining itself to its authors.**
  About thirty passages of implementation history — what a function used to do,
  which attempt fixed it, what a previous version of the note said — are gone
  from the standard-library pages, along with sixty-six references to files
  inside the repository. A `docs/design/*.md` path that made a claim about what
  the document contains is now a link to GitHub; one that was the whole
  sentence is gone. Rationale for current behaviour stays, and so do migration
  notes that happen to be phrased as history. `scripts/no-maintainer-notes.sh`
  is a gate step so it does not come back.

- **The Guide is gone; the Language Reference absorbed it.** Fourteen of the
  Guide's fifteen pages were a second telling of a Reference page — the same
  constructs, one register apart — and keeping both in step with a compiler
  that is still moving was a standing cost that bought a reader nothing. Every
  `/docs/guide/*` path redirects to the page that took its material, the
  Reference's index opens with the reading order the Guide provided, and the
  Cookbook, which never overlapped either, is untouched. `khora test` and
  `khora bench` are now `/docs/reference/testing`, and packages, dependencies
  and the lockfile are `/docs/reference/modules-and-packages`.

- **`std::schema` and `std::decimal` have prose pages.** `/docs/stdlib/schema`
  says what a `Schema` is and why it is a decoder and an untyped `Shape` in one
  record, which the generated API page could show but not explain;
  `/docs/stdlib/decimal` carries the arithmetic-by-method rule, what scale does
  to a long chain, and why the significand is 128 bits. Both were reachable
  only through a generated signature list before.

- **A capability whose type is not imported says so.** Importing `nursery` and
  not `Nursery` gave ``Nursery has no method `adopt` ``, which is false twice
  over. The message now names the import to write. A misspelled method on a
  type that *is* imported is still reported as a misspelling.
- **A capability that shadows a function of the same name says which is
  which.** `fn f() -> () with { nursery: Nursery }` binds `nursery` in the
  body, so the body's `nursery(..)` calls the capability; the message was
  ``Nursery is not a function``, about a type the reader never wrote.

- **`/docs/reference/modules-and-packages` shows a dependency**, rather than
  describing one: `git`, `rev` and `subdir`, what `khora install` does that
  editing the manifest cannot, a real lockfile entry, that the checksum is
  verified rather than only recorded, and what `publish` means.

- **An impl's bounds are part of whether it applies.** Finding
  `impl<A: Show> Show for Result<A, E>` by its head said a `Result` *can* be
  shown; whether this one can depends on what is in it.
- **`khora new` scaffolds a two-line `.gitignore`** naming `build/`, replacing
  four patterns that named the files a build used to leave among the sources.
- **The trap message is a whole sentence**, written by whoever raises it,
  rather than assembled from fragments.

## 0.1.0-rc.3 — 2026-08-27

The third release candidate. No changelog was kept for the candidates; `git log`
between the tags is the record, and the entries above cover everything since.

## 0.1.0-rc.2 — 2026-08-26

## 0.1.0-rc.1 — 2026-08-26

The first packaged build: installers, checksums, and a release workflow that
compiles a program with the artifact before publishing it.
