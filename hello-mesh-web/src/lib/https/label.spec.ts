import { describe, expect, it } from 'vitest';
import { hexToBytes } from '../identity/hex';
import fixtures from './fixtures/labels.json';
import meshFixtures from './fixtures/mesh-labels.json';
import { httpsLabel, meshLabel, type HttpsLabelKind } from './label';

const HTTPS_LABEL = /^[a-z2-7]{16}$/;
const MESH_LABEL = /^[a-z2-7]{8}$/;

describe('httpsLabel', () => {
	it('matches the shared Rust and TypeScript vectors', () => {
		for (const fixture of fixtures) {
			const label = httpsLabel(
				fixture.kind as HttpsLabelKind,
				hexToBytes(fixture.owner_pubkey_hex)
			);
			expect(label, fixture.name).toBe(fixture.label);
			expect(label, fixture.name).toMatch(HTTPS_LABEL);
		}
	});

	it('gives one key a different label as a node key than as an app key', () => {
		for (const fixture of fixtures) {
			const key = hexToBytes(fixture.owner_pubkey_hex);
			expect(httpsLabel('node', key), fixture.name).not.toBe(httpsLabel('app', key));
		}
	});

	it('refuses anything that is not a 32-byte key', () => {
		expect(() => httpsLabel('node', new Uint8Array(0))).toThrow();
		expect(() => httpsLabel('app', new Uint8Array(31))).toThrow();
	});
});

describe('meshLabel', () => {
	it('matches the shared vectors and the house prefix bytes', () => {
		for (const fixture of meshFixtures) {
			const label = meshLabel(hexToBytes(fixture.guild_id_hex));
			expect(label, fixture.name).toBe(fixture.label);
			expect(label, fixture.name).toMatch(MESH_LABEL);
		}
	});

	it('refuses anything that is not a 32-byte guild id', () => {
		expect(() => meshLabel(new Uint8Array(16))).toThrow();
	});
});
