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

it('ends an address where the sentence around it goes on', () => {
  const urls = (text: string) => findLinks(text, 10).map(l => l.url);
  for (const text of ['**http://localhost:3000**', '**http://localhost:3000**에서', 'http://localhost:3000에서 확인', '__http://localhost:3000__', '~~http://localhost:3000~~를',
    'http://localhost:3000。', 'http://localhost:3000、次に', '（http://localhost:3000）', 'http://localhost:3000で開く', '**http://localhost:3000/**에서', '打开http://localhost:3000查看']) {
    expect(urls(text), text).toEqual(['http://localhost:3000/']);
  }
  expect(urls('https://github.com/o/r/pull/12를 보세요')).toEqual(['https://github.com/o/r/pull/12']);
  expect(urls('https://react.dev에서 localhost:5173/guide를')).toEqual(['https://react.dev/', 'http://localhost:5173/guide']);
  expect(urls('https://host.dev/wiki/Item_(A)에서')).toEqual(['https://host.dev/wiki/Item_(A)']);
  expect(urls('https://host.dev/?tab=usage에서')).toEqual(['https://host.dev/?tab=usage']);
  expect(urls('`http://localhost:3000`에서')).toEqual(['http://localhost:3000/']);
});

it('keeps letters of any language that belong to an address', () => {
  for (const url of ['https://ko.host.dev/wiki/한국어', 'https://host.dev/wiki/한국어/문법', 'https://host.dev/wiki/한국어_2판', 'https://host.dev/s?q=한국어&n=1', 'https://host.dev/s?q=react한글',
    'https://host.dev/wiki/서울_(도시)', 'https://host.dev/2024년/보고서', 'https://host.dev/docs#2단계-설치', 'https://test한국.kr/a', 'https://host.dev/東京（駅）']) {
    expect(findLinks(`참고: ${url}`).map(l => l.url), url).toEqual([new URL(url).toString()]);
  }
  expect(findLinks('http://를 붙이세요. https:// 와 http://**에서')).toEqual([]);
});
