// Runtime state for the installable front desk: service worker registration
// (secure contexts only), install prompt, installed detection and storage
// persistence. Started once from the root layout.
import { dev } from '$app/environment';
import { canUseServiceWorker, isInstalled, isIosSafari } from './platform';

interface BeforeInstallPromptEvent extends Event {
	prompt(): Promise<void>;
	userChoice: Promise<{ outcome: 'accepted' | 'dismissed' }>;
}

export type Persistence = 'unknown' | 'unsupported' | 'kept' | 'best-effort';

export const frontDesk = $state({
	/** Secure context with service workers available. */
	secure: false,
	/** Service worker active and controlling, or registered for next load. */
	offline: 'off' as 'off' | 'installing' | 'ready' | 'failed',
	installed: false,
	iosSafari: false,
	/** Chrome-style install prompt captured and waiting for a tap. */
	canPrompt: false,
	persistence: 'unknown' as Persistence
});

let deferredPrompt: BeforeInstallPromptEvent | undefined;

async function readPersistence() {
	const storage = navigator.storage;
	if (!storage?.persisted) {
		frontDesk.persistence = 'unsupported';
		return;
	}
	frontDesk.persistence = (await storage.persisted()) ? 'kept' : 'best-effort';
}

/** Ask the browser to keep the offline copy under storage pressure. Called
 *  on install and on launches from the Home Screen, or from a button. */
export async function requestPersistence(): Promise<void> {
	const storage = navigator.storage;
	if (!storage?.persist) {
		frontDesk.persistence = 'unsupported';
		return;
	}
	try {
		frontDesk.persistence = (await storage.persist()) ? 'kept' : 'best-effort';
	} catch {
		frontDesk.persistence = 'best-effort';
	}
}

export async function promptInstall(): Promise<void> {
	const prompt = deferredPrompt;
	if (!prompt) return;
	deferredPrompt = undefined;
	frontDesk.canPrompt = false;
	await prompt.prompt();
	const { outcome } = await prompt.userChoice;
	if (outcome === 'accepted') await requestPersistence();
}

async function registerWorker() {
	try {
		frontDesk.offline = 'installing';
		const reg = await navigator.serviceWorker.register('/service-worker.js', {
			scope: '/',
			// Fetch the worker script and its imports past the HTTP cache.
			updateViaCache: 'none'
		});
		await navigator.serviceWorker.ready;
		frontDesk.offline = reg.active ? 'ready' : 'installing';
	} catch (err) {
		// An older worker, if any, keeps serving; this only reports.
		console.warn('front desk: service worker registration failed', err);
		frontDesk.offline = 'failed';
	}
}

/** Start once per page; returns a cleanup for `$effect`. */
export function startFrontDesk(): () => void {
	frontDesk.secure = canUseServiceWorker(window.isSecureContext, navigator);
	frontDesk.installed = isInstalled(
		window.matchMedia?.bind(window),
		(navigator as Navigator & { standalone?: boolean }).standalone
	);
	frontDesk.iosSafari = isIosSafari(navigator.userAgent, navigator.maxTouchPoints);

	if (!frontDesk.secure) return () => {};

	// Dev serves the worker as an ES module through vite; only the built
	// bundle registers.
	if (!dev) void registerWorker();

	void readPersistence().then(() => {
		if (frontDesk.installed && frontDesk.persistence === 'best-effort') {
			return requestPersistence();
		}
	});

	const onPrompt = (event: Event) => {
		event.preventDefault();
		deferredPrompt = event as BeforeInstallPromptEvent;
		frontDesk.canPrompt = true;
	};
	const onInstalled = () => {
		deferredPrompt = undefined;
		frontDesk.canPrompt = false;
		frontDesk.installed = true;
		void requestPersistence();
	};
	window.addEventListener('beforeinstallprompt', onPrompt);
	window.addEventListener('appinstalled', onInstalled);
	return () => {
		window.removeEventListener('beforeinstallprompt', onPrompt);
		window.removeEventListener('appinstalled', onInstalled);
	};
}
