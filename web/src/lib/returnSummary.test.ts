import { expect, it } from 'vitest';
import type { ChatEvent } from '../types';
import { summarizeReturn, visitCursor } from './returnSummary';

const event = (offset: number, kind: string, extra: Partial<ChatEvent> = {}): ChatEvent => ({
  offset, kind, index: 0, timestamp: String(offset), text: 'event', file: '', failed: false, ...extra,
});

it('counts distinct changed files and targets the precise failed command from before a visit', () => {
  const events = [
    event(0, 'user'), event(1, 'command', { tool_use_id: 'a' }), event(2, 'command', { tool_use_id: 'b' }),
    event(3, 'tool'), event(4, 'result', { tool_use_id: 'b', failed: true }),
    event(5, 'diff', { file: 'lib/a.rs' }), event(6, 'diff', { file: 'lib/b.rs' }), event(7, 'diff', { file: 'lib/a.rs' }),
  ];
  expect(summarizeReturn(events, visitCursor(events[3]), true)).toEqual({
    partial: false, files: 2, fileTarget: { block: '5:0', file: 'lib/a.rs' }, failures: 1, failureTarget: { block: '1:0', item: '2:0' },
  });
  expect(summarizeReturn(events.slice(3), visitCursor(events[0]), true).partial).toBe(true);
  expect(summarizeReturn(events, { ...visitCursor(events[3]), timestamp: 'rewritten' }, false).files).toBe(0);
});

it('identifies rewritten Antigravity offsets using provider step position', () => {
  const baseline = visitCursor(event(50, 'tool', { step_index: 20 }));
  const events = [event(75, 'tool', { step_index: 20, timestamp: '50' }), event(90, 'diff', { step_index: 21, file: 'x' })];
  expect(summarizeReturn(events, baseline, true)).toMatchObject({ files: 1, failures: 0, partial: false });
});

it('does not count a command the user stopped as a failure', () => {
  const events = [
    event(0, 'user'), event(1, 'command', { tool_use_id: 'a' }),
    event(2, 'result', { tool_use_id: 'a', failed: true, text: '' }), event(3, 'interrupted'),
  ];
  expect(summarizeReturn(events, visitCursor(events[0]), false).failures).toBe(0);
});
