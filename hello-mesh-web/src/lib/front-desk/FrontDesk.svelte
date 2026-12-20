<!--
	Installable front desk (add-installable-front-desk).
	- Walk-up http:// page: when this router has a live HTTPS name, offer the
	  https link and a QR code for it, with honest copy about the HTTP page.
	- Secure page: offline runway of this origin's certificate, install offer
	  (prompt button, or the iOS Safari Share hint), and storage persistence.
	Nothing renders on the HTTP page without a live HTTPS name.
-->
<script lang="ts">
	import { onMount } from 'svelte';
	import type { DirectoryHttpsName } from '$lib/directory/api';
	import { qrSvgPath } from '$lib/qr';
	import { Button } from '$lib/components/ui/button/index.js';
	import { frontDesk, promptInstall, requestPersistence } from './store.svelte';
	import {
		ownHttpsName,
		recallCertificate,
		rememberCertificate,
		runway,
		trustedEntry
	} from './validity';

	let { httpsNames = [], loaded = false }: { httpsNames?: DirectoryHttpsName[]; loaded?: boolean } =
		$props();

	let now = $state(Math.floor(Date.now() / 1000));
	let host = $state('');
	let storage: Storage | undefined;
	onMount(() => {
		host = location.hostname;
		try {
			storage = localStorage;
		} catch {
			storage = undefined;
		}
		const timer = setInterval(() => (now = Math.floor(Date.now() / 1000)), 60_000);
		return () => clearInterval(timer);
	});

	// Walk-up HTTP: the trusted entry.
	const entry = $derived(frontDesk.secure ? undefined : trustedEntry(httpsNames, now));
	const qr = $derived(entry ? qrSvgPath(entry.url) : undefined);

	// Secure page: this origin's own name, live or remembered.
	const own = $derived(host ? ownHttpsName(httpsNames, host) : undefined);
	$effect(() => {
		if (own) rememberCertificate(storage, own);
	});
	const notAfter = $derived(
		own?.not_after ?? (host ? recallCertificate(storage, host) : undefined)
	);
	const left = $derived(notAfter === undefined ? undefined : runway(notAfter, now));
	const untilText = $derived(
		left?.until.toLocaleDateString(undefined, { day: 'numeric', month: 'long', year: 'numeric' })
	);
	const showSecure = $derived(frontDesk.secure && host !== '');
</script>

{#if entry && qr}
	<section
		class="flex flex-col gap-3 rounded-lg border border-border bg-card p-5 text-card-foreground"
		data-testid="trusted-entry"
	>
		<h2 class="text-base font-semibold">Open the secure front desk</h2>
		<div class="flex items-center gap-3">
			<svg
				viewBox="0 0 {qr.size} {qr.size}"
				class="size-32 shrink-0 rounded bg-white"
				role="img"
				aria-label="QR code for {entry.url}"
				data-testid="trusted-entry-qr"
			>
				<path d={qr.d} fill="#000" />
			</svg>
			<div class="flex min-w-0 flex-col gap-2 text-sm">
				<!-- External HTTPS origin, not an app route. -->
				<!-- eslint-disable svelte/no-navigation-without-resolve -->
				<a href={entry.url} class="font-medium break-all text-primary hover:underline"
					>{entry.url}</a
				>
				<!-- eslint-enable svelte/no-navigation-without-resolve -->
				<p class="text-muted-foreground">
					Install the secure page to keep a copy that opens offline.
				</p>
			</div>
		</div>
		<p class="text-sm text-muted-foreground">
			This page is plain HTTP, so anything on the path could change it, this link included. The
			trusted way in is a QR code printed or shown by whoever runs this mesh. If the address there
			differs from this one, use theirs.
		</p>
	</section>
{:else if showSecure}
	<section
		class="flex flex-col gap-3 rounded-lg border border-border bg-card p-5 text-card-foreground"
		data-testid="front-desk"
	>
		<h2 class="text-base font-semibold">
			{frontDesk.installed ? 'Installed front desk' : 'Keep this front desk on your phone'}
		</h2>

		{#if left && untilText}
			{#if left.expired}
				<p class="text-sm" data-testid="front-desk-runway">
					This address's certificate expired on {untilText}. Connect a mesh gateway to the internet
					to renew it.
				</p>
			{:else}
				<p class="text-sm" data-testid="front-desk-runway">
					This address's certificate is valid offline until <strong>{untilText}</strong>
					({left.days}
					{left.days === 1 ? 'day' : 'days'}), unless a mesh gateway renews it sooner.
				</p>
			{/if}
		{:else if loaded}
			<p class="text-sm text-muted-foreground">This address has no certificate date on record.</p>
		{/if}

		{#if !frontDesk.installed && !left?.expired}
			<p class="text-sm text-muted-foreground" data-testid="front-desk-nudge">
				Install it{untilText ? ` before ${untilText}` : ''} so it opens from your Home Screen without
				the internet.
			</p>
			{#if frontDesk.canPrompt}
				<div><Button size="sm" onclick={promptInstall}>Install</Button></div>
			{:else if frontDesk.iosSafari}
				<p class="text-sm" data-testid="ios-install-hint">
					Tap <strong>Share</strong>, then <strong>Add to Home Screen</strong>.
				</p>
			{/if}
		{/if}

		{#if frontDesk.offline === 'failed'}
			<p class="text-sm text-muted-foreground">
				This browser did not save an offline copy. The page still works while you are connected.
			</p>
		{:else if frontDesk.offline === 'ready' && frontDesk.persistence === 'kept'}
			<p class="text-sm text-muted-foreground" data-testid="front-desk-persist">
				Offline copy saved and protected from automatic clearing.
			</p>
		{:else if frontDesk.offline === 'ready' && frontDesk.persistence === 'best-effort'}
			<div class="flex flex-wrap items-center gap-2 text-sm text-muted-foreground">
				<span data-testid="front-desk-persist"
					>Offline copy saved, but the browser may clear it if the phone runs low on space.</span
				>
				<Button size="sm" variant="outline" onclick={requestPersistence}>Keep it</Button>
			</div>
		{/if}
	</section>
{/if}
