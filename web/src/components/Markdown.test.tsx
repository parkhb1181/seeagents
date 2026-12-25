import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { ADDRESSES } from '../lib/links.test';
import { liveTableTail } from '../lib/streamTable';
import { Markdown } from './Markdown';

describe('markdown links', () => {
  it('opens web links, but shows relative ones as text instead of this app origin', () => {
    const html = renderToStaticMarkup(<Markdown text={'[site](https://example.com) [mail](mailto:a@b.c) [file](src/main.rs) [part](#usage)'} />);
    expect(html).toContain('href="https://example.com"');
    expect(html).toContain('href="mailto:a@b.c"');
    expect(html).not.toContain('href="src/main.rs"');
    expect(html).not.toContain('href="#usage"');
    expect(html).toContain('title="src/main.rs"');
  });

  it.each(ADDRESSES)('leads to the same addresses as the buttons: %j', (text, ...urls) => {
    const html = renderToStaticMarkup(<Markdown text={text} />);
    const links = [...html.matchAll(/<a href="([^"]*)"/g)].map(m => new URL(m[1].replaceAll('&amp;', '&')).toString());
    expect(links).toEqual(urls.map(url => new URL(url).toString()));
  });

  it('shows text as bold up to the mark behind its address', () => {
    const html = (text: string) => renderToStaticMarkup(<Markdown text={text} />);
    const link = '<a href="https://host.dev/12" target="_blank" rel="noreferrer noopener">https://host.dev/12</a>';
    expect(html('새 **PR: https://host.dev/12**입니다')).toContain(`<p>새 <strong>PR: ${link}</strong>입니다</p>`);
    expect(html('**PR `a` https://host.dev/12**입니다')).toMatch(/<p><strong>PR <code.*<\/a><\/strong>입니다<\/p>/);
  });

  it('ends an address in the text where the sentence goes on', () => {
    const html = (text: string) => renderToStaticMarkup(<Markdown text={text} />);
    const link = (url: string) => ['href="' + url + '"', '>' + url + '</a>'];
    const cases: [string, string, string][] = [
      ['http://localhost:3000에서 확인하세요', 'http://localhost:3000', '</a>에서 확인하세요'],
      ['https://github.com/o/r/pull/12를 보세요', 'https://github.com/o/r/pull/12', '</a>를 보세요'],
      ['**http://localhost:3000**', 'http://localhost:3000', '</a></strong>'],
      ['**http://localhost:3000**에서 확인', 'http://localhost:3000', '</a></strong>에서 확인'],
      ['https://host.dev/a。次', 'https://host.dev/a', '</a>。次'],
    ];
    for (const [text, url, rest] of cases) for (const part of [...link(url), rest]) expect(html(text), text).toContain(part);
    expect(html('www.host.dev에서')).toContain('href="http://www.host.dev"');
    expect(html('https://host.dev/wiki/한국어 참고')).toContain('>https://host.dev/wiki/한국어</a>');
    expect(html('https://host.dev/wiki/C언어 참고')).toContain('>https://host.dev/wiki/C언어</a>');
    for (const rest of ['', '.', '에서', ' 참고']) expect(html(`폴더 https://host.dev/src/__tests__${rest}`), rest).toContain('>https://host.dev/src/__tests__</a>' + rest);
    // Written as a link, or as code: left as it is.
    expect(html('[https://host.dev/a를](https://host.dev/a를)')).toContain('>https://host.dev/a를</a>');
    expect(html('<https://host.dev/a를>')).toContain('>https://host.dev/a를</a>');
    expect(html('`http://localhost:3000에서`')).not.toContain('<a');
  });
});

it('renders each streamed table frame without exposing Markdown delimiters', () => {
  const head = '| 모델 | 계정 |';
  const src = head + '\n| --- | --- |\n| Codex | 기본 |';
  for (let end = 1; end <= src.length; end++) {
    const frame = liveTableTail(src.slice(0, end), end);
    const html = renderToStaticMarkup(<Markdown text={frame ?? ''} />);
    expect(html).not.toContain('|');
    if (end <= head.length) expect(html).not.toContain('<table>');
    if (end >= src.indexOf('\n| Codex')) expect(html).toContain('<th>모델</th>');
    if (end === src.length) expect(html).toContain('<td>기본</td>');
  }
});
