#!/usr/bin/env python3
"""List, and with --push create, the tags for first-party package releases.

    python3 scripts/tag-packages.py            # list; creates nothing
    python3 scripts/tag-packages.py --push     # tag HEAD with each and push

A package release is the tag `packages/<directory>/v<version>`, with the
version the package's own `khora.toml` declares (or inherits from the
workspace). This prints, one per line, every such tag that exists neither in
this clone nor on the remote, for each member under `packages/` that says
`publish = true` -- and nothing else on stdout, so the listing is the answer.

What it prevents: a release whose packages changed version and never got a
tag, which no dependent's `version = ".."` can then reach, and a tag made by
hand with a typo in the prefix, which a resolver silently never sees.

It refuses (exit 1, creating nothing) a package whose version is lower than
its newest tag: tagging it would publish an older version after a newer one.

**It checks versions and nothing else about a package**: not that the commit
compiles for a dependent, that the package can be imported by its name, that no
dependency is a `path` one, or that the version is a large enough step from the
previous release. That is `khora publish --dry-run`, run in each package before
the release is cut.

When the push fails no tag is left behind, here or there. A tag that is only in
this clone would be listed as released the next time.
"""

import argparse
import pathlib
import re
import subprocess
import sys
import tomllib

SEMVER = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z.-]+))?$")


def toplevel():
    """The repository the command was run in, which is the one to tag."""
    done = subprocess.run(["git", "rev-parse", "--show-toplevel"], capture_output=True, text=True)
    if done.returncode != 0:
        sys.exit(f"tag-packages: not in a git repository: {done.stderr.strip()}")
    return pathlib.Path(done.stdout.strip())


ROOT = toplevel()


def git(*args, check=True):
    done = subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True)
    if check and done.returncode != 0:
        sys.exit(f"tag-packages: git {' '.join(args)} failed: {done.stderr.strip()}")
    return done


def key(version):
    """A sort key: a pre-release sorts before its release."""
    m = SEMVER.match(version)
    assert m, version
    major, minor, patch, pre = int(m[1]), int(m[2]), int(m[3]), m[4]
    pre_key = (1,) if pre is None else (0, *[(0, int(p)) if p.isdigit() else (1, p) for p in pre.split(".")])
    return (major, minor, patch, pre_key)


def version_of(manifest, root_manifest):
    package = manifest.get("package", {})
    version = package.get("version")
    if isinstance(version, dict) and version.get("workspace") is True:
        version = root_manifest.get("workspace", {}).get("package", {}).get("version")
    return version


def existing_tags(remote):
    """Every tag name, here and on `remote`."""
    names = set(git("tag", "--list").stdout.split())
    listing = git("ls-remote", "--tags", remote, check=False)
    if listing.returncode != 0:
        sys.exit(f"tag-packages: could not list the tags on {remote}: {listing.stderr.strip()}")
    for line in listing.stdout.splitlines():
        reference = line.split("\t", 1)[-1]
        if reference.startswith("refs/tags/"):
            names.add(reference[len("refs/tags/"):].removesuffix("^{}"))
    return names


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--push", action="store_true", help="tag HEAD with each listed tag and push them")
    parser.add_argument("--remote", default="origin")
    args = parser.parse_args()

    root_manifest = tomllib.loads((ROOT / "khora.toml").read_text())
    tags = existing_tags(args.remote)
    wanted, refused = [], []
    for manifest_path in sorted((ROOT / "packages").glob("*/khora.toml")):
        manifest = tomllib.loads(manifest_path.read_text())
        if manifest.get("package", {}).get("publish") is not True:
            continue
        directory = manifest_path.parent.name
        version = version_of(manifest, root_manifest)
        prefix = f"packages/{directory}/v"
        if not isinstance(version, str) or not SEMVER.match(version):
            refused.append(f"{prefix[:-2]}: `{version}` is not a version a tag can carry")
            continue
        released = [t[len(prefix):] for t in tags if t.startswith(prefix) and SEMVER.match(t[len(prefix):])]
        if version in released:
            continue
        newest = max(released, key=key, default=None)
        if newest is not None and key(version) < key(newest):
            refused.append(
                f"{prefix[:-2]}: its manifest says {version}, older than its newest release {newest}; "
                "a release has to be newer than the ones before it"
            )
            continue
        wanted.append(f"{prefix}{version}")

    if refused:
        for why in refused:
            print(f"tag-packages: refused: {why}", file=sys.stderr)
        sys.exit(1)
    for tag in wanted:
        print(tag)
    if not args.push:
        print(f"tag-packages: {len(wanted)} untagged; listed only, nothing created", file=sys.stderr)
        return
    # The versions above were read from the working tree, and the tags go on
    # HEAD: an uncommitted version would be a tag whose commit's manifest
    # says another, which every resolver refuses.
    dirty = git("status", "--porcelain", "--", "khora.toml", "packages").stdout.strip()
    if dirty:
        sys.exit(f"tag-packages: refused: uncommitted changes under packages/ or in khora.toml, which HEAD "
                 f"would not have; commit them first:\n{dirty}")
    for tag in wanted:
        name, version = tag[len("packages/"):].rsplit("/v", 1)
        git("tag", "-a", tag, "-m", f"{name} {version}", "HEAD")
    if wanted:
        # All of them or none, so that what to undo here is all of them.
        pushed = git("push", "--atomic", args.remote, *[f"refs/tags/{tag}" for tag in wanted], check=False)
        if pushed.returncode != 0:
            git("tag", "-d", *wanted)
            sys.exit(f"tag-packages: pushing failed, and the tags made here were deleted again: {pushed.stderr.strip()}")
    print(f"tag-packages: tagged and pushed {len(wanted)}", file=sys.stderr)


if __name__ == "__main__":
    main()
