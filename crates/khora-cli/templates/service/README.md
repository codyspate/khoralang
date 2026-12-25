# my_service

An HTTP service in [Khora](https://khoralang.com). It adds users and reads them back, and keeps
them in memory.

```sh
khora test
khora run
```

```sh
curl -i localhost:8080/users -d '{"name":"Ada","email":"ada@example.com"}'   # 201
curl -i localhost:8080/users/1                                               # 200
curl -i localhost:8080/users -d '{"name":"","email":7}'                      # 400, and both fields named
```

## Settings

| Variable | Default | |
| --- | --- | --- |
| `PORT` | `8080` | 1024 to 65535 |
| `LOG_LEVEL` | `info` | `trace`, `debug`, `info`, `warn` or `error` |
| `REQUEST_LIMIT_MS` | `5000` | A request still running after this is answered 503 |

A bad value stops the program at the start, with one line for each.

## Layout

- `src/main.kh`: the settings, and the real implementation of everything the service uses.
- `src/routes.kh`: the routes, and the one place an error becomes a status.
- `src/users.kh`: the users, their errors, and the store. A database is another `handler for Users`.
- `khora.toml`: the compiler version, and what the program may reach. The rest is refused.

`GET /health` answers 200 while the program is up. Logs are JSON lines on standard error. On SIGTERM
the service finishes the requests it has begun, for up to eight seconds, and exits with status 130.

## Ship it

```sh
docker build -t my-service .
docker run --rm -p 8080:8080 my-service
```

The image holds one static program, run as a user that is not root. `.github/workflows/ci.yml`
checks, tests and builds each pull request and each push to `main`. Both install the compiler version `khora.toml` pins.
