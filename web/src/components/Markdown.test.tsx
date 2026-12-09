import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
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
