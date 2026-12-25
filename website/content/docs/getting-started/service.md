---
title: Build a service
sidebar:
  order: 3
---

`khora new --service` writes a small HTTP service with the setup a production
one needs already in place: validated input, typed errors, a store you can
replace in a test, settings from the environment, logs, a time limit on each
request, strict lints, a CI workflow and a Dockerfile. An `AGENTS.md` tells
coding agents the commands, the layout and the mistakes to avoid. This page takes
it from nothing to a running service with a change of your own in it.

## Create it

You need Khora and a linker; [Installation](/docs/getting-started/installation/)
has both. Then:

```bash
khora new my-api --service
cd my-api
khora test
khora run
```

```text
listening on 0.0.0.0:8080
```

Nothing is downloaded and no database is needed. The directory is `my-api` and
the package is `my_api`, because a package name is part of every module path
and cannot have a hyphen in it.

In another terminal:

```bash
curl localhost:8080/users -d '{"name":"Ada","email":"ada@example.com"}'
curl localhost:8080/users/1
curl localhost:8080/users -d '{"name":"","email":7}'
```

```text
{"id":1,"name":"Ada","email":"ada@example.com"}
{"id":1,"name":"Ada","email":"ada@example.com"}
{"error":"some fields are not valid","fields":[{"path":"name","message":"name must be at least 1 character"},{"path":"email","message":"email should be text, and is 7"}]}
```

The last answer has status 400 and names every bad field, not only the first.

## Read it

There are three source files.

**`src/users.kh` is the domain**, and knows nothing of HTTP. It says what can go
wrong, and what a store of users can do:

```khora
pub type UserError =
  | NotFound(id: Int)
  | EmailTaken(email: String)
  /// The store did not answer. A database raises it; `Users::in_memory` never does.
  | Unavailable(reason: String);

/// Where users are kept.
pub effect Users {
  find: Int -> User raises UserError,
  add: NewUser -> User raises UserError,
}
```

An `effect` is an interface that a function asks for in its signature. The
second line of this one says it uses a store, and the third how it can fail:

```khora
pub fn register(new: NewUser) -> User
  with { users: Users }
  raises UserError
{
  users.add({ name: new.name, email: String::lower(new.email) })!
}
```

**`src/routes.kh` turns requests into calls and results into responses.** One
function decides which status each error gets:

```khora
fn refused(why: UserError) -> Response
  with { log: Log }
{
  match why {
    UserError::NotFound(id) => problem(404, "there is no user ${id}"),
    UserError::EmailTaken(email) => problem(409, "${email} is taken"),
    UserError::Unavailable(reason) => {
      error("users are unavailable: ${reason}");
      problem(503, "try again later")
    },
  }
}
```

**`src/main.kh` reads the settings and starts the server.** It is the only place
that makes a real clock, a real network and a real store. A test makes its own,
which is how this one checks what happens when the store fails:

```khora
const failing_users = handler for Users {
  find: fn id => if id == 1 { ada() } else { raise UserError::Unavailable("connection refused") },
  add: fn _ => raise UserError::Unavailable("connection refused"),
};
```

## Change it

Say nobody may register as `admin`. That is a new way to fail, so it is a new
case in `src/users.kh`:

```khora
pub type UserError =
  | NotFound(id: Int)
  | EmailTaken(email: String)
  | NameReserved(name: String)
  /// The store did not answer. A database raises it; `Users::in_memory` never does.
  | Unavailable(reason: String);
```

and a line at the start of `register`:

```khora
pub fn register(new: NewUser) -> User
  with { users: Users }
  raises UserError
{
  if String::lower(new.name) == "admin" { raise UserError::NameReserved(new.name) };
  users.add({ name: new.name, email: String::lower(new.email) })!
}
```

`khora check` finds what is left to do:

```text
error: this `match` is not exhaustive: pattern `UserError::NameReserved(_)` not covered
  --> ./src/routes.kh:49:3
   |
49 |   match why {
   |   ^^^^^^^^^^^
```

Nobody has said which status the new error is. In `refused`, add:

