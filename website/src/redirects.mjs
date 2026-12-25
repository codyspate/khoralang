// Every path that is answered with another: one list, read by the Astro
// config, which writes a page for each, and by the Worker, which redirects.
//
// **What the Worker's half prevents: a link that loses its anchor.** The page
// Astro writes is a meta refresh to a fixed address, so
// `/docs/v0.5/reference/environment/#the-build-cache`, which `khora --help`
// prints, landed at the top of the page. A browser carries the fragment over an
// HTTP redirect by itself, and `curl` and an agent follow one where they read
// the refresh page as the answer.
import { current, repository as source } from '../versions.mjs';
import { unversioned as unversionedPages, upcoming, upcomingTree } from './generated/redirects.js';

// **The Guide's pages, where they went.**
//
// `docs/design/docs-urls.md` says a page that moves leaves a redirect, and
// fifteen of them moved at once: the Guide taught the same constructs the
// Reference specified, one page against one page, so it was dissolved into the
// Reference and the two sections that were genuinely distinct. These are the
// links already written down in other people's bookmarks and issues.
const guidePages = Object.fromEntries(
  Object.entries({
    '/docs/guide': 'reference/',
    '/docs/guide/values-and-functions': 'reference/expressions/',
    '/docs/guide/control-flow': 'reference/control-flow/',
    '/docs/guide/data-types': 'reference/types/',
    '/docs/guide/pattern-matching': 'reference/patterns/',
    '/docs/guide/pipelines': 'reference/expressions/',
    '/docs/guide/generics-and-traits': 'reference/generics/',
    '/docs/guide/errors-and-raises': 'reference/failures/',
    '/docs/guide/effects-and-capabilities': 'reference/capabilities/',
    '/docs/guide/resources-and-regions': 'reference/memory-and-resources/',
    '/docs/guide/fibers-and-nurseries': 'reference/concurrency/',
    '/docs/guide/shared-state': 'reference/sharing/',
    '/docs/guide/testing': 'reference/testing/',
    '/docs/guide/modules-and-packages': 'reference/modules-and-packages/',
    '/docs/guide/collections-and-strings': 'stdlib/',
  }).map(([from, to]) => [from, `/docs/${current}/${to}`]),
);

// **Every unversioned `/docs/...` path keeps working, by landing in the current
// version.** These are the links in other people's bookmarks, issues and Stack
// Overflow answers, written before there was a version segment to write. A
// reader following one gets the documentation for the release they can install,
// which is the same thing the path meant when they saved it.
const unversioned = { '/docs': `/docs/${current}/`, ...unversionedPages };

// **Short paths, because they are what gets typed and pasted.**
//
// Section 17 of `docs/release-readiness.md` asks for direct paths to
// installation, releases, source, security reporting and contribution
// information. These are that: `khoralang.com/install` is a thing somebody can
// say out loud, and it survives the page it points at being reorganised.
//
// The three that leave the site go to files rather than to pages on purpose.
// `SECURITY.md` and `CONTRIBUTING.md` are read by people arriving from a
// vulnerability report or a pull request, and both are places where the
// canonical text is the one in the repository being contributed to.
const shortPaths = {
  '/install': `/docs/${current}/getting-started/installation/`,
  '/docs/install': `/docs/${current}/getting-started/installation/`,
  '/guide': `/docs/${current}/reference/`,
  '/reference': `/docs/${current}/reference/`,
  '/stdlib': `/docs/${current}/stdlib/`,
  '/versioning': `/docs/${current}/reference/compatibility/`,
  '/limitations': `/docs/${current}/limitations/`,
  '/releases': `${source}/releases`,
  '/source': source,
  '/security': `${source}/blob/main/SECURITY.md`,
  '/contributing': `${source}/blob/main/CONTRIBUTING.md`,
  '/changelog': `${source}/blob/main/CHANGELOG.md`,
};

export const redirects = { ...guidePages, ...unversioned, ...upcoming, ...shortPaths };

/// Where `pathname` leads, or `null` for a path that is answered itself.
///
/// The version being written also answers for what is not a page, its
/// `llms.txt` and the text of its pages, which are in no list of routes.
export function redirectFor(pathname) {
  const path = pathname.length > 1 ? pathname.replace(/\/+$/, '') : pathname;
  if (Object.hasOwn(redirects, path)) return redirects[path];
  const prefix = upcomingTree && `/docs/${upcomingTree}/`;
  return prefix && pathname.startsWith(prefix) ? `/docs/next/${pathname.slice(prefix.length)}` : null;
}
