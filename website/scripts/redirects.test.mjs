// Run after `npm run sync:docs`, which writes the list of pages.
//
// **What this prevents: a redirect that only a page's refresh performs**, which
// drops the `#anchor` of every link `khora --help` and an error message print.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import worker from '../src/worker.ts';
import { redirectFor, redirects } from '../src/redirects.mjs';
import { upcomingTree } from '../src/generated/redirects.js';
import { current } from '../versions.mjs';

const env = { ASSETS: { fetch: async () => new Response('the asset') } };
const ask = (path) => worker.fetch(new Request(`https://khoralang.com${path}`), env);

test('every listed path is an HTTP redirect, with and without a slash', async () => {
  for (const [from, to] of Object.entries(redirects)) {
    for (const path of [from, `${from}/`]) {
      const answer = await ask(path);
      assert.equal(answer.status, 302, path);
      assert.equal(answer.headers.get('location'), new URL(to, 'https://khoralang.com').href, path);
    }
  }
});

test('a page of the version being written leads to next', { skip: !upcomingTree }, () => {
  assert.equal(redirectFor(`/docs/${upcomingTree}/reference/environment/`), '/docs/next/reference/environment/');
  assert.equal(redirectFor(`/docs/${upcomingTree}/llms.txt`), '/docs/next/llms.txt');
  assert.equal(redirectFor(`/docs/${upcomingTree}`), '/docs/next/');
});

test('a query goes along, and what is not listed is served', async () => {
  const answer = await ask('/docs/reference/traps/?x=1');
  assert.equal(answer.headers.get('location'), `https://khoralang.com/docs/${current}/reference/traps/?x=1`);
  for (const path of ['/', '/docs/next/reference/traps/', `/docs/${current}/`, '/constructor', '/docs/nosuch/']) {
    assert.equal(await (await ask(path)).text(), 'the asset', path);
  }
});
