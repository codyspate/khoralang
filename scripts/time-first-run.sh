#!/bin/sh
# How long from `curl ... | sh` to a new project running, on a clean machine?
#
#     sh scripts/time-first-run.sh                          # the newest candidate
#     sh scripts/time-first-run.sh --version 0.5.0          # a release
#     sh scripts/time-first-run.sh --version 0.5.0 --from dist
#                                                           # archives not published yet
#     sh scripts/time-first-run.sh debian12 alpine          # some of the systems
#
# **What it measures, which no check here did:** what somebody types, counted,
# and what they wait for, on systems with no compiler, no `curl` and no Khora.
# It runs the commands the installation page gives and then the one the
# installer prints for the missing linker, read off its output, so a printed
# command that is not enough fails this rather than a reader. It is not in CI:
# a number that moves with the network and the machine is one to look at, and
# not one to fail a build on.
#
# **Downloads are counted apart**, because they measure the reader's network.
# A `curl` in front of the real one times each transfer, and packages are
# fetched into the package manager's cache before the install that is timed.
#
# It runs the checkout's `install.sh`, whatever address the command names, and
# with `--from` the archives in that directory instead of the published ones.
#
# No container runtime: a root file system each from Debian, Ubuntu and Alpine,
# entered with an unprivileged user namespace. Nothing on this machine is
# changed. One user is mapped, root, so there is no `sudo` in what is typed,
# and the counts are those of a container; a desktop already has `curl`, and
# does without the first two commands.
#
#     KHORA_FIRST_RUN_CACHE=DIR    keep the root file systems between runs
set -eu

root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
version=""
from=""
systems=""
while [ $# -gt 0 ]; do
    case "$1" in
        --version) version=${2#v}; shift 2 ;;
        --from) from=$(CDPATH='' cd -- "$2" && pwd); shift 2 ;;
        debian12|ubuntu2204|alpine) systems="$systems $1"; shift ;;
        *) echo "unknown argument: $1 (systems: debian12 ubuntu2204 alpine)" >&2; exit 2 ;;
    esac
done
[ -n "$systems" ] || systems="debian12 ubuntu2204 alpine"

if [ "$(unshare -r -m sh -c 'id -u' 2> /dev/null)" != 0 ]; then
    echo "time-first-run: this machine does not allow an unprivileged user namespace; nothing was timed." >&2
    exit 1
fi

work=$(mktemp -d)
cache=${KHORA_FIRST_RUN_CACHE:-$work/cache}
mkdir -p "$cache"
# A root file system has directories its owner cannot write to.
trap 'chmod -R u+rwX "$work" 2> /dev/null; rm -rf "$work"' EXIT
trap 'exit 130' INT TERM

case "$(uname -m)" in
    x86_64)  debian=amd64 ubuntu=amd64 alpine=x86_64 ;;
    aarch64) debian=arm64v8 ubuntu=arm64 alpine=aarch64 ;;
    *) echo "time-first-run: no Khora build for $(uname -m)" >&2; exit 1 ;;
esac

# The address of a system's root file system.
address() {
    case "$1" in
        debian12)
            echo "https://github.com/debuerreotype/docker-debian-artifacts/raw/dist-$debian/bookworm/slim/oci/blobs/rootfs.tar.gz" ;;
        ubuntu2204)
            base=https://cdimage.ubuntu.com/ubuntu-base/releases/22.04/release
            echo "$base/$(curl -fsSL "$base/" | grep -o "ubuntu-base-22[.0-9]*-base-$ubuntu.tar.gz" | sort -V | tail -n 1)" ;;
        alpine)
            base=https://dl-cdn.alpinelinux.org/alpine/latest-stable/releases/$alpine
            echo "$base/$(curl -fsSL "$base/latest-releases.yaml" | awk '/file: alpine-minirootfs/ { print $2; exit }')" ;;
    esac
}

# --- what runs inside -------------------------------------------------------

mkdir -p "$work/guest"
cp "$root/install.sh" "$work/guest/install.sh"

# In front of the real `curl`: this checkout's installer, the archives given
# with `--from`, and the seconds every transfer took.
cat > "$work/guest/curl" <<'EOF'
#!/bin/sh
read -r began _ < /proc/uptime
for arg in "$@"; do
    shift
    case "$arg" in
        https://raw.githubusercontent.com/*/install.sh) arg=file:///guest/install.sh ;;
        https://github.com/*/releases/download/*)
            [ ! -f "/archives/${arg##*/}" ] || arg="file:///archives/${arg##*/}" ;;
    esac
    set -- "$@" "$arg"
done
status=0
/usr/bin/curl "$@" || status=$?
read -r ended _ < /proc/uptime
echo "$began $ended" >> /tmp/transfers
exit "$status"
EOF
chmod +x "$work/guest/curl"

cat > "$work/guest/run.sh" <<'EOF'
# run.sh <system> <arguments to the installer>
set -u
system=$1
pick=$2
typed=0
fetched_all=0
rest_all=0
now() { read -r up _ < /proc/uptime; echo "$up"; }

# The packages of an install command, into the cache, so that the command
# itself downloads nothing.
prefetch() {
    case "$1" in
        "apt install "*) apt-get install --download-only ${1#apt install } ;;
        "apk add "*) apk cache download --add-dependencies ${1#apk add } ;;
    esac
}

