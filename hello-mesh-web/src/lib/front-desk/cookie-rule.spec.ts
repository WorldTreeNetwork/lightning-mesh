// Permanent cookie rule (add-installable-front-desk, spec installable-front-desk):
// on HTTPS origins the app sets no cookies, or only `__Host-` prefixed ones.
// The same bundle and server answer every origin, so the rule is enforced
// everywhere. This scans client source and mjolnir-hello; the smoke test also
// asserts the browser holds no cookie after loading the shipped bundle.
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative, resolve } from 'node:path';
import { describe, expect, it } from 'vitest';

const web = resolve(import.meta.dirname, '../../..');
const hello = resolve(web, '../crates/mjolnir-hello/src');

function walk(dir: string, exts: string[]): string[] {
	return readdirSync(dir).flatMap((entry) => {
		const path = join(dir, entry);
		if (statSync(path).isDirectory()) return walk(path, exts);
		return exts.some((ext) => path.endsWith(ext)) ? [path] : [];
	});
}

/** Cookie names a line sets, or `*` when the name is not a literal. */
function cookieWrites(source: string): string[] {
	const names: string[] = [];
	for (const m of source.matchAll(/document\s*\.\s*cookie\s*=\s*(.{0,80})/g)) {
		names.push(/^[`'"]\s*([^=`'"\s;]+)\s*=/.exec(m[1])?.[1] ?? '*');
	}
	for (const m of source.matchAll(/cookieStore\s*\.\s*set\s*\(\s*(.{0,80})/g)) {
		names.push(/^(?:\{\s*name\s*:\s*)?[`'"]([^`'"]+)[`'"]/.exec(m[1])?.[1] ?? '*');
	}
	for (const m of source.matchAll(/set-cookie["'`]?\s*[,:]?\s*(.{0,80})/gi)) {
		names.push(/^[^A-Za-z_]*(?:&?b?["'`])?\s*([^=`'"\s;]+)\s*=/.exec(m[1])?.[1] ?? '*');
	}
	return names;
}

const allowed = (name: string) => name.startsWith('__Host-');

describe('cookie rule', () => {
	it('detects cookie writes and their names', () => {
		expect(cookieWrites('document.cookie = "session=abc; Secure"')).toEqual(['session']);
		expect(cookieWrites('document.cookie = `__Host-a=1; Path=/; Secure`')).toEqual(['__Host-a']);
		expect(cookieWrites('document.cookie = value')).toEqual(['*']);
		expect(cookieWrites("cookieStore.set('theme', 'dark')")).toEqual(['theme']);
		expect(cookieWrites('Header::from_bytes(&b"Set-Cookie"[..], &b"sid=1"[..])')).toEqual(['sid']);
		expect(cookieWrites('"Set-Cookie", "__Host-x=1; Secure; Path=/"')).toEqual(['__Host-x']);
		expect(cookieWrites('const x = document.cookie;')).toEqual([]);
	});

	it('client code and mjolnir-hello set no cookie except __Host-', () => {
		const files = [
			...walk(join(web, 'src'), ['.ts', '.js', '.svelte']).filter(
				(f) => !f.endsWith('cookie-rule.spec.ts')
			),
			...walk(hello, ['.rs'])
		];
		expect(files.length).toBeGreaterThan(10);
		const offenders = files.flatMap((file) =>
			cookieWrites(readFileSync(file, 'utf8'))
				.filter((name) => !allowed(name))
				.map((name) => `${relative(web, file)}: ${name}`)
		);
		expect(offenders).toEqual([]);
	});
});
