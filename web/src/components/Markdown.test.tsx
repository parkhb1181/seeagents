import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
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
