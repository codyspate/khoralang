#!/bin/sh
# Installs the Khora toolchain.
#
#     curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh | sh
#
# Downloads the release for this platform, checks it against the published
# checksum, and unpacks it into ~/.khora. On a Linux whose glibc is older than
# the release needs, that is the static musl build. Nothing is compiled, and
# the only thing written outside that directory is a PATH line appended to
# whichever of ~/.profile, ~/.bashrc and ~/.zshrc already exist.
#
# **Run this once.** After it, `khora` manages itself: `khora toolchain update`
# gets the next release, `khora toolchain install` gets a particular one, and
# `khora toolchain default` chooses between them. There is no second program to
# learn -- what this script exists for is the moment before there is a `khora`
# at all.
#
# Running it again replaces the `khora` on the PATH, which nothing else does.
# It replaces only what a release holds. Every installed toolchain, the package
# store and the cache stay, and the version it replaces is kept as a toolchain,
# because a project may be pinned to it. The default is cleared, so that
# `khora --version` is what was just installed.
#
#     --pre                 the newest release, candidates included
#     --version 0.2.0-rc.1  a particular release, latest or not
#     --to DIR              somewhere other than ~/.khora
#     --no-modify-path      never touch a shell profile
#     --print-target        print which build this machine gets, and stop
#     --from DIR            install the archive in DIR rather than downloading
#                           it; needs --version
#     --target TRIPLE       install this build rather than the one detected;
#                           KHORA_INSTALL_TARGET says the same
#
# **Two channels, and GitHub already had them.** A candidate is published as a
# *pre-release*, which is installable by name and is excluded from the API's
# idea of "latest" — so a plain `curl | sh` never reaches one, and `--pre` is
# how somebody volunteers to test. Candidates are their own versions,
# `0.2.0-rc.1` then `-rc.2`; the stable release is `0.2.0`, built from the same
# commit as the last candidate. Nothing is promoted: a build is what it was
# published as, and a version number never changes meaning.
#
# **A script piped into a shell is a thing to read first**, and this one is
# short on purpose. It fetches two files, verifies the second against the
# first, and unpacks. No root and no package manager. `rm -rf ~/.khora` and
# deleting the PATH line, which carries a mark saying whose it is, undo it.
set -eu

# **Not `sed "$0"`, which is how this was written and why `--help` was broken.**
# Piped into a shell there is no script file to read back -- `$0` is `sh` --
# so the documented form printed `sed: can't read sh` and exited 0. It was also
# pinned to a line range, so editing the header above silently changed what the
# help said.
usage() {
    cat <<'END'
Installs the Khora toolchain into ~/.khora.

    curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh | sh

    --pre                 the newest release, candidates included
    --version 0.1.0-rc.2  a particular release, latest or not
    --to DIR              somewhere other than ~/.khora
    --no-modify-path      never touch a shell profile
    --print-target        print which build this machine gets, and stop
    --from DIR            install the archive in DIR rather than downloading
                          it; needs --version
    --target TRIPLE       install this build rather than the one detected,
                          such as x86_64-unknown-linux-musl; the environment
                          variable KHORA_INSTALL_TARGET says the same

Arguments need `sh -s --` when this is piped:

    curl -fsSL .../install.sh | sh -s -- --pre

A candidate is published as a pre-release, and a plain run takes only the
newest release that is not one -- so it never reaches a candidate, and --pre
is how somebody volunteers to test. It means "candidates as well", not
"candidates only".

Run again, it replaces the khora on the PATH and keeps every other installed
toolchain, the version it replaces included.

Nothing is compiled and nothing needs root. To uninstall, `rm -rf ~/.khora`
and delete the PATH line marked "added by the Khora installer" from your shell
profile.
END
}

REPO="codyspate/khoralang"

# With this set, `cd` looks for a relative directory somewhere else first, and
# prints where it went.
unset CDPATH

# **The oldest glibc the published Linux build runs on.** Not a preference: a
# glibc program carries the symbol versions of the machine that compiled it,
# the Linux release is compiled on GitHub's `ubuntu-latest` runner
# (`.github/workflows/release.yml`), and that runner is Ubuntu 24.04, whose
# glibc is 2.39. The 0.1.0 binary asks for `GLIBC_2.39` and will not start
# against anything older.
#
# So this number is a fact about the release rather than a policy, and it moves
# only when the image that builds the release moves. Anybody changing the
# runner there has to change it here, and `scripts/check-install.sh` is what
# says whether the pair is still telling the truth. `khora toolchain install`
# has the same number, and a test compares them.
#
# An older glibc takes the static musl build instead, which has no such number.
MIN_GLIBC="2.39"
HOME_DIR="${KHORA_HOME:-$HOME/.khora}"
VERSION=""
NUMBER=""
PRERELEASE=0
MODIFY_PATH=1
PRINT_TARGET=0
FROM=""
# A build named by the caller, which detection then does not overrule.
TARGET="${KHORA_INSTALL_TARGET:-}"

while [ $# -gt 0 ]; do
    case "$1" in
        --version) VERSION="$2"; shift 2 ;;
        --pre|--prerelease) PRERELEASE=1; shift ;;
        --to) HOME_DIR="$2"; shift 2 ;;
        --no-modify-path) MODIFY_PATH=0; shift ;;
        --print-target) PRINT_TARGET=1; shift ;;
        --from) FROM="$2"; shift 2 ;;
        --target) TARGET="$2"; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done

