// Minimal QR encoder: byte mode, ECC level M, versions 1–10 (up to 213 bytes),
// best of the eight masks by the standard penalty rules. Hand-written so the
// router bundle carries no QR dependency. Used for the hub welcome card and
// for the trusted-entry HTTPS link (add-installable-front-desk).

// Per version (index = version): [ecc words per block, [blocks, data words]...].
const BLOCKS: [number, ...[number, number][]][] = [
	[0],
	[10, [1, 16]],
	[16, [1, 28]],
	[26, [1, 44]],
	[18, [2, 32]],
	[24, [2, 43]],
	[16, [4, 27]],
	[18, [4, 31]],
	[22, [2, 38], [2, 39]],
	[22, [3, 36], [2, 37]],
	[26, [4, 43], [1, 44]]
];
const ALIGN: number[][] = [
	[],
	[],
	[6, 18],
	[6, 22],
	[6, 26],
	[6, 30],
	[6, 34],
	[6, 22, 38],
	[6, 24, 42],
	[6, 26, 46],
	[6, 28, 50]
];
const MAX_VERSION = 10;

const EXP: number[] = [];
const LOG: number[] = new Array(256).fill(0);
for (let i = 0, x = 1; i < 255; i++) {
	EXP.push(x);
	LOG[x] = i;
	x <<= 1;
	if (x & 0x100) x ^= 0x11d;
}
const mul = (a: number, b: number) => (a && b ? EXP[(LOG[a] + LOG[b]) % 255] : 0);

function rsEcc(data: number[], n: number): number[] {
	let gen = [1];
	for (let i = 0; i < n; i++) {
		const next = new Array(gen.length + 1).fill(0);
		for (let j = 0; j < gen.length; j++) {
			next[j] ^= gen[j];
			next[j + 1] ^= mul(gen[j], EXP[i]);
		}
		gen = next;
	}
	const rem: number[] = new Array(n).fill(0);
	for (const b of data) {
		const f = b ^ rem.shift()!;
		rem.push(0);
		for (let i = 0; i < n; i++) rem[i] ^= mul(gen[i + 1], f);
	}
	return rem;
}

function dataWords(version: number): number {
	const [, ...groups] = BLOCKS[version];
	return groups.reduce((sum, [count, words]) => sum + count * words, 0);
}

function capacity(version: number): number {
	const countBits = version < 10 ? 8 : 16;
	return Math.floor((dataWords(version) * 8 - 4 - countBits) / 8);
}

/** Encode, split into blocks, add ECC, interleave. */
function codewords(bytes: number[], version: number): number[] {
	const total = dataWords(version);
	const bits: number[] = [];
	const push = (v: number, n: number) => {
		for (let i = n - 1; i >= 0; i--) bits.push((v >>> i) & 1);
	};
	push(0b0100, 4);
	push(bytes.length, version < 10 ? 8 : 16);
	for (const b of bytes) push(b, 8);
	push(0, Math.min(4, total * 8 - bits.length));
	while (bits.length % 8) bits.push(0);
	const words: number[] = [];
	for (let i = 0; i < bits.length; i += 8) {
		words.push(bits.slice(i, i + 8).reduce((a, b) => (a << 1) | b, 0));
	}
	for (let pad = 0xec; words.length < total; pad ^= 0xec ^ 0x11) words.push(pad);

	const [eccLen, ...groups] = BLOCKS[version];
	const data: number[][] = [];
	let at = 0;
	for (const [count, len] of groups) {
		for (let i = 0; i < count; i++) {
			data.push(words.slice(at, at + len));
			at += len;
		}
	}
	const ecc = data.map((block) => rsEcc(block, eccLen));
	const out: number[] = [];
	const longest = Math.max(...data.map((b) => b.length));
	for (let i = 0; i < longest; i++) for (const b of data) if (i < b.length) out.push(b[i]);
	for (let i = 0; i < eccLen; i++) for (const b of ecc) out.push(b[i]);
	return out;
}

function bch(value: number, poly: number, polyBits: number): number {
	let rem = value << (polyBits - 1);
	for (let i = 31; i >= polyBits - 1; i--) if ((rem >>> i) & 1) rem ^= poly << (i - polyBits + 1);
	return rem;
}

const MASKS: ((x: number, y: number) => boolean)[] = [
	(x, y) => (x + y) % 2 === 0,
	(_x, y) => y % 2 === 0,
	(x) => x % 3 === 0,
	(x, y) => (x + y) % 3 === 0,
	(x, y) => (Math.floor(y / 2) + Math.floor(x / 3)) % 2 === 0,
	(x, y) => ((x * y) % 2) + ((x * y) % 3) === 0,
	(x, y) => (((x * y) % 2) + ((x * y) % 3)) % 2 === 0,
	(x, y) => (((x + y) % 2) + ((x * y) % 3)) % 2 === 0
];

