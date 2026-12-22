// `node --test scripts/packages.test.mjs`: the package list's reading of an
// index entry and of a repository's tags.

import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';

import { manifestLine, newestRelease, parseEntry, readIndex, releaseOf } from './packages.mjs';

const ENTRY = `name = "postgres"
git = "https://github.com/codyspate/khoralang"
subdir = "packages/postgres"
description = "PostgreSQL driver, with a \\"quoted\\" word"
license = "MIT OR Apache-2.0"
keywords = ["database", "postgres"]
owners = ["codyspate"]
`;

test('an entry is read key by key', () => {
  const entry = parseEntry(ENTRY, 'packages/postgres.toml');
  assert.equal(entry.name, 'postgres');
  assert.equal(entry.subdir, 'packages/postgres');
  assert.equal(entry.description, 'PostgreSQL driver, with a "quoted" word');
  assert.deepEqual(entry.keywords, ['database', 'postgres']);
});

test('anything outside the schema is refused with the file and line', () => {
  assert.throws(() => parseEntry(`${ENTRY}homepage = "x"\n`, 'packages/postgres.toml'), /postgres\.toml:8: `homepage`/);
  assert.throws(() => parseEntry('name = 3\n', 'packages/x.toml'), /x\.toml:1: expected a string/);
  assert.throws(() => parseEntry('git = "u"\n', 'packages/x.toml'), /missing `name`/);
});

// `git` reaches `git ls-remote` as an argument, in a job that deploys the
// site: one starting with `-` is an option to git, and `--upload-pack` runs a
// command.
test('an entry whose git is not an https address, or whose subdir climbs out, is refused', () => {
  const swap = (from, to) => ENTRY.replace(from, to);
  for (const git of ['--upload-pack=touch x;', 'file:///etc', 'git@github.com:a/b', 'https://u:token@github.com/a/b', 'https://a/b c']) {
    assert.throws(() => parseEntry(swap('https://github.com/codyspate/khoralang', git), 'packages/postgres.toml'), /`git = /, git);
  }
  for (const subdir of ['../x', '/etc', 'a/../../b', '-x', 'a\\\\b']) {
    assert.throws(() => parseEntry(swap('packages/postgres', subdir), 'packages/postgres.toml'), /`subdir = /, subdir);
  }
});

// **For the value the check above misses**: handed to git as it is, an option
// is a repository that does not exist. The first would create a marker file.
test('a value that is an option is not one to git', async () => {
  const scratch = mkdtempSync(path.join(os.tmpdir(), 'khora-packages-'));
  try {
    const marker = path.join(scratch, 'ran');
    assert.equal(releaseOf({ name: 'x', git: `--upload-pack=touch ${marker};`, subdir: null }), null);
    assert.ok(!existsSync(marker), 'ls-remote ran its repository');
    await assert.rejects(readIndex('--no-such-option'), /repository '--no-such-option'/);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test('the newest release skips pre-releases, other packages and other tags', () => {
  const listing = [
    'a\trefs/tags/packages/postgres/v0.2.0',
    'b\trefs/tags/packages/postgres/v0.10.0',
    'c\trefs/tags/packages/postgres/v0.10.0^{}',
    'd\trefs/tags/packages/postgres/v0.11.0-rc.1',
    'e\trefs/tags/packages/otlp/v9.0.0',
    'f\trefs/tags/v0.4.0',
  ].join('\n');
  assert.equal(newestRelease(listing, 'packages/postgres/'), '0.10.0', 'numerically, not as text');
  assert.equal(newestRelease(listing, 'packages/ai/'), null);
  assert.equal(newestRelease(listing, ''), '0.4.0');
});

test('the manifest line is the one `khora install` writes', () => {
  const entry = parseEntry(ENTRY, 'packages/postgres.toml');
  assert.equal(
    manifestLine(entry, '0.2.0'),
    'postgres = { git = "https://github.com/codyspate/khoralang", version = "0.2.0", subdir = "packages/postgres" }',
  );
});