say() { printf '%s\n' "$*"; }
die() { printf 'install: %s\n' "$*" >&2; exit 1; }
need() { command -v "$1" > /dev/null 2>&1 || die "this needs \`$1\` and cannot find it"; }

# The installation page for the version being installed.
#
# **Not `/docs/getting-started/..`, which is the newest stable release's
# page.** Somebody whose candidate will not start was sent to instructions for
# the release before it. `/docs/v0.5/` answers from the first 0.5.0 candidate
# on: the site sends it to the unreleased pages until 0.5.0 has its own.
docs_page() {
    case "$NUMBER" in
        0.*) tree="v$(printf '%s' "$NUMBER" | cut -d. -f1,2)/" ;;
        *) tree="v$(printf '%s' "$NUMBER" | cut -d. -f1)/" ;;
    esac
    printf 'https://khoralang.com/docs/%sgetting-started/installation/' "$tree"
}

# --- which build ------------------------------------------------------------

# Whether this Linux machine's C library is musl -- Alpine, and anything else
# built on it -- which takes the musl build: a static `khora` that needs no C
# library at all. The glibc build cannot start there.
#
# **`ldd` decides, because it belongs to the C library.** glibc's prints
# `ldd (GNU libc) 2.39` and musl's prints `musl libc (x86_64)`, to stderr and
# with a non-zero exit, so both streams are read and the status is not. The
# loader file `/lib/ld-musl-*` is not enough on its own: Debian and Ubuntu ship
# a `musl` package that installs one beside glibc, and that machine is a glibc
# one. It is the answer only when `ldd` gives none, which is a container that
# left `ldd` out, and only with no glibc loader beside it.
is_musl() {
    if command -v ldd > /dev/null 2>&1; then
        answer=$(ldd --version 2>&1 || true)
        case "$answer" in
            *musl*) return 0 ;;
            *GNU*|*GLIBC*|*glibc*) return 1 ;;
        esac
    fi
    for glibc in /lib64/ld-linux-*.so.* /lib/ld-linux-*.so.*; do
        [ -e "$glibc" ] && return 1
    done
    for loader in /lib/ld-musl-*; do
        [ -e "$loader" ] && return 0
    done
    return 1
}

triple() {
    # **A named build is taken as named**, so a machine detection gets wrong
    # can still be installed on, and a glibc too old for the glibc build can
    # take the static musl one. Only the triples a release publishes are
    # accepted: anything else would download nothing and say so less clearly.
    if [ -n "$TARGET" ]; then
        case "$TARGET" in
            x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu|\
            x86_64-unknown-linux-musl|aarch64-unknown-linux-musl|\
            aarch64-apple-darwin)
                printf '%s' "$TARGET"
                return 0
                ;;
            *) die "--target $TARGET is not a build this installer knows; the Linux and macOS ones are
  x86_64-unknown-linux-gnu  aarch64-unknown-linux-gnu
  x86_64-unknown-linux-musl aarch64-unknown-linux-musl
  aarch64-apple-darwin" ;;
        esac
    fi
    os=$(uname -s)
    arch=$(uname -m)
    case "$os" in
        Linux)
            if is_musl; then
                suffix="unknown-linux-musl"
            else
                suffix="unknown-linux-gnu"
            fi
            ;;
        Darwin) suffix="apple-darwin" ;;
        MINGW*|MSYS*|CYGWIN*)
            die "on Windows use PowerShell:
  irm https://raw.githubusercontent.com/$REPO/main/install.ps1 | iex" ;;
        *) die "unsupported system: $os" ;;
    esac
    case "$arch" in
        x86_64|amd64) cpu="x86_64" ;;
        arm64|aarch64) cpu="aarch64" ;;
        *) die "unsupported processor: $arch" ;;
    esac
    printf '%s-%s' "$cpu" "$suffix"
}

# --- what the compiler cannot bring with it ---------------------------------

# Whether this machine has what `khora build` links with: a C driver, and for a
# musl build a linker beside it. **On Alpine, `clang` alone does not link.** Its
# package brings the driver and no linker, and `clang` then fails with
# `posix_spawn failed: No such file or directory`.
has_linker() {
    driver=0
    linker=0
    for tool in clang cc gcc; do
        command -v "$tool" > /dev/null 2>&1 && driver=1
    done
    case "$TRIPLE" in
        *-musl)
            for tool in ld.lld ld; do
                command -v "$tool" > /dev/null 2>&1 && linker=1
            done
            ;;
        *) linker=1 ;;
    esac
    [ "$driver" = 1 ] && [ "$linker" = 1 ]
}

# The command that installs one here, or nothing on a system this does not
# know. The compiler prints the same when a build finds no linker, from its own
# copy of this table (`linux_linker_command`); a test compares the two. No
# `sudo` for root, whose images often have none, and none on Alpine, which has
# none until it is installed.
linker_command() {
    if [ "$(uname -s)" = "Darwin" ]; then
        printf 'xcode-select --install'
        return 0
    fi
    sudo="sudo "
    [ "$(id -u 2> /dev/null)" = 0 ] && sudo=""
    ids=$({ cat /etc/os-release 2> /dev/null || cat /usr/lib/os-release 2> /dev/null; } \
        | awk -F= '$1 == "ID" || $1 == "ID_LIKE" { gsub(/["\047]/, "", $2); print $2 }')
    for id in $ids; do
        case "$id" in
            debian|ubuntu)      printf '%sapt install gcc libc6-dev' "$sudo"; return 0 ;;
            fedora|rhel|centos) printf '%sdnf install gcc' "$sudo"; return 0 ;;
            arch)               printf '%spacman -S gcc' "$sudo"; return 0 ;;
            suse|opensuse)      printf '%szypper install gcc' "$sudo"; return 0 ;;
            alpine)             printf 'apk add clang lld'; return 0 ;;
        esac
    done
}