```khora
UserError::NameReserved(name) => problem(409, "${name} is reserved"),
```

Then a test at the end of `src/routes.kh`:

```khora
test "a reserved name is a 409" {
  with { users: Users::in_memory(), log: Log::none() } {
    let refusal = create(post(`{"name":"Admin","email":"a@example.com"}`));
    assert(refusal.status == 409);
    assert(refusal.body == `{"error":"Admin is reserved"}`);
  }
}
```

```bash
khora test
khora run
curl localhost:8080/users -d '{"name":"admin","email":"a@example.com"}'   # in another terminal
```

```text
{"error":"admin is reserved"}
```

## Let it reach something

`khora.toml` lists what the program may reach, and everything else is refused:

```toml
[permissions]
default = "deny"
listen = ["1024-65535"] # any port `PORT` may name
env = ["PORT", "LOG_LEVEL", "REQUEST_LIMIT_MS"]
network = [] # hosts to connect to, as "api.example.com:443"
process = [] # programs to run, as "git"

[permissions.fs]
read = [] # paths, as "./data/**"
write = []
```

Code that needs more gets a line here, where a reviewer sees it. Making a real
capability with nothing granted is an error when the program is checked. One
that is refused as it runs, and that nothing catches, names the entry to add:

```text
khora: `IoError` reached the entry point and nothing handled it
  value: IoError::Denied(/etc/hostname)
  fix: khora.toml does not allow this. Under `[permissions.fs]`, add "/etc/hostname" to `read`, as in `read = ["/etc/hostname"]`, or to `write` if the program was writing
```

[Manifest permissions](/docs/reference/capabilities/#manifest-permissions) has
the rules for each kind.

## Settings

| Variable | Default | |
| --- | --- | --- |
| `PORT` | `8080` | 1024 to 65535 |
| `LOG_LEVEL` | `info` | `trace`, `debug`, `info`, `warn` or `error` |
| `REQUEST_LIMIT_MS` | `5000` | A request still running after this is answered 503 |

A bad value stops the program before it listens, with one line for each:

```text
PORT must be between 1024 and 65535
LOG_LEVEL should be trace, debug, info, warn or error, and is "loud"
```

A new setting is a field of `Settings` in `src/main.kh` and a name under `env`.

## Ship it

```bash
docker build -t my_api .
docker run --rm -p 8080:8080 my_api
```

The image is the program and a set of CA certificates, on an empty base, and
runs as a user that is not root. The GitHub workflow in
`.github/workflows/ci.yml` runs for each pull request and each push to `main`. It
checks the code and its format, runs the tests, and builds the program and the
image. Both read the compiler version from `khora.toml`, so it is written once.

On `SIGTERM` the service stops accepting, finishes the requests it has begun for
up to eight seconds, and exits with status 130.
[Containers](/docs/deployment/containers/#health-and-shutdown) has the grace
periods of the usual runtimes.

## In a workspace

Inside a [workspace](/docs/reference/manifest/#workspace--several-packages-built-together)
that lists the directory, the service takes the version, compiler, format and
lints the root sets. It gets no workflow and no Dockerfile: GitHub reads workflows
only at the root of a repository, and an image built from the member's directory
would be missing the root's `khora.toml`. The same goes for a service anywhere
below a `khora.toml` that pins the compiler, listed or not. If `[workspace.policy]` does not let
the service listen or read variables, `khora new` prints the line to add.

`--service` does not combine with `--lib`: a library is imported by a program,
and this is a program.

## What to replace first

- **The store.** Write another `handler for Users`; the [PostgreSQL
  package](/docs/packages/postgres/) has the driver. Nothing in `routes.kh`
  changes. [Put a whole service together](/docs/cookbook/whole-service/) has a
  pool in a service, and a retry that cannot apply a change twice.
- **Who may call it.** There is no authentication.
- **`/health`** answers 200 while the program is up. It asks nothing of the store.
- **The router's own answers**, such as the 404 for a path it does not have, are
  plain text and [are not logged](/docs/cookbook/http-service/#answers-no-handler-sees).
