import { expect, it } from 'vitest';
import { csvText } from './UsageView';

it('keeps formula-looking model and project names as text', () => {
  for (const name of ['=1+1', '  +1', '-1', '@project', '\tname', '\rname']) {
    expect(csvText(name)).toContain("'" + name);
  }
});

it('preserves plain text and escapes CSV delimiters, quotes and line breaks', () => {
  expect(csvText('my-project')).toBe('my-project');
  expect(csvText('a,"b"\rc')).toBe('"a,""b""\rc"');
});