# **Said last, and only said.** It used to come before the download, where
# thirty lines followed it, and the first build was where somebody learned of
# it. Not a refusal: somebody may be installing on one machine to build on
# another. And nothing is installed for them: that needs root, which this
# script never asks for.
report_linker() {
    has_linker && return 0
    say ""
    say "  One thing is missing: \`khora build\` links programs with a C compiler"
    say "  and its linker, and they were not found on PATH."
    install_with=$(linker_command)
    if [ -n "$install_with" ]; then
        say "  To install them:"
        say ""
        say "    $install_with"
    else
        say "  To get them, install \`clang\` or \`gcc\` from your package manager."
    fi
}

# **The C library is not a warning, because the binary cannot start without
# it.** The linker above is missing at *build* time and only for programs;
# a glibc older than the one the release was compiled against stops `khora`
# itself, on every command, including `--version`. So it is read before eighty
# megabytes are downloaded, and an older one takes the musl build.
#
# `ldd --version` prints the version on its first line, last field:
#
#     ldd (Debian GLIBC 2.36-9+deb12u14) 2.36
#     ldd (Ubuntu GLIBC 2.39-0ubuntu8.8) 2.39
#
# A C library that is not glibc answers differently or not at all -- musl's
# `ldd` prints usage to stderr and exits 1 -- and an unreadable answer is
# treated as no answer. Guessing "too old" from a line this does not recognise
# would refuse installs that work; the check after unpacking is the backstop
# for everything this cannot see.
host_glibc() {
    command -v ldd > /dev/null 2>&1 || return 0
    ldd --version 2>/dev/null | head -n 1 | awk '{ print $NF }' \
        | grep -E '^[0-9]+\.[0-9]+$' || true
}

# True when $1 is an older glibc than $2. Two numeric fields, compared as
# numbers: `2.9` is older than `2.36`, which a string comparison gets backwards.
glibc_older() {
    awk -v have="$1" -v want="$2" 'BEGIN {
        split(have, h, ".")
        split(want, w, ".")
        if (h[1] + 0 != w[1] + 0) { exit (h[1] + 0 < w[1] + 0) ? 0 : 1 }
        exit (h[2] + 0 < w[2] + 0) ? 0 : 1
    }'
}

# Whether release $1 has musl builds: every one from 0.5.0-rc.1 on. With no
# version, the one about to be chosen is taken to.
has_musl_build() {
    case "$1" in
        0.[0-4].*) return 1 ;;
    esac
    return 0
}

# Sets HAVE_GLIBC, and is true when the glibc build of the release cannot start
# here. Never for a musl build, which is static and asks nothing of the C
# library, nor for a C library whose version this cannot read.
glibc_too_old() {
    [ "$(uname -s)" = "Linux" ] || return 1
    case "$TRIPLE" in
        *-musl) return 1 ;;
    esac
    HAVE_GLIBC=$(host_glibc)
    [ -n "$HAVE_GLIBC" ] || return 1
    glibc_older "$HAVE_GLIBC" "$MIN_GLIBC"
}

# The build for release $1, in TRIPLE, given what `triple` said of the machine.
#
# **An old glibc is no reason to refuse where the musl build runs.** Debian 12
# and Ubuntu 22.04 were turned away with a page of text that had the flag for
# it in the middle. A build named with `--target` is not swapped for another.
# False when nothing in the release starts here.
settle_build() {
    glibc_too_old || return 0
    [ -z "$TARGET" ] && has_musl_build "$1" || return 1
    TRIPLE="${TRIPLE%-gnu}-musl"
    WHY_MUSL="This machine's glibc is $HAVE_GLIBC and the glibc build needs $MIN_GLIBC, so this is the static musl build."
}

refuse_glibc() {
    say ""
    say "  This machine's C library is older than the published build needs."
    say ""
    say "    this machine   glibc $HAVE_GLIBC"
    say "    the release    glibc $MIN_GLIBC or newer"
    say ""
    say "  Nothing is wrong with your machine, and nothing you can install"
    say "  fixes it: the Linux release is compiled on a newer distribution, and"
    say "  a glibc program cannot run against a library older than the one it"
    say "  was linked against. Downloading it would leave you with a \`khora\`"
    say "  that fails on every command, so this stops before the download."
    say ""
    say "  Distributions with glibc $MIN_GLIBC or newer include Ubuntu 24.04 and"
    say "  Debian 13. Debian 12 (2.36), Ubuntu 22.04 (2.35) and RHEL 9 (2.34)"
    say "  are older than the release and are not supported by it."
    say ""
    say "  Three ways forward:"
    say ""
    if has_musl_build "$NUMBER"; then
        say "    - install the static build, which needs no C library and runs here."
        say "      Programs it builds are static too, linked against musl rather"
        say "      than this machine's glibc, and it builds no --lib:"
        say "        curl -fsSL https://raw.githubusercontent.com/$REPO/main/install.sh \\"
        say "          | sh -s -- --target ${TRIPLE%-gnu}-musl"
    else
        # `--target` would name an archive Khora $NUMBER does not have.
        say "    - install a release with a static build, which needs no C library"
        say "      and runs here. Khora $NUMBER has none; 0.5.0 and its release"
        say "      candidates do:"
        say "        curl -fsSL https://raw.githubusercontent.com/$REPO/main/install.sh \\"
        say "          | sh -s -- --pre"
    fi
    say "    - install on a newer distribution, or in a container built on one;"
    say "    - build the toolchain from source here, which links it against the"
    say "      glibc you have:"
    say "      $(docs_page)"
    say ""
    die "glibc $HAVE_GLIBC is older than the $MIN_GLIBC this release needs"
}

