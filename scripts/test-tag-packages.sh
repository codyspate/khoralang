#!/bin/sh
# The release workflow's package-tag step lists exactly the first-party
# package versions that have no tag yet, and tags nothing unless told to.
#
#     sh scripts/test-tag-packages.sh
#
# A scratch repository with five members under `packages/`, pushed to a bare
# `origin` beside it:
#
#   a  own version 0.2.0, tagged only at 0.1.0         -> listed
#   b  own version 0.1.0, tagged at 0.1.0              -> not listed
#   c  inherits the workspace's 0.1.0, never tagged    -> listed
#   d  no `publish = true`                             -> not listed
#   e  own version 0.3.0, tagged on `origin` only      -> not listed
#
# Then `--push` tags and pushes the two, and a second listing is empty.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
script="$root/scripts/tag-packages.py"
work=$(mktemp -d "${TMPDIR:-/tmp}/khora-tag-packages-test.XXXXXX")
trap 'rm -rf "$work"' EXIT INT TERM

fail() {
    echo "test-tag-packages.sh: $*" >&2
    exit 1
}

g() {
    git -c user.name=t -c user.email=t@example.com "$@"
}

git init -q --bare -b main "$work/origin.git"
repo="$work/repo"
git init -q -b main "$repo"
cd "$repo"
git remote add origin "$work/origin.git"

cat > khora.toml <<'EOF'
[workspace]
members = ["packages/*"]

[workspace.package]
version = "0.1.0"
EOF
member() {
    mkdir -p "packages/$1/src"
    printf '[package]\nname = "%s"\n%s\n%s\n' "$1" "$2" "$3" > "packages/$1/khora.toml"
    printf 'module %s::lib;\n' "$1" > "packages/$1/src/lib.kh"
}
member a 'version = "0.1.0"' 'publish = true'
member b 'version = "0.1.0"' 'publish = true'
member c 'version.workspace = true' 'publish = true'
member d 'version = "0.1.0"' ''
member e 'version = "0.3.0"' 'publish = true'
g add -A
g commit -q -m first
g tag -a packages/a/v0.1.0 -m a
g tag -a packages/b/v0.1.0 -m b
member a 'version = "0.2.0"' 'publish = true'
g commit -q -am second
g push -q origin main packages/a/v0.1.0 packages/b/v0.1.0
# `e`'s release exists on origin and not in this clone.
g tag -a packages/e/v0.3.0 -m e
g push -q origin packages/e/v0.3.0
g tag -d packages/e/v0.3.0 > /dev/null

listed=$(python3 "$script" | tr -d '\r')  # Windows' Python ends lines with CRLF
expected=$(printf 'packages/a/v0.2.0\npackages/c/v0.1.0')
[ "$listed" = "$expected" ] || fail "listed:
$listed
expected:
$expected"
[ -z "$(git tag --list 'packages/a/v0.2.0' 'packages/c/v0.1.0')" ] || fail "a listing created a tag"
[ -z "$(git ls-remote --tags origin 'packages/a/v0.2.0')" ] || fail "a listing pushed a tag"

# A push that is refused leaves no tag here, which the next listing would
# take for a release. The hook refuses one of the two; neither is pushed.
printf '#!/bin/sh\ncase "$1" in refs/tags/packages/c/*) exit 1 ;; esac\n' > "$work/origin.git/hooks/update"
chmod +x "$work/origin.git/hooks/update"
if GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.com GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.com \
    python3 "$script" --push > "$work/out" 2>&1; then
    fail "a refused push should fail: $(cat "$work/out")"
fi
rm "$work/origin.git/hooks/update"
listed=$(python3 "$script" | tr -d '\r')
[ "$listed" = "$expected" ] || fail "after a refused push, listed:
$listed
expected:
$expected"

# `--push` makes them, on HEAD, annotated, and on origin.
GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.com GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.com \
    python3 "$script" --push > /dev/null
head=$(git rev-parse HEAD)
for tag in packages/a/v0.2.0 packages/c/v0.1.0; do
    [ "$(git rev-parse "$tag^{commit}")" = "$head" ] || fail "$tag is not on HEAD"
    [ "$(git cat-file -t "$tag")" = tag ] || fail "$tag is not annotated"
    [ -n "$(git ls-remote --tags origin "$tag")" ] || fail "$tag was not pushed"
done
[ -z "$(python3 "$script")" ] || fail "a second listing should be empty"

# A version below its newest tag is refused, not tagged out of order.
member b 'version = "0.0.9"' 'publish = true'
g commit -q -am third
if python3 "$script" > "$work/out" 2>&1; then
    fail "a version older than its tag was listed: $(cat "$work/out")"
fi
grep -q 'packages/b' "$work/out" || fail "the refusal should name packages/b: $(cat "$work/out")"

# An uncommitted version is not tagged onto HEAD, whose manifest says
# another: that tag is one every resolver refuses.
member b 'version = "0.1.0"' 'publish = true'
g commit -q -am fourth
member b 'version = "0.2.0"' 'publish = true'
if GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.com GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.com \
    python3 "$script" --push > "$work/out" 2>&1; then
    fail "an uncommitted version was tagged: $(cat "$work/out")"
fi
grep -q 'uncommitted' "$work/out" || fail "the refusal should say why: $(cat "$work/out")"
[ -z "$(git tag --list 'packages/b/v0.2.0')" ] || fail "an uncommitted version was tagged"

echo "test-tag-packages.sh: ok"
