import { describe, expect, it } from 'vitest';
import { findLinks } from './links';

describe('findLinks', () => {
  it('finds dev servers and web pages, in order, once each', () => {
    const text =
      'Started on http://localhost:5173/ and see https://vite.dev/guide/. Also localhost:5173 again, ' +
      'and the API at 127.0.0.1:8080/api/health. (Docs: https://react.dev/learn).';
    const links = findLinks(text, 10);
    expect(links.map((l) => l.url)).toEqual([
      'http://localhost:5173/',
      'https://vite.dev/guide/',
      'http://127.0.0.1:8080/api/health',
      'https://react.dev/learn',
    ]);
    expect(links[0]).toMatchObject({ label: 'localhost:5173', local: true });
    expect(links[1]).toMatchObject({ label: 'vite.dev/guide', local: false });
  });

  it('opens 0.0.0.0 as localhost and skips placeholders and other schemes', () => {
    const links = findLinks('Listening on 0.0.0.0:3000. See https://example.com/x, file:///etc/hosts, ftp://a.b');
    expect(links.map((l) => l.url)).toEqual(['http://localhost:3000/']);
  });

  it('keeps at most max links', () => {
    const text = Array.from({ length: 9 }, (_, i) => `https://site${i}.dev`).join(' ');
    expect(findLinks(text, 4)).toHaveLength(4);
  });
});

it('keeps IPv6 hosts and balanced parentheses in an address', async () => {
  const { findLinks: find } = await import('./links');
  expect(find('open http://[::1]:5173/ now')[0]).toMatchObject({ url: 'http://[::1]:5173/', local: true });
  expect(find('see https://host.dev/wiki/Item_(A).')[0].url).toBe('https://host.dev/wiki/Item_(A)');
  expect(find('(see https://host.dev/z), then [x](https://host.dev/y)').map(l => l.url)).toEqual(['https://host.dev/z', 'https://host.dev/y']);
});