# --- fetch ------------------------------------------------------------------

need uname
# Before anything is fetched, or needed for fetching.
if [ "$PRINT_TARGET" -eq 1 ]; then
    TRIPLE=$(triple)
    settle_build "${VERSION#v}" || true
    say "$TRIPLE"
    exit 0
fi
need tar
if [ -n "$FROM" ]; then
    # An archive already on disk, with the `.sha256` beside it, verified the
    # same way a download is.
    [ -n "$VERSION" ] || die "--from needs --version, to name the archive in $FROM"
    fetch() { cp "$FROM/${1##*/}" "$2"; }
elif command -v curl > /dev/null 2>&1; then
    fetch() { curl -fsSL "$1" -o "$2"; }
    fetch_stdout() { curl -fsSL "$1"; }
elif command -v wget > /dev/null 2>&1; then
    fetch() { wget -qO "$2" "$1"; }
    fetch_stdout() { wget -qO- "$1"; }
else
    die "this needs \`curl\` or \`wget\` and cannot find either"
fi

# Every toolchain release, in the order GitHub lists them, as `<tag> pre` or
# `<tag> stable`.
#
# **`/releases/latest` is not asked any more, and the reason is a bug this
# had.** That endpoint means "the newest release in this repository that is
# not a draft or a pre-release" — the whole repository. The VS Code extension
# is released from here too, on `vscode-v*` tags, and it is not a pre-release,
# because there is nothing provisional about it. So `/releases/latest` began
# returning the editor extension, `${TAG#v}` turned `vscode-v0.3.0` into
# `scode-v0.3.0`, and a plain `curl | sh` went looking for
# `khora-scode-v0.3.0-<triple>.tar.gz`. `--pre` broke the same way, because
# `/releases` is newest first and the extension was newest.
#
# So the filtering happens here: keep the tags that name a toolchain, and
# choose between stable and candidate from the release's own flag.
#
# Read without a JSON parser — `jq` is not on a fresh machine. `tr` puts one
# field on each line, and `awk` pairs each `tag_name` with the `prerelease`
# that follows it inside the same release. The fields GitHub sends before
# `tag_name` — `url`, `id`, `author`, `node_id` — contain no `prerelease`, so
# the pairing cannot cross from one release into the next.
#
# A release with no `prerelease` at all is stable, as it is in the CLI and in
# `install.ps1`: the tag is printed when the next `tag_name` or the end of the
# list arrives without one.
#
# A tag names a toolchain when it is `v` and then a digit. `vscode-v0.3.0`
# also starts with `v`; the digit is what tells them apart.
#
# `per_page=100`, GitHub's maximum: the default page is 30, and 30 releases
# created after the highest one -- candidates, backports, editor extension
# releases -- would push it off the only page read.
releases() {
    fetch_stdout "https://api.github.com/repos/$REPO/releases?per_page=100" \
        | tr ',' '\n' \
        | awk '
            function unflagged() {
                if (tag ~ /^v[0-9]/) print tag, "stable"
                tag = ""
            }
            /"tag_name"[ ]*:/ {
                unflagged()
                tag = $0
                sub(/.*"tag_name"[ ]*:[ ]*"/, "", tag)
                sub(/".*/, "", tag)
                next
            }
            /"prerelease"[ ]*:/ {
                if (tag ~ /^v[0-9]/) {
                    print tag, ($0 ~ /true/ ? "pre" : "stable")
                }
                tag = ""
            }
            END { unflagged() }
        '
}

# The highest-numbered tag among `releases`, stable ones only unless $1 is
# `any`. Empty when there is none.
#
# **Highest, not first listed.** GitHub lists releases in the order they were
# created, so a 0.4.1 backport published after 0.5.0 comes first, and taking
# the first line sent every fresh install to 0.4.1. The order is semver's, the
# one `khora toolchain update` uses, so the two cannot choose differently:
# numbers first, a candidate before its release, candidate parts compared
# numerically where both are numbers (`rc.10` after `rc.9`) and as text
# otherwise, build metadata ignored. A tag that is not a version cannot be
# ordered and is passed over. `LC_ALL=C` makes the text comparison bytewise,
# as it is in Rust, rather than whatever the locale collates.
highest() {
    releases | LC_ALL=C awk -v which="$1" '
        # 1 if `tag` is MAJOR.MINOR.PATCH[-PRE][+BUILD], filling `v`.
        function parse(tag, v,    rest, at, n, part, i) {
            rest = substr(tag, 2)
            if (rest ~ /\+$/) return 0
            sub(/\+.*/, "", rest)
            v["pre"] = ""
            at = index(rest, "-")
            if (at > 0) {
                v["pre"] = substr(rest, at + 1)
                rest = substr(rest, 1, at - 1)
                if (v["pre"] == "") return 0
            }
            n = split(rest, part, "[.]")
            if (n != 3) return 0
            for (i = 1; i <= 3; i++) {
                if (part[i] !~ /^(0|[1-9][0-9]*)$/) return 0
                v[i] = part[i] + 0
            }
            return 1
        }
        function order(a, b) { return (a > b) - (a < b) }
        function identifier(a, b,    an, bn) {
            an = (a ~ /^[0-9]+$/)
            bn = (b ~ /^[0-9]+$/)
            if (an && bn) return order(a + 0, b + 0)
            if (an) return -1
            if (bn) return 1
            return order(a "", b "")
        }
        # -1, 0 or 1 as candidate part `a` orders against `b`; "" is none.
        function candidate(a, b,    x, y, nx, ny, i, d) {
            if (a == "" || b == "") return order(a == "", b == "")
            nx = split(a, x, "[.]")
            ny = split(b, y, "[.]")
            for (i = 1; i <= nx && i <= ny; i++) {
                d = identifier(x[i], y[i])
                if (d != 0) return d
            }
            return order(nx, ny)
        }
        function later(v, w,    i) {
            for (i = 1; i <= 3; i++) {
                if (v[i] != w[i]) return v[i] > w[i]
            }
            return candidate(v["pre"], w["pre"]) > 0
        }
        which == "any" || $2 == "stable" {
            if (!parse($1, v)) next
            if (best == "" || later(v, b)) {
                best = $1
                b[1] = v[1]; b[2] = v[2]; b[3] = v[3]; b["pre"] = v["pre"]
            }
        }
        END { if (best != "") print best }
    '
}

# The highest stable toolchain. Empty when every release so far is a
# candidate, which is a state this repository has been in for its whole life
# and which the caller reports rather than papering over.
latest() {
    highest stable
}

# The highest toolchain of any kind.
#
# **Highest, not "highest candidate".** `--pre` means "include candidates", the
# way it does everywhere else, rather than "only candidates". The difference
# shows the day after a stable release: under the narrower reading `--pre`
# would install the candidate that *preceded* it, which is older than what a
# plain install gets and is nobody's idea of the bleeding edge.
newest_any() {
    highest any
}

# `<file>.sha256` holds `<digest>  <name>`, as `sha256sum` writes it.
verify() {
    expected=$(cut -d' ' -f1 < "$2")
    if command -v sha256sum > /dev/null 2>&1; then
        actual=$(sha256sum "$1" | cut -d' ' -f1)
    elif command -v shasum > /dev/null 2>&1; then
        actual=$(shasum -a 256 "$1" | cut -d' ' -f1)
    else
        say "  no sha256 tool; skipping verification"
        return 0
    fi
    [ "$expected" = "$actual" ] || die "checksum mismatch:
  expected $expected
  got      $actual
The download is not what the release says it is. Do not use it."
}

TRIPLE=$(triple)

if [ -n "$VERSION" ]; then
    TAG="v${VERSION#v}"
elif [ "$PRERELEASE" -eq 1 ]; then
    TAG=$(newest_any)
    [ -n "$TAG" ] || die "nothing has been released yet.
See https://github.com/$REPO/releases"
else
    TAG=$(latest)
    [ -n "$TAG" ] || die "could not find a stable release. Is there one yet?
There may be a candidate: try --pre, or see https://github.com/$REPO/releases"
fi
NUMBER=${TAG#v}

# Here and not sooner, because which builds there are depends on the release.
WHY_MUSL=""
settle_build "$NUMBER" || refuse_glibc

NAME="khora-$NUMBER-$TRIPLE"
BUNDLE="$NAME.tar.gz"
BASE="https://github.com/$REPO/releases/download/$TAG"

case "$NUMBER" in
    *-*) say "Khora $NUMBER for $TRIPLE  (a release candidate)" ;;
    *)   say "Khora $NUMBER for $TRIPLE" ;;
esac
[ -z "$WHY_MUSL" ] || say "  $WHY_MUSL"

WORK=$(mktemp -d)
STAGE=""
LOCK=""
KEEP_STAGE=0
CREATED=0
# Removed however this exits, including the failure paths below.
finish() {
    status=$?
    trap - EXIT
    trap '' HUP INT TERM
    rm -rf "$WORK"
    [ -z "$STAGE" ] || [ "$KEEP_STAGE" -eq 1 ] || rm -rf "$STAGE"
    [ -z "$LOCK" ] || rm -f "$LOCK"
    # Only when it is empty, which is when nothing was installed into it.
    [ "$CREATED" -eq 0 ] || rmdir "$HOME_DIR" 2> /dev/null || true
    exit "$status"
}
trap finish EXIT
# A trap on a signal runs and then carries on with the script unless it exits,
# and carrying on after Ctrl-C is an install nobody wants.
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

say "  downloading"
fetch "$BASE/$BUNDLE" "$WORK/$BUNDLE" \
    || die "no build for $TRIPLE in $TAG yet.

If that release was just created, its artifacts are still building -- try again
in a few minutes. Otherwise this platform was not published for it.

See https://github.com/$REPO/releases/tag/$TAG for what is there."
fetch "$BASE/$BUNDLE.sha256" "$WORK/$BUNDLE.sha256" \
    || die "the release has no checksum for $BUNDLE, so it cannot be verified"

say "  verifying"
verify "$WORK/$BUNDLE" "$WORK/$BUNDLE.sha256"

say "  unpacking into $HOME_DIR"
[ -d "$HOME_DIR" ] || CREATED=1
mkdir -p "$HOME_DIR"
# Absolute, because the check below runs `khora` from another directory and
# the PATH line written into a profile has to work from anywhere.
HOME_DIR=$(cd "$HOME_DIR" && pwd)
# **Somebody else's `bin` is not this script's to replace.** `--to /usr/local`
# names a directory of other programs, and moving its `bin` aside takes all of
# them off the PATH.
if [ -d "$HOME_DIR/bin" ] && [ ! -e "$HOME_DIR/bin/khora" ]; then
    die "$HOME_DIR/bin exists and has no khora in it, so $HOME_DIR is not a Khora
install, and installing there would replace that bin. Choose another directory:
--to ~/.khora is the usual one"
fi
# The same for a `README` or a `LICENSE-MIT` where there is no `bin` at all,
# such as `--to .` in a project. A Khora install that lost its `bin` still has
# its own README, and one whose replacement was killed still has the staging
# directory; both are for this script to repair.
ours() {
    [ -e "$HOME_DIR/bin/khora" ] && return 0
    for left in "$HOME_DIR"/.installing.*; do
        [ -e "$left" ] && return 0
    done
    [ -f "$HOME_DIR/README" ] || return 1
    word=""
    read -r word rest < "$HOME_DIR/README" || true
    [ "$word" = "Khora" ]
}
for name in std targets licenses LICENSE-MIT LICENSE-APACHE README; do
    if [ -e "$HOME_DIR/$name" ] && ! ours; then
        die "$HOME_DIR/$name is there and no khora is, so $HOME_DIR is not a Khora
install, and installing there would replace it. Choose another directory:
--to ~/.khora is the usual one"
    fi
done
# **Unpacked beside what it replaces, not in the temporary directory.** `/tmp`
# is often another filesystem, where a move is a copy that can run out of room
# halfway; from here every move below is a rename.
STAGE=$(mktemp -d "$HOME_DIR/.installing.XXXXXX")
# **`--no-same-owner`, or this fails when run as root.**
#
# The archives are built by CI and carry that machine's uid -- `runner/runner`,
# 1001. GNU tar restores ownership from the archive when it believes it is
# root, and then fails on every entry because 1001 is not a user here:
#
#   tar: khora-0.1.0-.../bin/khora: Cannot change ownership to uid 1001 ..
#   tar: Exiting with failure status due to previous errors
#
# An ordinary user never saw it, because tar ignores stored ownership for
# anybody who cannot honour it -- which is why a laptop install worked and a
# `RUN` line in a Dockerfile, a CI step, or any rootless container build did
# not. That is most of the ways somebody scripts an install.
#
# Being explicit is also the right answer rather than merely a working one: a
# toolchain unpacked into `$HOME` should belong to whoever is installing it,
# and the build machine's uids mean nothing on this side.
tar --no-same-owner -xzf "$WORK/$BUNDLE" -C "$STAGE"
NEW="$STAGE/$NAME"
[ -f "$NEW/bin/khora" ] || die "$BUNDLE holds no $NAME/bin/khora, so it is not a Khora release"

# **The one command that proves the install is the one whose failure used to
# be discarded.** This line was
#
#     say "Installed. $("$BIN/khora" --version 2>/dev/null || echo "khora $NUMBER")"
#
# which ran the binary, threw its stderr away, and on failure printed a version
# string it had assembled from the tag -- so a toolchain that could not start
# reported `Installed. khora 0.1.0` and exited 0, and the difference from a
# real install was that the line was *shorter*. On Debian 12 and Ubuntu 22.04
# that is exactly what happened: every later command died with
# `libc.so.6: version 'GLIBC_2.39' not found`, and the installer had said the
# install was fine.
#
# So the run is the check now. Its output is kept, failure is not swallowed,
# and there is no synthesised fallback -- if `khora --version` cannot say what
# it is, this script has nothing true to print.
#
# **Run from the scratch directory, not from where the installer was run.**
# `khora` defers to a project's `[toolchain]` pin, so inside a project pinned
# to another version `--version` answered "this project pins Khora X, which is
# not installed" -- and this check reported a working toolchain as one that
# "cannot run on this machine". `curl | sh` from inside a project is ordinary.
#
# **Before anything is replaced, and as itself.** A build that cannot start must
# not take the place of one that can. `KHORA_TOOLCHAIN` is what `khora` sets
# when it hands over to another toolchain; without it, the new binary would
# hand this over to the default toolchain, and the wrong one would answer.
if ! VERSION_LINE=$(cd "$WORK" && KHORA_TOOLCHAIN="$NUMBER" "$NEW/bin/khora" --version 2>&1); then
    say ""
    say "  Khora $NUMBER cannot run here, so it was not installed."
    say ""
    say "  Running its \`khora --version\` said:"
    # Indented by hand rather than through `sed`, which this script has not
    # asked for anywhere else and does not need to start depending on here.
    printf '%s\n' "$VERSION_LINE" | while IFS= read -r line; do
        say "    $line"
    done
    say ""
    if [ "$(uname -s)" = "Linux" ]; then
        HAVE_GLIBC=$(host_glibc)
        if [ -n "$HAVE_GLIBC" ]; then
            say "    this machine   glibc $HAVE_GLIBC"
            say "    the release    glibc $MIN_GLIBC or newer, as this script"
            say "                   has it -- and reaching here means either"
            say "                   that number is wrong or the cause is"
            say "                   something else entirely"
            say ""
        fi
    fi
    say "  This is not something you did wrong, and it is not a broken"
    say "  download -- the archive matched its published checksum. The build"
    say "  simply cannot start on this system."
    say ""
    say "  Two ways forward:"
    say ""
    say "    - install on a newer distribution, or in a container built on one;"
    say "    - build the toolchain from source here, which links it against"
    say "      this machine's own libraries:"
    say "      $(docs_page)"
    say ""
    say "  Please report this, with the lines above:"
    say "    https://github.com/$REPO/issues"
    say ""
    die "the downloaded toolchain cannot run on this machine; nothing was changed"
fi

# --- replace ----------------------------------------------------------------

# **What a release holds, which is all an install may replace.** This used to
# be `rm -rf "$HOME_DIR"`, and that directory also holds `toolchains/`, the
# default, the package store, the cache and the index: every other installed
# version went with the one being replaced, and each project pinned to one
# stopped.
#
# The list is for the *old* release, whose files have to go even where the new
# one has none of that name; what the new one holds is read from it. `bin` is
# apart because its order matters, below. A file at the top of some past
# release that is in neither is left where it is.
OTHERS="std targets licenses LICENSE-MIT LICENSE-APACHE README"
for path in "$NEW"/*; do
    name=${path##*/}
    case " bin $OTHERS " in
        *" $name "*) ;;
        *) OTHERS="$OTHERS $name" ;;
    esac
