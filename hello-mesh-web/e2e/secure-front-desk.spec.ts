import { chromium, expect, test, type BrowserContext, type Page } from '@playwright/test';
import { spawn, execFileSync, type ChildProcess } from 'node:child_process';
import {
	cpSync,
	existsSync,
	mkdtempSync,
	mkdirSync,
	readFileSync,
	rmSync,
	writeFileSync
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

// The installed front desk on a real HTTPS origin (add-installable-front-desk).
//
// The real mjolnir-hello binary terminates TLS for a key-label test name with a
// throwaway self-signed certificate. Chromium trusts exactly that key
// (--ignore-certificate-errors-spki-list), so the page is a genuine secure
// context with no certificate error, which is what lets a service worker
// register. The server is started and stopped by the test itself, so "router
// unreachable" means the process is really gone.

const PORT = Number(process.env.HELLO_TLS_SMOKE_PORT ?? 8790);
// hello derives its TLS name from the node key, the guild and the zone, and
// serves no other. Seed and guild are the fixtures of https_front_desk.rs
// (RFC 8032 test 1, never a real node), so the labels are the ones pinned there.
const NODE_SEED = '9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60';
const GUILD_ID = '11'.repeat(32);
const ZONE = 'frontdesk.test';
const NAME = `c5vttf3657cgyshy.qevsfcwk.${ZONE}`;
const ORIGIN = `https://${NAME}:${PORT}`;
const DAY = 86_400;

const webRoot = resolve(fileURLToPath(new URL('..', import.meta.url)));
const repoRoot = resolve(webRoot, '..');
const binary = join(
	process.env.CARGO_TARGET_DIR ?? join(repoRoot, 'target'),
	'debug',
	'mjolnir-hello'
);

let work: string;
let staticRoot: string;
let spki: string;
let server: ChildProcess | undefined;
const notAfter = Math.floor(Date.now() / 1000) + 40 * DAY;

async function startServer() {
	server = spawn(
		binary,
		[
			'--bind',
			'127.0.0.1:0',
			'--tls-cert',
			join(work, 'tls.crt'),
			'--tls-key',
			join(work, 'tls.key'),
			'--tls-bind',
			`127.0.0.1:${PORT}`,
			'--node-secret',
			join(work, 'secret'),
			'--house-guild-file',
			join(work, 'house-guild-id'),
			'--https-zone',
			ZONE,
			'--static-root',
			staticRoot,
			'--directory-file',
			join(work, 'directory.json'),
			'--radio-file',
			join(work, 'radio.json'),
			'--spool-dir',
			join(work, 'pending')
		],
		{ stdio: 'ignore' }
	);
	// Ready when the TLS port accepts and answers.
	for (let i = 0; i < 100; i++) {
		try {
			execFileSync(
				'curl',
				['-sk', '--resolve', `${NAME}:${PORT}:127.0.0.1`, `${ORIGIN}/api/health`],
				{
					stdio: 'ignore'
				}
			);
			return;
		} catch {
			await new Promise((r) => setTimeout(r, 100));
		}
	}
	throw new Error('mjolnir-hello TLS listener did not come up');
}

async function stopServer() {
	if (!server) return;
	const exited = new Promise((r) => server!.once('exit', r));
	server.kill('SIGKILL');
	await exited;
	server = undefined;
}

function launch(userDataDir: string, trusted = true): Promise<BrowserContext> {
	return chromium.launchPersistentContext(userDataDir, {
		headless: true,
		args: [
			`--host-resolver-rules=MAP ${NAME} 127.0.0.1`,
			...(trusted ? [`--ignore-certificate-errors-spki-list=${spki}`] : [])
		]
	});
}

async function controlledPage(context: BrowserContext): Promise<Page> {
	const page = context.pages()[0] ?? (await context.newPage());
	await page.goto(`${ORIGIN}/`);
	await page.evaluate(async () => {
		await navigator.serviceWorker.ready;
	});
	// First load is not controlled; the next one is.
	await page.reload();
	await expect.poll(() => page.evaluate(() => !!navigator.serviceWorker.controller)).toBe(true);
	return page;
}

/** Ask the browser to check for a new worker; report where it ended up. */
const tryUpdate = (page: Page) =>
	page.evaluate(async () => {
		const reg = (await navigator.serviceWorker.getRegistration())!;
		try {
			await reg.update();
		} catch (e) {
			return `update threw ${e}`;
		}
		for (let i = 0; i < 50 && reg.installing; i++) await new Promise((r) => setTimeout(r, 100));
		return reg.waiting ? 'waiting' : 'not installed';
	});

const cacheNames = (page: Page) =>
	page.evaluate(async () => (await caches.keys()).filter((k) => k.startsWith('front-desk-')));

test.describe.configure({ mode: 'serial' });

test.beforeAll(async () => {
	if (!existsSync(binary)) throw new Error(`missing ${binary} — cargo build -p mjolnir-hello`);
	if (!existsSync(join(webRoot, 'build', 'service-worker.js')))
		throw new Error('missing build/service-worker.js — bun run build');
	work = mkdtempSync(join(tmpdir(), 'hello-tls-smoke-'));
	staticRoot = join(work, 'static');
	cpSync(join(webRoot, 'build'), staticRoot, { recursive: true });
	mkdirSync(join(work, 'pending'));
	writeFileSync(join(work, 'secret'), `${NODE_SEED}\n`);
	writeFileSync(join(work, 'house-guild-id'), GUILD_ID);
	execFileSync(
		'openssl',
		[
			'req',
			'-x509',
			'-newkey',
			'ec',
			'-pkeyopt',
			'ec_paramgen_curve:prime256v1',
			'-nodes',
			'-keyout',
			join(work, 'tls.key'),
			'-out',
			join(work, 'tls.crt'),
			'-days',
			'2',
			'-subj',
			`/CN=${NAME}`,
			'-addext',
			`subjectAltName=DNS:${NAME}`
		],
		{ stdio: 'ignore' }
	);
	const der = execFileSync('openssl', [
		'pkey',
		'-in',
		join(work, 'tls.key'),
		'-pubout',
		'-outform',
		'DER'
	]);
	spki = execFileSync('openssl', ['dgst', '-sha256', '-binary'], { input: der }).toString('base64');
	writeFileSync(
		join(work, 'directory.json'),
		JSON.stringify({
			version: 1,
			node: null,
			neighbors: [],
			identities: [],
			services: [],
			https_names: [{ fqdn: NAME, not_after: notAfter, state: 'ok' }]
		})
	);
	writeFileSync(join(work, 'radio.json'), JSON.stringify({ version: 1 }));
	await startServer();
});

test.afterAll(async () => {
	await stopServer();
	if (work) rmSync(work, { recursive: true, force: true });
});

test('serves the worker and manifest revalidated, with correct types', () => {
	const head = (path: string) =>
		execFileSync('curl', [
			'-skD',
			'-',
			'-o',
			'/dev/null',
			'--resolve',
			`${NAME}:${PORT}:127.0.0.1`,
			`${ORIGIN}${path}`
		])
			.toString()
			.toLowerCase();
	const sw = head('/service-worker.js');
	expect(sw).toContain('content-type: text/javascript');
	expect(sw).toContain('cache-control: no-cache');
	const manifest = head('/manifest.webmanifest');
	expect(manifest).toContain('content-type: application/manifest+json');
	expect(manifest).toContain('cache-control: no-cache');
	expect(head('/')).not.toContain('set-cookie');
});

test('installs, shows offline runway, and opens with the server stopped', async () => {
	const profile = mkdtempSync(join(tmpdir(), 'hello-tls-profile-'));
	const context = await launch(profile);
	try {
		const page = await controlledPage(context);
		expect(await page.evaluate(() => window.isSecureContext)).toBe(true);
		expect(await cacheNames(page)).toHaveLength(1);
		await expect(page.getByTestId('front-desk-runway')).toContainText('40 days');
		await expect(page.getByTestId('front-desk-nudge')).toContainText('Install it before');
		expect(await context.cookies()).toEqual([]);

		await stopServer();
		const offline = await context.newPage();
		await offline.goto(`${ORIGIN}/`);
		await expect(offline.getByTestId('front-desk')).toBeVisible();
		// The date was remembered, so the runway shows with no directory.
		await expect(offline.getByTestId('front-desk-runway')).toContainText('40 days');
		// A client-side route also boots from the cached shell.
		await offline.goto(`${ORIGIN}/assert`);
		expect(await offline.evaluate(() => document.querySelector('script') !== null)).toBe(true);
	} finally {
		await context.close();
		await startServer();
		rmSync(profile, { recursive: true, force: true });
	}
});

test('a failed update leaves the working version serving', async () => {
	const profile = mkdtempSync(join(tmpdir(), 'hello-tls-profile-'));
	const context = await launch(profile);
	const swPath = join(staticRoot, 'service-worker.js');
	const original = readFileSync(swPath, 'utf8');
	try {
		const page = await controlledPage(context);
		const [before] = await cacheNames(page);

		// Version B lists an asset the server cannot serve: its install fails.
		writeFileSync(
			swPath,
			original
				.replace(/`\d{10,}`/, '`999`')
				.replace('robots.txt`]', 'robots.txt`,e+`/missing-in-b.js`]')
		);
		expect(readFileSync(swPath, 'utf8')).toContain('missing-in-b.js');
		const outcome = await tryUpdate(page);
		console.log(`[failed update] ${outcome}`);
		expect(outcome).not.toBe('waiting');
		expect(await cacheNames(page)).toEqual([before]);

		// Server unreachable during the update check: same result.
		await stopServer();
		await page.evaluate(async () => {
			const reg = await navigator.serviceWorker.getRegistration();
			await reg!.update().catch(() => undefined);
		});
		expect(await cacheNames(page)).toEqual([before]);
		await page.reload();
		await expect(page.getByTestId('front-desk')).toBeVisible();

		// Control: a good version B does install, and waits without deleting A.
		await startServer();
		writeFileSync(swPath, original.replace(/`\d{10,}`/, '`998`'));
		expect(await tryUpdate(page)).toBe('waiting');
		expect((await cacheNames(page)).sort()).toEqual([before, 'front-desk-998'].sort());
	} finally {
		writeFileSync(swPath, original);
		await context.close();
		if (!server) await startServer();
		rmSync(profile, { recursive: true, force: true });
	}
});

test('observation: cached page after the certificate stops being trusted', async () => {
	// Not an assertion of product behaviour: records what desktop Chromium does
	// when the same profile reopens the origin and the certificate is no longer
	// trusted. The phone spike answers this for real devices.
	const profile = mkdtempSync(join(tmpdir(), 'hello-tls-profile-'));
	try {
		const first = await launch(profile);
		await controlledPage(first);
		await first.close();

		const second = await launch(profile, false);
		const page = second.pages()[0] ?? (await second.newPage());
		let result: string;
		try {
			await page.goto(`${ORIGIN}/`, { timeout: 10_000 });
			result = (await page.getByTestId('front-desk').isVisible())
				? 'served from cache'
				: 'loaded, no front desk';
		} catch (e) {
			result = `navigation failed: ${String(e).split('\n')[0]}`;
		}
		console.log(`[observation] untrusted certificate, warm worker: ${result}`);
		await second.close();
		expect(result).toBeTruthy();
	} finally {
		rmSync(profile, { recursive: true, force: true });
	}
});
