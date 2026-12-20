/// <reference no-default-lib="true"/>
/// <reference lib="esnext" />
/// <reference lib="webworker" />
/// <reference types="@sveltejs/kit" />
// Offline front desk (add-installable-front-desk). Hand-written, no Workbox.
//
// - Registered only in a secure context ($lib/front-desk/register.ts); plain
//   http://hello.mesh never gets here.
// - One cache per build. Install caches every shell file or fails, so a
//   failed update leaves the previous worker and its cache serving.
// - Cache-first for the shell, so the page opens with no network and with a
//   server whose certificate is no longer valid.
// - Same-origin GET only. /api/* is live mesh state: never cached, never
//   answered here. Nothing here builds a URL, so there is no path from an
//   https:// request to http://.
import { build, files, prerendered, version } from '$service-worker';

const sw = self as unknown as ServiceWorkerGlobalScope;

const CACHE_PREFIX = 'front-desk-';
const CACHE = `${CACHE_PREFIX}${version}`;
// '/' is the SPA shell (index.html); prerendered pages ride along. addAll
// rejects duplicates, and `prerendered` already lists '/'.
const SHELL = '/';
const ASSETS = [...new Set([SHELL, ...build, ...files, ...prerendered])];

sw.addEventListener('install', (event) => {
	event.waitUntil(install());
	// No skipWaiting: a page already open keeps the version it loaded, so its
	// lazy chunks stay in the cache it expects. The new version takes over on
	// the next cold start.
});

/** Fetch every shell file or fail the install, so a broken update never
 *  replaces the working version. mjolnir-hello answers a missing path with
 *  the SPA's index.html and status 200, so a non-page asset that comes back
 *  as HTML counts as missing. `cache: 'reload'` skips the HTTP cache. */
async function install() {
	const pages = new Set([SHELL, ...prerendered]);
	const fetched = await Promise.all(
		ASSETS.map(async (url) => {
			const res = await fetch(new Request(url, { cache: 'reload' }));
			const html = (res.headers.get('content-type') ?? '').startsWith('text/html');
			if (!res.ok || (html && !pages.has(url) && !url.endsWith('.html'))) {
				throw new Error(`front desk: ${url} unavailable (${res.status})`);
			}
			return [url, res] as const;
		})
	);
	const cache = await caches.open(CACHE);
	try {
		await Promise.all(fetched.map(([url, res]) => cache.put(url, res)));
	} catch (err) {
		await caches.delete(CACHE);
		throw err;
	}
}

sw.addEventListener('activate', (event) => {
	// Only reached once this version installed completely.
	event.waitUntil(
		caches
			.keys()
			.then((keys) =>
				Promise.all(
					keys
						.filter((key) => key.startsWith(CACHE_PREFIX) && key !== CACHE)
						.map((key) => caches.delete(key))
				)
			)
	);
});

sw.addEventListener('fetch', (event) => {
	const req = event.request;
	if (req.method !== 'GET') return;
	const url = new URL(req.url);
	if (url.origin !== sw.location.origin) return;
	if (url.pathname.startsWith('/api/')) return;

	event.respondWith(answer(req, url));
});

async function answer(req: Request, url: URL): Promise<Response> {
	const cache = await caches.open(CACHE);
	const hit = await cache.match(url.pathname);
	if (hit) return hit;
	if (req.mode === 'navigate') {
		// Client-side routes all boot from the SPA shell.
		const shell = await cache.match(SHELL);
		if (shell) return shell;
	}
	return fetch(req);
}