done

there() { [ -e "$1" ] || [ -L "$1" ]; }

# **One replacement at a time.** Two at once each move the other's parts, and a
# `mv` onto a directory that has appeared since goes *inside* it: the result
# was a `std/std`, one version's compiler beside another's library, and two
# scripts that both said "Installed". Only this part is held, which is a dozen
# renames, so the second waits for a moment and then replaces the first.
#
# The file names the process that holds it, so that one left by a run that was
# killed is seen for what it is. `kill -0` cannot ask about another user's
# process, and `/proc`, where there is one, can.
lock() {
    tries=0
    until (set -C && echo "$$" > "$HOME_DIR/.installing.lock") 2> /dev/null; do
        holder=""
        read -r holder 2> /dev/null < "$HOME_DIR/.installing.lock" || true
        if [ -n "$holder" ] && ! kill -0 "$holder" 2> /dev/null && [ ! -e "/proc/$holder" ]; then
            rm -f "$HOME_DIR/.installing.lock"
        elif [ "$tries" -ge 30 ]; then
            die "another install into $HOME_DIR is under way (process ${holder:-unknown}).
If there is none, delete $HOME_DIR/.installing.lock and run this again"
        else
            sleep 1
        fi
        tries=$((tries + 1))
    done
    LOCK="$HOME_DIR/.installing.lock"
}
lock

