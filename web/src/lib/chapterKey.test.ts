import { expect, it } from 'vitest';
import type { Block } from './blocks';
import { bookmarkedBlock, chapterKey } from './chapterKey';

const say = (key: string, step_index?: number): Block => ({ kind: 'say', key, text: 'x', step_index });

it('finds a bookmarked message again after its log was rewritten', () => {
  const saved = chapterKey(say('100:0', 7));
  expect(bookmarkedBlock(saved, [say('40:0', 6), say('180:1', 7), say('180:0', 7)])).toBe('180:0');
  expect(bookmarkedBlock(saved, [])).toBe('100:0');
});

it('keeps bookmarks by place where there are no steps, and those saved before', () => {
  expect(chapterKey(say('5:1'))).toBe('5:1');
  expect(bookmarkedBlock('5:1', [say('5:1', 3)])).toBe('5:1');
});