# type_in <what it is for> <the command>
type_in() {
    : > /tmp/transfers
    typed=$((typed + 1))
    before=$(now)
    prefetch "$2" > /tmp/said 2>&1 || { tail -n 30 /tmp/said; echo "time-first-run: could not fetch for: $2"; exit 1; }
    began=$(now)
    eval "$2" > /tmp/said 2>&1 || { tail -n 30 /tmp/said; echo "time-first-run: this failed on $system: $2"; exit 1; }
    ended=$(now)
    # A refreshed index is a download and nothing else.
    case "$2" in "apt update") before=$began; began=$ended ;; esac
    set -- "$1" "$2" $(awk -v before="$before" -v began="$began" -v ended="$ended" '
        { inside += $2 - $1 }
        END { printf "%.1f %.1f", began - before + inside, ended - began - inside }' /tmp/transfers)
    printf '%s\t%s\t%s\t%s\t%s\n' "$system" "$1" "$3" "$4" "$2" >> /out/steps
    fetched_all=$(awk "BEGIN { print $fetched_all + $3 }")
    rest_all=$(awk "BEGIN { print $rest_all + $4 }")
}

case "$system" in
    alpine)
        # `apk` keeps what it downloads only where there is this directory.
        mkdir -p /etc/apk/cache
        type_in "curl" "apk add curl" ;;
    *)
        # One user is mapped, so `apt` cannot become `_apt`; and nobody is here
        # to answer it.
        printf '%s\n' 'APT::Sandbox::User "root";' 'APT::Get::Assume-Yes "true";' \
            'DPkg::Path "/usr/local/sbin:/usr/sbin:/usr/bin:/sbin:/bin";' > /etc/apt/apt.conf.d/99first-run
        # For the same reason a package's script cannot give a file to a group,
        # and `fontconfig-config`, which `gcc` recommends by way of the C
        # library's tools, fails on trying.
        printf '#!/bin/sh\nexit 0\n' > /usr/local/sbin/chown
        chmod +x /usr/local/sbin/chown
        type_in "package index" "apt update"
        type_in "curl" "apt install curl ca-certificates" ;;
esac
PATH=/guest:$PATH
type_in "install Khora" "curl -fsSL https://raw.githubusercontent.com/codyspate/khoralang/main/install.sh | sh -s -- $pick"
# A pipeline's status is its last command's, and this one prints it anyway.
installed=$(grep '^Installed' /tmp/said)
grep 'export PATH' /tmp/said > /dev/null || { tail -n 30 /tmp/said; echo "time-first-run: no PATH line"; exit 1; }
with_path=$(grep 'export PATH' /tmp/said | head -n 1 | sed 's/^ *//')
linker=$(tail -n 1 /tmp/said | sed 's/^ *//')
type_in "PATH" "$with_path"
case "$linker" in
    "apt install "*|"apk add "*) type_in "linker" "$linker" ;;
    *) cat /tmp/said; echo "time-first-run: the installer did not end with a command for a linker"; exit 1 ;;
esac
cd /tmp
type_in "new project" "khora new hello"
type_in "enter it" "cd hello"
type_in "build and run" "khora run ."
printf '%s\t%s\t%s\t%s\t%s\n' "$system" "$typed" "$fetched_all" "$rest_all" "${installed#Installed. }" >> /out/totals
EOF

# --- each system --------------------------------------------------------------

mkdir -p "$work/out"
: > "$work/out/steps"
: > "$work/out/totals"
pick="--pre"
[ -z "$version" ] || pick="--version $version"
for system in $systems; do
    echo "=== $system" >&2
    [ -f "$cache/$system.tar.gz" ] || curl -fsSL -o "$cache/$system.tar.gz" "$(address "$system")"
    machine="$work/$system"
    mkdir -p "$machine"
    # Device nodes cannot be made here, and the ones needed are bound below.
    tar xzf "$cache/$system.tar.gz" -C "$machine" --exclude='dev/*' --exclude='./dev/*'
    mkdir -p "$machine/dev" "$machine/proc" "$machine/guest" "$machine/archives" "$machine/out"
    rm -f "$machine/etc/resolv.conf"
    cat /etc/resolv.conf > "$machine/etc/resolv.conf"
    unshare -r -m -p -f --mount-proc=/proc sh -eu -c '
        machine=$1 guest=$2 out=$3 archives=$4 system=$5 pick=$6
        for device in null zero random urandom; do
            : > "$machine/dev/$device"
            mount --bind "/dev/$device" "$machine/dev/$device"
        done
        mount -t proc proc "$machine/proc"
        mount --bind "$guest" "$machine/guest"
        mount --bind "$out" "$machine/out"
        [ -z "$archives" ] || mount --bind "$archives" "$machine/archives"
        PATH=$PATH:/usr/sbin:/sbin
        exec chroot "$machine" /usr/bin/env -i HOME=/root DEBIAN_FRONTEND=noninteractive \
            PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
            sh /guest/run.sh "$system" "$pick"
    ' sh "$machine" "$work/guest" "$work/out" "$from" "$system" "$pick" >&2
done

awk -F'\t' '
    BEGIN { printf "%-11s %-14s %9s %7s  %s\n", "system", "step", "download", "rest", "typed" }
    { printf "%-11s %-14s %8ss %6ss  %s\n", $1, $2, $3, $4, $5 }' "$work/out/steps"
echo
awk -F'\t' '
    BEGIN { printf "%-11s %8s %9s %7s  %s\n", "system", "commands", "download", "rest", "installed" }
    { printf "%-11s %8s %8.1fs %6.1fs  %s\n", $1, $2, $3, $4, $5 }' "$work/out/totals"