function build(version: number, all: number[], mask: number): boolean[][] {
	const size = 17 + 4 * version;
	const m: boolean[][] = Array.from({ length: size }, () => new Array(size).fill(false));
	const fn: boolean[][] = Array.from({ length: size }, () => new Array(size).fill(false));
	const set = (x: number, y: number, dark: boolean) => {
		m[y][x] = dark;
		fn[y][x] = true;
	};

	for (let i = 0; i < size; i++) {
		set(6, i, i % 2 === 0);
		set(i, 6, i % 2 === 0);
	}
	for (const [cx, cy] of [
		[3, 3],
		[size - 4, 3],
		[3, size - 4]
	]) {
		for (let dy = -4; dy <= 4; dy++) {
			for (let dx = -4; dx <= 4; dx++) {
				const x = cx + dx;
				const y = cy + dy;
				if (x < 0 || y < 0 || x >= size || y >= size) continue;
				const d = Math.max(Math.abs(dx), Math.abs(dy));
				set(x, y, d !== 2 && d !== 4);
			}
		}
	}
	const align = ALIGN[version];
	for (const cy of align) {
		for (const cx of align) {
			// Skip the three corners occupied by finder patterns.
			if ((cx === 6 && cy === 6) || (cx === 6 && cy === size - 7) || (cx === size - 7 && cy === 6))
				continue;
			for (let dy = -2; dy <= 2; dy++) {
				for (let dx = -2; dx <= 2; dx++) {
					set(cx + dx, cy + dy, Math.max(Math.abs(dx), Math.abs(dy)) !== 1);
				}
			}
		}
	}

	// Format info: ECC M (00) and the mask.
	const fmtData = mask;
	const fmt = ((fmtData << 10) | bch(fmtData, 0x537, 11)) ^ 0x5412;
	const bit = (v: number, i: number) => ((v >>> i) & 1) !== 0;
	for (let i = 0; i <= 5; i++) set(8, i, bit(fmt, i));
	set(8, 7, bit(fmt, 6));
	set(8, 8, bit(fmt, 7));
	set(7, 8, bit(fmt, 8));
	for (let i = 9; i < 15; i++) set(14 - i, 8, bit(fmt, i));
	for (let i = 0; i < 8; i++) set(size - 1 - i, 8, bit(fmt, i));
	for (let i = 8; i < 15; i++) set(8, size - 15 + i, bit(fmt, i));
	set(8, size - 8, true);

	if (version >= 7) {
		const info = (version << 12) | bch(version, 0x1f25, 13);
		for (let i = 0; i < 18; i++) {
			const a = size - 11 + (i % 3);
			const b = Math.floor(i / 3);
			set(a, b, bit(info, i));
			set(b, a, bit(info, i));
		}
	}

	const masked = MASKS[mask];
	let k = 0;
	for (let right = size - 1; right >= 1; right -= 2) {
		if (right === 6) right = 5;
		for (let vert = 0; vert < size; vert++) {
			for (let j = 0; j < 2; j++) {
				const x = right - j;
				const upward = ((right + 1) & 2) === 0;
				const y = upward ? size - 1 - vert : vert;
				if (fn[y][x]) continue;
				const dark = k < all.length * 8 && ((all[k >>> 3] >>> (7 - (k & 7))) & 1) === 1;
				m[y][x] = dark !== masked(x, y);
				k++;
			}
		}
	}
	return m;
}

/** ISO 18004 penalty score (lower is easier to scan). */
function penalty(m: boolean[][]): number {
	const size = m.length;
	let score = 0;
	const line = (get: (i: number, j: number) => boolean) => {
		for (let i = 0; i < size; i++) {
			let run = 1;
			for (let j = 1; j <= size; j++) {
				if (j < size && get(i, j) === get(i, j - 1)) run++;
				else {
					if (run >= 5) score += run - 2;
					run = 1;
				}
			}
			for (let j = 0; j + 11 <= size; j++) {
				const s = Array.from({ length: 11 }, (_, t) => (get(i, j + t) ? '1' : '0')).join('');
				if (s === '10111010000' || s === '00001011101') score += 40;
			}
		}
	};
	line((i, j) => m[i][j]);
	line((i, j) => m[j][i]);
	let dark = 0;
	for (let y = 0; y < size; y++) {
		for (let x = 0; x < size; x++) {
			if (m[y][x]) dark++;
			if (
				x + 1 < size &&
				y + 1 < size &&
				m[y][x] === m[y][x + 1] &&
				m[y][x] === m[y + 1][x] &&
				m[y][x] === m[y + 1][x + 1]
			)
				score += 3;
		}
	}
	score += Math.floor(Math.abs((dark * 20) / (size * size) - 10)) * 10;
	return score;
}

export function qrMatrix(text: string): boolean[][] {
	const bytes = Array.from(new TextEncoder().encode(text));
	let version = 1;
	while (version <= MAX_VERSION && bytes.length > capacity(version)) version++;
	if (version > MAX_VERSION) throw new Error('qr payload too long');
	const all = codewords(bytes, version);
	let best: boolean[][] | undefined;
	let bestScore = Infinity;
	for (let mask = 0; mask < 8; mask++) {
		const m = build(version, all, mask);
		const s = penalty(m);
		if (s < bestScore) {
			best = m;
			bestScore = s;
		}
	}
	return best!;
}

export function qrSvgPath(text: string): { size: number; d: string } {
	const m = qrMatrix(text);
	let d = '';
	m.forEach((row, y) =>
		row.forEach((dark, x) => {
			if (dark) d += `M${x + 4} ${y + 4}h1v1h-1z`;
		})
	);
	return { size: m.length + 8, d };
}