# Only a run killed between two renames leaves this, and nothing else says
# where two hundred megabytes went.
INTERRUPTED=""
for left in "$HOME_DIR"/.installing.*/old; do
    [ ! -d "$left" ] || INTERRUPTED="${left%/old}"
done

# The version being replaced, from the first line of the README that
# `package.sh` writes: `Khora 0.4.0 — x86_64-unknown-linux-gnu`. Read rather
# than asked of the binary, which may be the reason for reinstalling. Empty
# when it does not say, and it becomes a directory's name, so anything but a
# version is no answer.
OLD=""
if [ -f "$HOME_DIR/README" ] && [ -f "$HOME_DIR/bin/khora" ]; then
    read -r word OLD rest < "$HOME_DIR/README" || true
    [ "$word" = "Khora" ] || OLD=""
    case "$OLD" in
        *[!0-9A-Za-z.+-]*|[!0-9]*) OLD="" ;;
    esac
fi

# Whether this directory is the one `khora` reads toolchains from. Under
# `--to /opt/khora` it usually is not, and a toolchain kept there would be
# found by nothing.
READS="${KHORA_HOME:-$HOME/.khora}"
if [ -d "$HOME_DIR/toolchains" ]; then
    IS_HOME=1
elif [ -d "$READS" ] && [ "$(cd "$READS" && pwd -P)" = "$(cd "$HOME_DIR" && pwd -P)" ]; then
    IS_HOME=1
