import { blake3 } from '@noble/hashes/blake3.js';

const BASE32_ALPHABET = 'abcdefghijklmnopqrstuvwxyz234567';
const HTTPS_LABEL_BYTES = 10;
const HOUSE_PREFIX_BYTES = 5;
const KEY_BYTES = 32;
const encoder = new TextEncoder();

/** Which role the owning key plays. The role is part of the hash input. */
export type HttpsLabelKind = 'node' | 'app';

/** BLAKE3 key-derivation contexts. Mirrors mjolnir_mesh::https_label. */
const LABEL_CONTEXT: Record<HttpsLabelKind, Uint8Array> = {
	node: encoder.encode('mjolnir/https/label/v1/node'),
	app: encoder.encode('mjolnir/https/label/v1/app')
};

/** Same input as the house ULA /48 (mjolnir_app_tun::HOUSE_ULA_DOMAIN). */
const HOUSE_ULA_DOMAIN = encoder.encode('mjolnir/house/ula/v1');

function base32LowerNoPad(bytes: Uint8Array): string {
	let label = '';
	let accumulator = 0;
	let bits = 0;

	for (const byte of bytes) {
		accumulator = (accumulator << 8) | byte;
		bits += 8;

		while (bits >= 5) {
			bits -= 5;
			label += BASE32_ALPHABET[(accumulator >>> bits) & 0x1f];
			accumulator &= bits === 0 ? 0 : (1 << bits) - 1;
		}
	}

	return label;
}

function require32(bytes: Uint8Array, what: string): void {
	if (bytes.length !== KEY_BYTES) throw new Error(`${what} must be ${KEY_BYTES} bytes`);
}

/**
 * The 16-character HTTPS DNS label of an Ed25519 public key in one role:
 * base32 of the first 80 bits of BLAKE3 derive-key over the raw key. The
 * same key gives a different label as a node key than as an app key.
 */
export function httpsLabel(kind: HttpsLabelKind, ownerPublicKey: Uint8Array): string {
	require32(ownerPublicKey, 'owner public key');
	const digest = blake3(ownerPublicKey, { context: LABEL_CONTEXT[kind] });
	return base32LowerNoPad(digest.subarray(0, HTTPS_LABEL_BYTES));
}

/**
 * The 8-character mesh label of a house: base32 of the 40 bits that follow
 * `fd` in the house ULA /48, so the label and the prefix name the same house.
 */
export function meshLabel(guildId: Uint8Array): string {
	require32(guildId, 'guild id');
	const input = new Uint8Array(HOUSE_ULA_DOMAIN.length + guildId.length);
	input.set(HOUSE_ULA_DOMAIN);
	input.set(guildId, HOUSE_ULA_DOMAIN.length);
	return base32LowerNoPad(blake3(input).subarray(0, HOUSE_PREFIX_BYTES));
}
