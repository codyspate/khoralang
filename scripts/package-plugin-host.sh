#!/bin/sh
# Builds the plugin host's static library for this machine's target and
# packages it for a release.
#
#     sh scripts/package-plugin-host.sh                  # into dist/
#     sh scripts/package-plugin-host.sh --version 0.5.0 --out somewhere
#     sh scripts/package-plugin-host.sh --runtime path/to/libkhora_rt.a
#
# Writes `khora-plugin-host-<version>-<triple>.tar.gz` and its `.sha256`:
#
#     khora-plugin-host-<version>-<triple>/
#       libkhora_plugin_host.a      (khora_plugin_host.lib on Windows)
#       BUILD-INFO.txt              the Khora version, rustc and target
#       native-libs.txt             what else the link line needs here
#       LICENSE-MIT LICENSE-APACHE
#
# **Refuses unless the runtime was built by this rustc.** The release's
# `libkhora_rt.a` (`--runtime`, or the release build's own beside this one)
# must already be built, and by the compiler about to build this; see
# below.
#
# **Separate from the toolchain's archive, on purpose.** The library is
# wasmtime, about 125 MB, and only a program hosting plugins links it: such a
# program names it in its own manifest's `[build] link`. Putting it in the
# toolchain would make every install carry it for the few programs that use
# it. `khora-rt` and `std` never depend on it.
#
# **A tar.gz on every platform, Windows included**, so the name a host's
# documentation gives is one name. The release workflow calls this on each
# runner after `scripts/package.sh`, so the version and the triple are the
# toolchain archive's own.
#
# `native-libs.txt` is what rustc says the archive needs from the system --
# `--print native-static-libs` -- written down here because a Khora program
# links the archive with the system's linker, not with cargo, and cargo is the
# only thing that would otherwise know.
set -e

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

out="$root/dist"
version=""
runtime=""
while [ $# -gt 0 ]; do
    case "$1" in
        --out) out="$2"; shift 2 ;;
        --version) version="$2"; shift 2 ;;
        --runtime) runtime="$2"; shift 2 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done
if [ -z "$version" ]; then
    version=$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)".*/\1/')
fi
triple=$(rustc -vV | sed -n 's/^host: //p')
name="khora-plugin-host-$version-$triple"
mkdir -p "$out"

case "$triple" in
    *windows*) archive="khora_plugin_host.lib"; runtime_archive="khora_rt.lib" ;;
    *)         archive="libkhora_plugin_host.a"; runtime_archive="libkhora_rt.a" ;;
esac
target_dir="${CARGO_TARGET_DIR:-$root/target}"
if [ -z "$runtime" ]; then
    runtime="$target_dir/release/$runtime_archive"
fi

# The compiler an archive was built by, as the commit every Rust standard
# library object names in its own source paths: `/rustc/<commit>/library/..`.
# Read from the bytes, so it is the compiler that did build it, whatever
# `rustc` on the PATH says now.
built_by() {
    grep -aoE '/rustc/[0-9a-f]{40}' "$1" | head -n 1 | sed 's|/rustc/||'
}

# **What this refuses: an archive whose standard library is not the
# runtime's.** A Khora program links this archive beside the toolchain's
# `libkhora_rt.a`, and the two share one copy of Rust's standard library at
# the link; from two compilers, the link fails or, worse, links two
# layouts of the same types. So the runtime this release ships must be here
# already, built by the compiler about to build this.
rustc_commit=$(rustc -vV | sed -n 's/^commit-hash: //p')
rustc_release=$(rustc -vV | sed -n 's/^release: //p')
if [ ! -f "$runtime" ]; then
    echo "no $runtime_archive at $runtime: build the runtime this release ships first (scripts/package.sh), or name it with --runtime" >&2
    exit 1
fi
runtime_commit=$(built_by "$runtime")
if [ -z "$runtime_commit" ] || [ "$runtime_commit" != "$rustc_commit" ]; then
    echo "$runtime was built by rustc ${runtime_commit:-(unknown)}, and this rustc is $rustc_release ($rustc_commit):" >&2
    echo "the plugin host must be built by the compiler that built the runtime it is released with" >&2
    exit 1
fi

echo "building $archive for $triple"
# `cargo rustc` rather than `cargo build`, for the one extra flag: the list
# of system libraries comes out of the same compile that made the archive.
#
# **With the crate's own crate types, never `--crate-type staticlib` alone.**
# The release profile has `lto = true`, which cargo applies only to a crate
# built as nothing but a staticlib: that merges the Rust standard library
# into the archive's own object, which then defines `rust_eh_personality`
# and the rest a second time beside `libkhora_rt.a`'s copy, and the link of
# every hosting program fails. Built as `rlib` and `staticlib` together,
# like `khora-rt` is, the standard library stays separate members of the
# archive, from the same compiler as the runtime's, and the linker takes
# each from whichever archive it reaches first. That is also why this runs
# on the same runner, with the same toolchain, as `scripts/package.sh`.
cargo rustc -p khora-plugin-host --release --lib \
    -- --print native-static-libs 2> "$out.native-libs.log" || {
    cat "$out.native-libs.log" >&2
    rm -f "$out.native-libs.log"
    exit 1
}
needs=$(sed -n 's/.*native-static-libs: //p' "$out.native-libs.log" | tail -n 1)
rm -f "$out.native-libs.log"

built="$target_dir/release/$archive"
if [ ! -f "$built" ]; then
    echo "no $archive in $target_dir/release" >&2
    exit 1
fi
if [ "$(built_by "$built")" != "$runtime_commit" ]; then
    echo "$built was not built by rustc $rustc_commit, which built $runtime" >&2
    exit 1
fi

stage="$out/$name"
rm -rf "$stage"
mkdir -p "$stage"
cp "$built" "$stage/"
cp LICENSE-MIT LICENSE-APACHE "$stage/"
cat > "$stage/BUILD-INFO.txt" <<EOF
khora $version
rustc $rustc_release ($rustc_commit)
target $triple

Link this archive only into programs built by khora $version: its Rust
standard library is shared at the link with that toolchain's runtime, which
was built by the same rustc.
EOF
cat > "$stage/native-libs.txt" <<EOF
$archive for $triple needs these from the system, in this order, after it on
the link line. A Khora program's link adds what its own runtime needs; these
are what to add when your linker says a symbol is missing:

$needs
EOF

cd "$out"
rm -f "$name.tar.gz"
tar czf "$name.tar.gz" "$name"
rm -rf "$name"

if command -v sha256sum > /dev/null 2>&1; then
    sha256sum "$name.tar.gz" > "$name.tar.gz.sha256"
elif command -v shasum > /dev/null 2>&1; then
    shasum -a 256 "$name.tar.gz" > "$name.tar.gz.sha256"
else
    powershell -NoProfile -Command \
        "(Get-FileHash '$name.tar.gz' -Algorithm SHA256).Hash.ToLower() + '  $name.tar.gz'" \
        > "$name.tar.gz.sha256"
fi

printf '\n%s\n' "$out/$name.tar.gz"
printf 'native-static-libs: %s\n' "$needs"
cat "$name.tar.gz.sha256"
