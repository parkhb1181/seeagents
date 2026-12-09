import { expect, test } from 'vitest';
import { liveTableTail } from './streamTable';

test('reveals a table once the column count matches, without flashing a partial separator', () => {
  const header = '| Model | Account |';
  for (const partial of [header.slice(0, 1), header, header + '\n| - |', header + '\n| - | :']) {
    expect(liveTableTail(partial, partial.length)).toBe('');
  }
  const table = header + '\n| - | :-: |';
  const full = table + '\n| Codex | first |';
  expect(liveTableTail(full, 5)).toBe(table);
  expect(liveTableTail(full, full.length)).toBe(full);
});
test('preserves prose, fenced examples and escaped separators', () => {
  const prose = 'run a | b\nand read its output';
  expect(liveTableTail(prose, prose.length)).toBeUndefined();
  expect(liveTableTail('Name | Account', 14)).toBe('');
  const code = '```md\n| A | B |\n| - | - |\n```';
  expect(liveTableTail(code, code.length)).toBeUndefined();
  const table = 'A \\| A | B\n--- | ---\n1 | 2';
  expect(liveTableTail(table, table.length)).toBe(table);
});
