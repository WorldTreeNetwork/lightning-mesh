// Offline validity of this front desk's own HTTPS name, and the trusted-entry
// pick for walk-up HTTP (add-installable-front-desk). Names come only from the
// directory's `https_names` and `location`; no hostname shape is assumed.
import type { DirectoryHttpsName } from '../directory/api';
import { httpsNameDisplay } from '../https/status';

const DAY_SECONDS = 86_400;
export const REMEMBERED_KEY = 'front-desk:certificate';

/** The `https_names` entry served at this page's host, if any. */
export function ownHttpsName(
	names: DirectoryHttpsName[],
	hostname: string
): DirectoryHttpsName | undefined {
	const host = hostname.toLowerCase();
	return names.find((name) => name.fqdn.toLowerCase() === host);
}

/** For walk-up HTTP: the non-expired name that lasts longest, as an https URL.
 *  The directory's `https_names` are this router's installed certificates. */
export function trustedEntry(
	names: DirectoryHttpsName[],
	now: number
): { fqdn: string; url: string; notAfter: number } | undefined {
	let best: { fqdn: string; url: string; notAfter: number } | undefined;
	for (const name of names) {
		const shown = httpsNameDisplay(name, now);
		if (!shown.url) continue;
		if (!best || name.not_after > best.notAfter) {
			best = { fqdn: name.fqdn, url: `${shown.url}/`, notAfter: name.not_after };
		}
	}
	return best;
}

export interface Runway {
	expired: boolean;
	/** Whole days left, rounded up, so a live certificate never shows zero. */
	days: number;
	until: Date;
}

export function runway(notAfter: number, now: number): Runway {
	const expired = !Number.isFinite(notAfter) || now >= notAfter;
	return {
		expired,
		days: expired ? 0 : Math.ceil((notAfter - now) / DAY_SECONDS),
		until: new Date(notAfter * 1000)
	};
}

interface Remembered {
	fqdn: string;
	not_after: number;
}

/** Keep the last known expiry so the installed app can show it offline. */
export function rememberCertificate(storage: Storage | undefined, name: DirectoryHttpsName) {
	try {
		storage?.setItem(
			REMEMBERED_KEY,
			JSON.stringify({ fqdn: name.fqdn.toLowerCase(), not_after: name.not_after })
		);
	} catch {
		// Private mode or blocked storage: the date just isn't shown offline.
	}
}

export function recallCertificate(
	storage: Storage | undefined,
	hostname: string
): number | undefined {
	try {
		const raw = storage?.getItem(REMEMBERED_KEY);
		if (!raw) return undefined;
		const value = JSON.parse(raw) as Partial<Remembered>;
		if (value.fqdn !== hostname.toLowerCase()) return undefined;
		return typeof value.not_after === 'number' && Number.isFinite(value.not_after)
			? value.not_after
			: undefined;
	} catch {
		return undefined;
	}
}
