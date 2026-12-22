// Builds the website's package list out of the package index.
//
// **Read at site build time, from the index itself**, so the list cannot
// drift from what `khora search` finds: the index repository is cloned, each
// entry is read, and each package's repository is asked for its newest
// release with `git ls-remote`, since versions live in tags and not in the
// index. The result is `src/generated/packages.json`, which the pages under
// `src/pages/packages/` render and `/packages/index.json` serves as is.
//
// `KHORA_INDEX` names another index (a URL or a local path), as it does for
// `khora`. A clone that fails fails the build: a site that silently listed no
// packages would look like an empty ecosystem rather than a broken build. A
// repository that cannot be asked for its tags only loses its version, with
// a warning, because one unreachable package should not take the site down.

import { execFileSync } from 'node:child_process';
import { mkdtemp, mkdir, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const DEFAULT_INDEX = 'https://github.com/codyspate/khora-index';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

/// The keys an entry may have. The index's own checks hold entries to this
/// schema; a key outside it means this script is older than the index.
const KEYS = new Set(['name', 'git', 'subdir', 'description', 'license', 'keywords', 'owners']);

/// Reads one index entry: flat `key = "string"` and `key = ["a", "b"]`
/// lines, which is all the schema has. Anything else is refused with the
/// file and line, rather than guessed at.
export function parseEntry(text, file) {
  const entry = {};
  text.split(/\r?\n/).forEach((raw, index) => {
    const line = raw.trim();
    if (line === '' || line.startsWith('#')) return;
    const where = `${file}:${index + 1}`;
    const match = /^([A-Za-z_][A-Za-z0-9_-]*)\s*=\s*(.+)$/.exec(line);
    if (!match) throw new Error(`${where}: not a \`key = value\` line: ${line}`);
    const [, key, value] = match;
    if (!KEYS.has(key)) throw new Error(`${where}: \`${key}\` is not a key an index entry has`);
    entry[key] = parseValue(value.replace(/\s+#[^"\]]*$/, ''), where);
  });
  for (const key of ['name', 'git', 'description']) {
    if (typeof entry[key] !== 'string') throw new Error(`${file}: missing \`${key}\``);
  }
  // `git` goes to `git ls-remote` as an argument, in the job that deploys
  // this site: one starting with `-` would be an option, and git runs what
  // `--upload-pack` names. The index's checks refuse these too; an index
  // named by KHORA_INDEX has had no checks this build can see.
  if (!/^https:\/\/[^\s@/]+\/\S*$/.test(entry.git)) {
    throw new Error(`${file}: \`git = ${JSON.stringify(entry.git)}\` is not an https:// address without credentials`);
  }
  if (entry.subdir !== undefined
      && !(typeof entry.subdir === 'string'
           && entry.subdir.split('/').every((part) => /^[A-Za-z0-9_][A-Za-z0-9._-]*$/.test(part) && part !== '..'))) {
    throw new Error(`${file}: \`subdir = ${JSON.stringify(entry.subdir)}\` is not a relative path inside the repository`);
  }
  return {
    name: entry.name,
    git: entry.git,
    subdir: entry.subdir ?? null,
    description: entry.description,
    license: entry.license ?? null,
    keywords: entry.keywords ?? [],
    owners: entry.owners ?? [],
  };
}

function parseValue(value, where) {
  const text = value.trim();
  if (text.startsWith('"')) return parseString(text, where);
  if (text.startsWith('[') && text.endsWith(']')) {
    const inner = text.slice(1, -1).trim();
    if (inner === '') return [];
    return inner.split(/,(?=(?:[^"]*"[^"]*")*[^"]*$)/).map((item) => item.trim()).filter((item) => item !== '')
      .map((item) => parseString(item, where));
  }
  throw new Error(`${where}: expected a string or a list of strings, found ${text}`);
}

function parseString(text, where) {
  try {
    const value = JSON.parse(text);
    if (typeof value === 'string') return value;
  } catch {
    // Reported below.
  }
  throw new Error(`${where}: expected a quoted string, found ${text}`);
}

const SEMVER = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z.-]+))?$/;

/// The newest release in `git ls-remote --tags` output for a package whose
/// tags start with `prefix`: the highest `<prefix>v<semver>` that is not a
/// pre-release, or `null`.
export function newestRelease(listing, prefix) {
  let best = null;
  for (const line of listing.split(/\r?\n/)) {
    const reference = line.split('\t')[1];
    if (!reference?.startsWith(`refs/tags/${prefix}v`)) continue;
    const version = reference.slice(`refs/tags/${prefix}v`.length).replace(/\^\{\}$/, '');
    const match = SEMVER.exec(version);
    if (!match || match[4] !== undefined) continue;
    const numbers = match.slice(1, 4).map(Number);
    if (best === null || compare(numbers, best.numbers) > 0) best = { version, numbers };
  }
  return best?.version ?? null;
}

function compare(a, b) {
  for (let i = 0; i < 3; i += 1) {
    if (a[i] !== b[i]) return a[i] - b[i];
  }
  return 0;
}

/// What `khora install` writes for a package, so the page shows the line a
/// reader's manifest will actually get.
export function manifestLine(entry, version) {
  const requirement = version ? `, version = "${version}"` : '';
  const subdir = entry.subdir ? `, subdir = "${entry.subdir}"` : '';
  return `${entry.name} = { git = "${entry.git}"${requirement}${subdir} }`;
}

export async function readIndex(location) {
  const scratch = await mkdtemp(path.join(os.tmpdir(), 'khora-index-'));
  try {
    execFileSync('git', ['clone', '--quiet', '--depth', '1', '--', location, scratch], { stdio: ['ignore', 'ignore', 'pipe'] });
    const directory = path.join(scratch, 'packages');
    const files = (await readdir(directory).catch(() => [])).filter((f) => f.endsWith('.toml')).sort();
    const entries = [];
    for (const file of files) {
      entries.push(parseEntry(await readFile(path.join(directory, file), 'utf8'), `packages/${file}`));
    }
    return entries;
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
}

export function releaseOf(entry) {
  const prefix = entry.subdir ? `${entry.subdir.replace(/\/+$/, '')}/` : '';
  try {
    const listing = execFileSync('git', ['ls-remote', '--tags', '--', entry.git, `refs/tags/${prefix}v*`], {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    return newestRelease(listing, prefix);
  } catch (error) {
    console.warn(`packages: could not list the releases of ${entry.name} (${entry.git}): ${error.message.split('\n')[0]}`);
    return null;
  }
}

export async function buildPackages(location = process.env.KHORA_INDEX || DEFAULT_INDEX) {
  const entries = await readIndex(location);
  const packages = entries.map((entry) => {
    const version = releaseOf(entry);
    return { ...entry, version, install: `khora install ${entry.name}`, manifest: manifestLine(entry, version) };
  });
  const file = path.join(root, 'src', 'generated', 'packages.json');
  await mkdir(path.dirname(file), { recursive: true });
  await writeFile(file, `${JSON.stringify({ index: location, packages }, null, 2)}\n`, 'utf8');
  console.log(`packages: ${packages.length} from ${location}`);
  return packages;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  buildPackages().catch((error) => {
    console.error(`packages: ${error.message}`);
    process.exit(1);
  });
}
