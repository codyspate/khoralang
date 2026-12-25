#!/bin/sh
# Plants mistakes in a scratch page and expects `check-docs.sh` to name every
# one of them, and correct blocks in a second page and expects it to pass.
#
# The mistakes are the kind `check-docs.sh` once let through: a wrong argument
# to a capability the block uses by its usual label and never declares, as
# `client.send(Request::get(url))` was on the HTTP page. The correct blocks
# bind one of those names to something else, which must not be held to the
# label's type.
#
#     sh scripts/plant-doc-cases.sh
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

work=$(mktemp -d "${TMPDIR:-/tmp}/khora-plant-docs.XXXXXX")
trap 'rm -rf "$work"' EXIT INT TERM
# The gate keeps its scratch directory when it fails, which it does here on
# purpose, so it is given one that goes with this script's.
TMPDIR=$work
export TMPDIR

# block <page>, with the block on standard input
block() {
    { printf '```khora\n'; cat; printf '```\n\n'; } >> "$work/$1.md"
}

printf '%s\n' 'let answer = client.send(Request::get("http://127.0.0.1/health"));' | block wrong
printf '%s\n' 'log.shout("x");' | block wrong
printf '%s\n' 'let next = String::byte_length(port);' 'print("${next}");' | block wrong
printf '%s\n' 'fn one() -> Int { 1 }' '' 'let x = nonces.fill(32);' | block wrong
printf '%s\n' '// client is the one from above' 'match client.send(Request::get("http://a:${port}/")) {' \
    '  Result::Err(_) => eprint("${port}"),' '  Result::Ok(_) => print("up"),' '}' | block wrong
printf '%s\n' 'Clock.sleep(10);' | block wrong
printf '%s\n' 'let now = Clock;' | block wrong
printf '%s\n' 'let answer = client.send(HttpClient)!;' | block wrong
wrong=8

printf '%s\n' '{ db: Db, clock: Clock }' | block right
printf '%s\n' 'DbError + ValidationError + HttpError' | block right
printf '%s\n' '()' '(Int, String)' | block right
printf '%s\n' 'let answer = client.send(Call::get("http://127.0.0.1:${port}/health"));' | block right
printf '%s\n' 'let port = "eighty";' 'print(port);' | block right
printf '%s\n' 'let (port, url) = ("eighty", 1);' 'print("${port}${url}");' | block right
printf '%s\n' 'match Option::Some("x") {' '  Option::Some(port) => print(port),' '  Option::None => (),' '}' | block right
printf '%s\n' 'with { client: HttpClient::real() } {' '  let _ = client.send(Call::get("http://a/"));' '}' | block right

fail=0
if sh scripts/check-docs.sh "$work/wrong.md" > "$work/out" 2>&1; then
    echo '  FAILED  a page of planted mistakes passes' >&2
    fail=1
fi
found=$(grep -c 'wrong.md:[0-9]* does not type-check' "$work/out" || true)
if [ "$found" -ne "$wrong" ]; then
    echo "  FAILED  $found of $wrong planted mistakes were found:" >&2
    sed 's/^/    /' "$work/out" >&2
    fail=1
else
    echo "  ok      $found of $wrong planted mistakes are found"
fi
if sh scripts/check-docs.sh "$work/right.md" > "$work/out" 2>&1; then
    echo '  ok      the correct blocks pass'
else
    echo '  FAILED  a correct block is refused:' >&2
    sed 's/^/    /' "$work/out" >&2
    fail=1
fi
exit "$fail"
