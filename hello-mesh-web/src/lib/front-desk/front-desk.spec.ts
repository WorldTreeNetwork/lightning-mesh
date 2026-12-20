import { describe, expect, it } from 'vitest';
import { canUseServiceWorker, isInstalled, isIosSafari } from './platform';
import {
	ownHttpsName,
	recallCertificate,
	rememberCertificate,
	runway,
	trustedEntry
} from './validity';
import type { DirectoryHttpsName } from '../directory/api';

const NOW = 1_800_000_000;
const DAY = 86_400;
const name = (fqdn: string, notAfter: number, state = 'ok'): DirectoryHttpsName => ({
	fqdn,
	not_after: notAfter,
	state: state as DirectoryHttpsName['state']
});

const IPHONE_SAFARI =
	'Mozilla/5.0 (iPhone; CPU iPhone OS 18_2 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Mobile/15E148 Safari/604.1';
const IPHONE_CHROME =
	'Mozilla/5.0 (iPhone; CPU iPhone OS 18_2 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/131.0.6778.73 Mobile/15E148 Safari/604.1';
const IPHONE_INSTAGRAM =
	'Mozilla/5.0 (iPhone; CPU iPhone OS 18_2 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 Instagram 360.0.0.0';
const IPAD_DESKTOP_UA =
	'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15';
const ANDROID_CHROME =
	'Mozilla/5.0 (Linux; Android 15; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36';

describe('platform', () => {
	it('shows the iOS hint only in Safari', () => {
		expect(isIosSafari(IPHONE_SAFARI)).toBe(true);
		expect(isIosSafari(IPAD_DESKTOP_UA, 5)).toBe(true);
		expect(isIosSafari(IPAD_DESKTOP_UA, 0)).toBe(false); // a real Mac
		expect(isIosSafari(IPHONE_CHROME)).toBe(false);
		expect(isIosSafari(IPHONE_INSTAGRAM)).toBe(false);
		expect(isIosSafari(ANDROID_CHROME)).toBe(false);
	});

	it('detects running installed', () => {
		const media = (match: string) => (q: string) => ({ matches: q === match });
		expect(isInstalled(media('(display-mode: standalone)'), undefined)).toBe(true);
		expect(isInstalled(media('(display-mode: browser)'), undefined)).toBe(false);
		expect(isInstalled(undefined, true)).toBe(true);
		expect(isInstalled(undefined, undefined)).toBe(false);
	});

	it('never registers a worker outside a secure context', () => {
		const nav = { serviceWorker: {} } as unknown as Navigator;
		expect(canUseServiceWorker(false, nav)).toBe(false);
		expect(canUseServiceWorker(true, nav)).toBe(true);
		expect(canUseServiceWorker(true, {} as Navigator)).toBe(false);
	});
});

describe('validity', () => {
	it('finds this origin by exact host, case-insensitive', () => {
		const names = [name('a.example', NOW + DAY), name('Front.Example', NOW + 2 * DAY)];
		expect(ownHttpsName(names, 'front.example')?.not_after).toBe(NOW + 2 * DAY);
		expect(ownHttpsName(names, 'other.example')).toBeUndefined();
	});

	it('offers the longest-lived live name as trusted entry, never an expired one', () => {
		expect(
			trustedEntry([name('a.example', NOW + DAY), name('b.example', NOW + 9 * DAY)], NOW)
		).toEqual({ fqdn: 'b.example', url: 'https://b.example/', notAfter: NOW + 9 * DAY });
		expect(trustedEntry([name('a.example', NOW - 1)], NOW)).toBeUndefined();
		expect(trustedEntry([name('a.example', NOW + DAY, 'expired')], NOW)).toBeUndefined();
		expect(trustedEntry([], NOW)).toBeUndefined();
	});

	it('rounds runway up and marks expiry', () => {
		expect(runway(NOW + DAY + 1, NOW)).toMatchObject({ expired: false, days: 2 });
		expect(runway(NOW + 1, NOW)).toMatchObject({ expired: false, days: 1 });
		expect(runway(NOW, NOW)).toMatchObject({ expired: true, days: 0 });
	});

	it('remembers the date only for the same host', () => {
		const store = new Map<string, string>();
		const storage = {
			getItem: (k: string) => store.get(k) ?? null,
			setItem: (k: string, v: string) => void store.set(k, v)
		} as Storage;
		rememberCertificate(storage, name('Front.Example', NOW + DAY));
		expect(recallCertificate(storage, 'front.example')).toBe(NOW + DAY);
		expect(recallCertificate(storage, 'other.example')).toBeUndefined();
		expect(recallCertificate(undefined, 'front.example')).toBeUndefined();
		const throwing = {
			getItem: () => {
				throw new Error('blocked');
			}
		} as unknown as Storage;
		expect(recallCertificate(throwing, 'front.example')).toBeUndefined();
	});
});
