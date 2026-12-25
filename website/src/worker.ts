import { redirectFor } from './redirects.mjs';

interface Env {
  ASSETS: Fetcher;
}

const LEGACY_HOME_PATHS = new Set([
  '/home',
  '/home/',
  '/home.html',
  '/homepage.txt',
  '/docs/home',
  '/docs/home/',
  '/docs/home.html',
]);

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const url = new URL(request.url);

    if (LEGACY_HOME_PATHS.has(url.pathname)) {
      return Response.redirect(new URL('/', url), 301);
    }

    // Not permanent: where an unversioned path leads moves with every release,
    // and a browser keeps a 301 for as long as it likes.
    const target = redirectFor(url.pathname);
    if (target !== null) {
      const to = new URL(target, url);
      if (!to.search) to.search = url.search;
      return Response.redirect(to, 302);
    }

    // Astro now owns the real route structure: / is the product homepage and
    // Starlight content is generated under /docs/. The Worker only handles the
    // redirects above and otherwise serves the built asset as-is.
    return env.ASSETS.fetch(request);
  },
};
