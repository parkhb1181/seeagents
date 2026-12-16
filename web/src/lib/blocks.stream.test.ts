import { expect, it } from 'vitest';
import { streamBlocks, type StreamBlocks } from './blocks';
import { splitStable } from './live';

it('matches a full parse through partial lines, fenced blocks, and rewritten replies', () => {
  let previous: StreamBlocks | undefined;
  for (const reply of ['intro\n\n~~~ts\nline\n\n~~~\n\nafter\n\n', '  \n\n````\n\n```\n\n````\n\nend']) {
    for (let n = 1; n <= reply.length; n++) {
      const text = reply.slice(0, n);
      previous = streamBlocks(text, previous);
      expect({ done: previous.done, tail: text.slice(previous.chunkStart) }).toEqual(splitStable(text));
    }
  }
});

it('reuses finished chunks across reveal frames and resets when the visible text shrinks', () => {
  const reply = 'intro\n\n```\n' + 'x\n\n'.repeat(600) + '```\n\nend';
  const first = streamBlocks(reply, undefined, 30);
  const second = streamBlocks(reply, first, 600);
  expect(second.done).toBe(first.done);
  expect(second.lineStart).toBeGreaterThan(first.lineStart);
  for (const n of [3, 100, reply.length]) {
    const frame = streamBlocks(reply, second, n);
    expect({ done: frame.done, tail: reply.slice(frame.chunkStart, n) }).toEqual(splitStable(reply.slice(0, n)));
  }
});

it('closes a heading line as its own chunk, even without a blank line after it', () => {
  const reply = '## 제목\n본문 한 줄\n### 소제목\n- 항목\n\n끝';
  let previous: StreamBlocks | undefined;
  for (let n = 1; n <= reply.length; n++) {
    const text = reply.slice(0, n);
    previous = streamBlocks(text, previous);
    expect({ done: previous.done, tail: text.slice(previous.chunkStart) }).toEqual(splitStable(text));
  }
  expect(previous!.done).toEqual(['## 제목', '본문 한 줄', '### 소제목', '- 항목']);
  expect(streamBlocks('```\n# not a heading\n').done).toEqual([]);
  expect(streamBlocks('#hashtag\n').done).toEqual([]);
});
