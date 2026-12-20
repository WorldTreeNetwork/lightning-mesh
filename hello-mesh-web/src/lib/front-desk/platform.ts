// Browser and install detection for the front desk. Pure, so tests can feed
// user-agent strings.

const OTHER_IOS_BROWSERS = /(CriOS|FxiOS|EdgiOS|OPiOS|OPT\/|GSA\/|YaBrowser|DuckDuckGo|Brave|Ddg)/;

/** iOS or iPadOS Safari itself, not another browser or an in-app web view. */
export function isIosSafari(userAgent: string, maxTouchPoints = 0): boolean {
	const ios =
		/iP(hone|od|ad)/.test(userAgent) || (/Macintosh/.test(userAgent) && maxTouchPoints > 1);
	if (!ios) return false;
	// In-app web views (Instagram, Gmail, …) drop the `Safari/` token.
	if (!/Version\/[\d.]+.*Safari\//.test(userAgent)) return false;
	return !OTHER_IOS_BROWSERS.test(userAgent);
}

/** Running from the Home Screen / as an installed app rather than in a tab. */
export function isInstalled(
	matchMedia: ((query: string) => { matches: boolean }) | undefined,
	navigatorStandalone: boolean | undefined
): boolean {
	if (navigatorStandalone === true) return true;
	if (!matchMedia) return false;
	return ['standalone', 'fullscreen', 'minimal-ui', 'window-controls-overlay'].some(
		(mode) => matchMedia(`(display-mode: ${mode})`).matches
	);
}

/** Service workers are only offered in a secure context. Plain
 *  http://hello.mesh is not one, so the worker is never registered there. */
export function canUseServiceWorker(isSecureContext: boolean, nav: Navigator | undefined): boolean {
	return isSecureContext && !!nav && 'serviceWorker' in nav;
}
