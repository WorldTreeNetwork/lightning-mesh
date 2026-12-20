<script lang="ts">
	import './layout.css';
	import favicon from '$lib/assets/favicon.svg';
	import { startFrontDesk } from '$lib/front-desk/store.svelte';

	let { children } = $props();

	// Service worker on secure origins only; install and persistence state.
	$effect(startFrontDesk);
</script>

<svelte:head><link rel="icon" href={favicon} /></svelte:head>
{@render children()}