else
    IS_HOME=0
fi

KEEP=0
if [ -n "$OLD" ] && [ "$OLD" != "$NUMBER" ] && [ "$IS_HOME" -eq 1 ] \
    && [ ! -e "$HOME_DIR/toolchains/$OLD" ]; then
    KEEP=1
fi

# **Replaced rather than merged, and by renames alone.** A file left over from
# an older release is a file the new compiler was never tested against. The old
# parts are moved aside, not deleted, until the new ones are all in place, so a
# failure at any point can be undone by moving them back.
#
# `bin` goes first and comes back last, so a run killed outright between two
# renames, which nothing here can undo, leaves no `khora` rather than one
# beside another version's `std`. Running this again repairs that, and what it
# had set aside is in `.installing.*/old`.
PLACED=""
replace() {
    mkdir "$STAGE/old" || return 1
    for name in bin $OTHERS; do
        there "$HOME_DIR/$name" || continue
        mv "$HOME_DIR/$name" "$STAGE/old/$name" || return 1
    done
    # **No default after an install.** A default sends every directory without
    # a pin to that toolchain, so with one left from before, the version just
    # installed would run nowhere, and `khora --version` would contradict the
    # line printed below.
    if there "$HOME_DIR/default"; then
        mv "$HOME_DIR/default" "$STAGE/default" || return 1
    fi
    for name in $OTHERS bin; do
        there "$NEW/$name" || continue
        mv "$NEW/$name" "$HOME_DIR/$name" || return 1
        PLACED="$PLACED $name"
    done
    # **The version replaced is a toolchain like the others**, and a project
    # may be pinned to it. The one the first install put here was never under
    # `toolchains/`, so without this an upgrade loses exactly that one. It
    # costs the disk an install takes, until `khora toolchain remove`.
    if [ "$KEEP" -eq 1 ]; then
        mkdir -p "$HOME_DIR/toolchains" || return 1
        mv "$STAGE/old" "$HOME_DIR/toolchains/$OLD" || return 1
    fi
}

