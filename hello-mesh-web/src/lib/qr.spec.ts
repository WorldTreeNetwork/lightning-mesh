import { describe, expect, it } from 'vitest';
import { qrMatrix, qrSvgPath } from './qr';

// Decoding was checked against Apple Vision for versions 1, 2, 5, 7 and 10
// (add-installable-front-desk). These tests pin the structure.
describe('qr', () => {
	it.each([
		[1, 21],
		[14, 21],
		[15, 25],
		[67, 37],
		[106, 41],
		[107, 45],
		[213, 57]
	])('%i bytes fit a %i-module symbol', (len, size) => {
		const m = qrMatrix('x'.repeat(len));
		expect(m.length).toBe(size);
		// Three finder patterns.
		for (const [x, y] of [
			[3, 3],
			[size - 4, 3],
			[3, size - 4]
		]) {
			expect(m[y][x]).toBe(true);
			expect(m[y - 2][x]).toBe(false);
		}
		// Timing pattern alternates.
		expect(m[6].slice(8, size - 8)).toEqual(
			Array.from({ length: size - 16 }, (_, i) => i % 2 === 0)
		);
	});

	it('refuses payloads past version 10', () => {
		expect(() => qrMatrix('x'.repeat(214))).toThrow('qr payload too long');
	});

	it('is deterministic and adds a 4-module quiet zone', () => {
		const url = 'https://n-abcdefghijklmnop.q7xk2mfjz3n4vb6a.mesh.worldtree.network/';
		expect(qrSvgPath(url)).toEqual(qrSvgPath(url));
		expect(qrSvgPath(url).size).toBe(37 + 8);
	});
});
