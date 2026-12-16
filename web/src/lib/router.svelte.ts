// A small history-based router. Paths are relative to the base path the
// server injects as <base href>, so Coffer works under a sub-path too.

function detectBase(): string {
  const base = document.querySelector('base')?.getAttribute('href');
  if (!base) return '';
  return new URL(base, location.href).pathname.replace(/\/$/, '');
}

export const basePath = detectBase();

function currentLocation() {
  let path = location.pathname;
  if (basePath && path.startsWith(basePath)) path = path.slice(basePath.length);
  return { path: path || '/', query: new URLSearchParams(location.search) };
}

class Router {
  path = $state('/');
  query = $state(new URLSearchParams());

  constructor() {
    this.sync();
  }

  sync() {
    const loc = currentLocation();
    this.path = loc.path;
    this.query = loc.query;
  }
}

export const router = new Router();

/** The URL of an app page, e.g. href('/games/3'). */
export function href(path: string): string {
  return basePath + (path.startsWith('/') ? path : `/${path}`);
}

export function navigate(to: string, options: { replace?: boolean } = {}) {
  const url = href(to);
  if (options.replace) history.replaceState({}, '', url);
  else history.pushState({}, '', url);
  router.sync();
  if (!options.replace) window.scrollTo(0, 0);
}

window.addEventListener('popstate', () => router.sync());

/** Turns clicks on in-app links into client-side navigation. */
export function interceptLinks(event: MouseEvent) {
  if (event.defaultPrevented || event.button !== 0) return;
  if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
  const anchor = (event.target as Element | null)?.closest?.('a');
  if (!anchor || anchor.target || anchor.hasAttribute('download') || anchor.dataset.native !== undefined) return;
  const url = new URL(anchor.href, location.href);
  if (url.origin !== location.origin) return;
  if (basePath && url.pathname !== basePath && !url.pathname.startsWith(`${basePath}/`)) return;
  const path = url.pathname.slice(basePath.length) || '/';
  if (path.startsWith('/api/') || path.startsWith('/auth/')) return;
  event.preventDefault();
  if (url.hash && path === router.path) {
    document.getElementById(decodeURIComponent(url.hash.slice(1)))?.scrollIntoView();
    return;
  }
  navigate(path + url.search);
}