restore() {
    for name in $PLACED; do
        mv "$HOME_DIR/$name" "$NEW/$name" || return 1
    done
    for name in $OTHERS bin; do
        there "$STAGE/old/$name" || continue
        mv "$STAGE/old/$name" "$HOME_DIR/$name" || return 1
    done
    if there "$STAGE/default"; then
        mv "$STAGE/default" "$HOME_DIR/default" || return 1
    fi
    # Where `toolchains` is a link to another disk, the last move is a copy,
    # which can stop halfway. What it leaves would pass for the kept version
    # the next time, and the whole one would then be deleted.
    if [ "$KEEP" -eq 1 ]; then
        rm -rf "$HOME_DIR/toolchains/$OLD"
        rmdir "$HOME_DIR/toolchains" 2> /dev/null || true
    fi
}

# A dozen renames, which a signal must not stop in the middle.
trap '' HUP INT TERM
if ! replace; then
    if restore; then
        die "could not replace what is in $HOME_DIR, for the reason above. It is as it was"
    fi
    KEEP_STAGE=1
    die "could not replace what is in $HOME_DIR, and could not put it all back.
The parts not put back are in $STAGE/old; move them into $HOME_DIR"
fi
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
rm -f "$LOCK"
LOCK=""

WAS_DEFAULT=""
if [ -f "$STAGE/default" ]; then
    read -r WAS_DEFAULT < "$STAGE/default" || true
fi

# --- PATH -------------------------------------------------------------------

BIN="$HOME_DIR/bin"
case ":$PATH:" in
    *":$BIN:"*) ON_PATH=1 ;;
    *) ON_PATH=0 ;;
esac

# **The mark is on the line itself**, so that somebody uninstalling can find
# the one line to delete. It was a comment on the line above, and nothing said
# there was anything to delete.
MARK="# added by the Khora installer"
PROFILES=""
# `HOME` may be unset where `KHORA_HOME` is not, in a container or a service.
for profile in "${HOME:-}/.profile" "${HOME:-}/.bashrc" "${HOME:-}/.zshrc"; do
    [ -f "$profile" ] || continue
    if ! grep -qF "$BIN" "$profile" 2> /dev/null; then
        [ "$ON_PATH" -eq 0 ] && [ "$MODIFY_PATH" -eq 1 ] || continue
        # Khora is installed by now, and a profile that cannot be written to is
        # no reason to report otherwise.
        if ! printf '\nexport PATH="%s:$PATH"  %s\n' "$BIN" "$MARK" >> "$profile"; then
            say "  could not add $BIN to $profile"
            continue
        fi
        say "  added $BIN to $profile"
    fi
    PROFILES="$PROFILES
         $profile"
done

say ""
say "Installed. $VERSION_LINE"
if [ "$KEEP" -eq 1 ]; then
    say ""
    say "  Khora $OLD, which this replaces, is kept for projects pinned to it."
    say "  To delete it: khora toolchain remove $OLD"
elif [ -n "$OLD" ] && [ "$OLD" != "$NUMBER" ] && [ "$IS_HOME" -eq 0 ]; then
    say ""
    say "  This replaced Khora $OLD. A project pinned to it needs:"
    say "    khora toolchain install $OLD"
fi
if [ -n "$WAS_DEFAULT" ] && [ "$WAS_DEFAULT" != "$NUMBER" ]; then
    say ""
    say "  Your default was Khora $WAS_DEFAULT. A directory with no pin runs"
    say "  $NUMBER from here on. To go back: khora toolchain default $WAS_DEFAULT"
fi
if [ -n "$INTERRUPTED" ]; then
    say ""
    say "  An earlier install here was killed partway. What it had set aside is"
    say "  in $INTERRUPTED"
    say "  Nothing uses it, and it can be deleted."
fi
if [ "$ON_PATH" -eq 0 ]; then
    say ""
    # "Open a new shell" is only true when something a new shell reads names
    # the directory.
    if [ -n "$PROFILES" ]; then
        say "  Open a new shell, or for this one:"
    elif [ "$MODIFY_PATH" -eq 0 ]; then
        say "  khora is not on your PATH, and --no-modify-path leaves that to you:"
    else
        say "  No shell profile was changed: none of ~/.profile, ~/.bashrc and"
        say "  ~/.zshrc exists and can be written to. A new shell will not find"
        say "  khora until the file yours reads at startup has this line:"
    fi
    say "    export PATH=\"$BIN:\$PATH\""
fi
say ""
say "  khora --help             what it can do"
say "  khora build .            compile the package in this directory"
# Before 0.5 there is no `khora toolchain update`, and `khora update` is it.
case "$NUMBER" in
    0.[0-4].*) say "  khora update             get the next release, when there is one" ;;
    *)         say "  khora toolchain update   get the next release, when there is one" ;;
esac

case "$NUMBER" in
    *-*)
        say ""
        say "  This is a candidate. Please report what breaks:"
        say "    https://github.com/$REPO/issues"
        ;;
esac
say ""
if [ -z "$PROFILES" ]; then
    say "  Uninstall with: rm -rf \"$HOME_DIR\""
else
    say "  Uninstall in two steps:"
    say "    1. rm -rf \"$HOME_DIR\""
    say "    2. delete the line that names $BIN, marked"
    say "       \"${MARK#\# }\", from:$PROFILES"
fi

report_linker
