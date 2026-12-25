# my_service

Instructions for coding agents. `README.md` says what the service does and how to run it.

## Before you finish

All three must pass:

```sh
khora check .
khora fmt . --check
khora test .
```

`khora fmt .` formats the files. `khora check . --fix` applies the corrections the compiler is sure
of. Fix the first error and check again: the ones after it are often caused by it.

## Look it up, do not guess

Khora is newer than most training data, and it is not Rust or TypeScript.

- `khora std search <word>` finds what the standard library has, with its signature. If it finds
  nothing, do not assume the function exists.
- `khora mcp` answers the same questions, and checks code, for a client that speaks the Model Context
  Protocol.
- https://khoralang.com/llms.txt lists the documentation. Read the version `[toolchain]` pins, in
  `khora.toml` here or in a directory above, or `next` for a release candidate.

## Where things go

- `src/users.kh` holds the domain and knows nothing of HTTP. A new way to fail is a case of
  `UserError`.
- `src/routes.kh` holds the routes. `refused` is the one place an error becomes a status, and the
  build stops there until a new case has one.
- `src/main.kh` reads the settings and makes the real implementations.
- Tests sit beside the code they test, and replace an effect with a `handler for` it.

## What is easy to get wrong

- **Import everything but the basic types.** `Option`, `Result`, `List`, `print` and `assert` come
  from `std::core`. `[a, b]` needs `List`, and `for` needs `Iterator` and `Step`.
- **`!` marks a call that can raise.** It does not unwrap a `Result` or an `Option`: `match` on those.
- **`catch` follows a call**, as in `create(id)! catch { why => refused(why) }`, not the block of a
  `match` arm.
- **A signature names what the function reaches**, as `with { users: Users }`, and the body calls it by
  that name: `users.find(id)!`. If the compiler asks for a capability, add it to the signature and to
  the callers.
- **`Clock::real()`, `Net::real()` and the like are made in `main` or in a test**, nowhere else.
- **A refusal while the program runs, such as `Denied`, means `khora.toml` does not allow it.** Add the
  one entry the message names: a host, port, variable or program under `[permissions]`, a path under
  `[permissions.fs]`. Do not set `default = "allow"`.
- **`+`, `-` and `*` stop the request when the result does not fit.** For numbers a client sends, use
  `Int::checked_add` and its relatives, or bound them in the schema.
- **Do not turn a lint off to make a check pass.** Change the code.
