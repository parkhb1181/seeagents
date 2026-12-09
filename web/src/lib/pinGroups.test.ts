import { expect, test } from 'vitest';
import type { BoardSession } from '../types';
import { groupPins } from './pinGroups';

test('keeps legacy pins and pins from deleted groups visible and preserves order inside a group', () => {
  const rows = ['old', 'first', 'orphan', 'second'].map(id => ({ provider: 'codex', id }) as BoardSession);
  const groups = { a: { name: 'Work', collapsed: true }, b: { name: 'Home' }, gone: null };
  const result = groupPins(rows, {
    'codex:first': { pinGroup: 'a' }, 'codex:second': { pinGroup: 'a' }, 'codex:orphan': { pinGroup: 'gone' },
  }, groups);
  expect(result.namedGroups.map(g => g.name)).toEqual(['Home', 'Work']);
  expect(result.byPinGroup.get('')).toEqual([rows[0], rows[2]]);
  expect(result.siblings.get('codex:first')).toEqual([rows[1], rows[3]]);
});
