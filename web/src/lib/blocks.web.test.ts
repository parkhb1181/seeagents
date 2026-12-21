import { describe, expect, it } from 'vitest';
import type { ChatEvent } from '../types';
import { buildBlocks, buildBlocksIncremental, mergeEvents, sameBlock } from './blocks';

const event = (offset: number, kind: ChatEvent['kind'], text: string, tool_use_id?: string, failed = false): ChatEvent =>
  ({ offset, index: 0, kind, text, file: '', timestamp: '', tool_use_id, failed });
const web = (offset: number, id: string | undefined, kind: 'search' | 'fetch', text: string, status: 'running' | 'done' | 'failed' = 'running'): ChatEvent =>
  ({ ...event(offset, 'tool', text, id, status === 'failed'), web: { kind, status } });

describe('web activity blocks', () => {
  it('folds consecutive calls and their lifecycle snapshots into one group, keyed by the first call', () => {
    const events = [
      web(1, 'search-1', 'search', ''),
      web(2, 'search-1', 'search', 'React docs'),
      web(3, 'page-1', 'fetch', 'https://example.com/react'),
      web(4, 'search-1', 'search', 'React docs', 'done'),
      event(5, 'result', '', 'page-1'),
      web(6, 'search-1', 'search', '', 'running'),
      web(7, 'search-2', 'search', 'React docs', 'done'),
    ];
    expect(buildBlocks(events)).toEqual([{
      kind: 'web', key: '1:0', items: [
        { key: '1:0', kind: 'search', text: 'React docs', status: 'done' },
        { key: '3:0', kind: 'fetch', text: 'https://example.com/react', status: 'done' },
        { key: '7:0', kind: 'search', text: 'React docs', status: 'done' },
      ],
    }]);
  });

  it('updates a late page action and matches parallel results without absorbing non-web tools', () => {
    const blocks = buildBlocks([
      web(1, 'page', 'search', ''),
      web(2, 'search', 'search', 'docs'),
      event(3, 'command', 'ls', 'cmd'),
      event(4, 'result', 'command output', 'cmd'),
      web(5, 'page', 'fetch', 'https://example.com', 'done'),
      event(6, 'result', 'search error', 'search', true),
      web(7, 'page', 'search', ''),
      event(8, 'result', 'search error', 'search', true),
      web(9, 'next', 'search', 'another query'),
    ]);
    expect(blocks).toEqual([
      { kind: 'web', key: '1:0', items: [
        { key: '1:0', kind: 'fetch', text: 'https://example.com', status: 'done' },
        { key: '2:0', kind: 'search', text: 'docs', status: 'failed' },
      ] },
      { kind: 'commands', key: '3:0', items: [{ key: '3:0', cmd: 'ls', result: 'command output', failed: false }] },
      { kind: 'web', key: '9:0', items: [{ key: '9:0', kind: 'search', text: 'another query', status: 'running' }] },
    ]);
  });

  it('does not merge distinct idless calls just because the query is the same', () => {
    const blocks = buildBlocks([web(1, undefined, 'search', 'docs'), web(2, undefined, 'search', 'docs')]);
    expect(blocks[0]).toMatchObject({ kind: 'web', items: [{ key: '1:0' }, { key: '2:0' }] });
  });

  it('closes consecutive groups at visible messages, ordinary tools and file changes', () => {
    const blocks = buildBlocks([
      event(0, 'user', 'Find docs'),
      web(1, 'a', 'search', 'docs'),
      event(2, 'assistant', 'I found a lead'),
      web(3, 'b', 'fetch', 'https://example.com'),
      event(4, 'tool', 'read_file'),
      web(5, 'c', 'search', 'more docs'),
      { ...event(6, 'diff', '+hello'), file: 'file.txt' },
      web(7, 'd', 'search', 'last query'),
      event(8, 'user', 'Another question'),
    ]);
    expect(blocks.map(block => block.kind)).toEqual(['user', 'web', 'say', 'web', 'tool', 'web', 'files', 'web', 'user']);
    expect(blocks.filter(block => block.kind === 'web').flatMap(block => block.items.map(item => item.status))).toEqual(['done', 'done', 'done', 'done']);
  });

  it('rebuilds a web group on subsequent polls even across assistant commentary', () => {
    const events = [
      event(1, 'user', 'Previous turn'), event(2, 'assistant', 'Previous answer'),
      event(3, 'user', 'Find docs'), web(4, 'call', 'search', 'docs'), event(5, 'assistant', 'Checking…'),
    ];
    const blocks = buildBlocks(events);
    const next = mergeEvents(events, [event(6, 'result', 'network error', 'call', true), web(7, 'new', 'fetch', 'https://example.com')]);
    const updated = buildBlocksIncremental({ events, blocks }, next);
    expect(updated).toEqual(buildBlocks(next));
    expect(updated[0]).toBe(blocks[0]);
    expect(updated[1]).toBe(blocks[1]);
    expect(updated[3]).toMatchObject({ kind: 'web', items: [{ status: 'failed' }] });
    expect(sameBlock(updated[3], blocks[3])).toBe(false);
    expect(sameBlock(updated[3], buildBlocks(next)[3])).toBe(true);
  });

  it('updates the same block when a polled snapshot changes at an existing offset', () => {
    const events = [web(1, 'a', 'search', 'docs')];
    const blocks = buildBlocks(events);
    const next = mergeEvents(events, [web(1, 'a', 'search', 'docs', 'done')]);
    const updated = buildBlocksIncremental({ events, blocks }, next);
    expect(updated[0].key).toBe(blocks[0].key);
    expect(sameBlock(updated[0], blocks[0])).toBe(false);
    expect(updated[0]).toMatchObject({ kind: 'web', items: [{ status: 'done' }] });
  });

  it('merges older pages containing the original call without adding a second row', () => {
    const newest = [web(3, 'a', 'search', 'docs', 'done')];
    const events = mergeEvents([web(1, 'a', 'search', ''), web(2, 'a', 'search', 'docs')], newest);
    expect(buildBlocksIncremental({ events: newest, blocks: buildBlocks(newest) }, events)).toEqual([{
      kind: 'web', key: '1:0', items: [{ key: '1:0', kind: 'search', text: 'docs', status: 'done' }],
    }]);
  });

  it('keeps distinct batched actions of the same wrapper and completes all with its result', () => {
    const part = (offset: number, index: number, kind: 'search' | 'fetch', text: string): ChatEvent =>
      ({ ...web(offset, 'batch', kind, text), web: { kind, status: 'running', part: index } });
    const events = [
      part(1, 0, 'search', 'docs'),
      part(2, 1, 'search', 'other docs'),
      part(3, 2, 'fetch', 'https://example.com'),
      part(4, 0, 'search', 'docs'),
      event(5, 'command', 'pwd', 'batch'),
      event(6, 'result', 'wrapper result', 'batch'),
    ];
    expect(buildBlocks(events)).toEqual([
      { kind: 'web', key: '1:0', items: [
        { key: '1:0', kind: 'search', text: 'docs', status: 'done' },
        { key: '2:0', kind: 'search', text: 'other docs', status: 'done' },
        { key: '3:0', kind: 'fetch', text: 'https://example.com', status: 'done' },
      ] },
      { kind: 'commands', key: '5:0', items: [{ key: '5:0', cmd: 'pwd', result: 'wrapper result', failed: false }] },
    ]);
  });

  it('handles completion after a queued user prompt without repeating the call', () => {
    const events = [
      event(1, 'user', 'Find docs'), web(2, 'a', 'search', 'docs'),
      event(3, 'user', 'Also check this'),
    ];
    const blocks = buildBlocks(events);
    const next = [...events, web(4, 'a', 'search', 'docs', 'failed')];
    const updated = buildBlocksIncremental({ events, blocks }, next);
    expect(updated).toEqual(buildBlocks(next));
    expect(updated.map(b => b.kind)).toEqual(['user', 'web', 'user']);
    expect(updated[1]).toMatchObject({ kind: 'web', items: [{ status: 'failed' }] });
  });

  it('does not mark a whole agy web batch done on a GENERIC result step', () => {
    const events = [
      { ...web(1, 'agy:1:0', 'search', 'source'), step_index: 1 },
      { ...web(1, 'agy:1:1', 'fetch', 'https://example.com'), index: 1, step_index: 1 },
      { ...event(2, 'result', 'other tool result'), step_index: 2 },
    ];
    expect(buildBlocks(events)[0]).toMatchObject({ kind: 'web', items: [
      { status: 'running' }, { status: 'running' },
    ] });
  });

  it('keeps a parallel call running through commentary and settles idless agy results at the next planner step', () => {
    const events = [
      web(1, 'a', 'search', 'docs'),
      event(2, 'assistant', 'Checking another source'),
      { ...web(3, 'agy:1:0', 'search', 'source'), step_index: 1 },
      { ...web(4, 'agy:1:1', 'fetch', 'https://example.com'), step_index: 1 },
      { ...web(5, 'agy:2:0', 'search', 'new query'), step_index: 2 },
    ];
    const blocks = buildBlocks(events);
    expect(blocks[0]).toMatchObject({ kind: 'web', items: [{ status: 'running' }] });
    expect(blocks[2]).toMatchObject({ kind: 'web', items: [
      { status: 'done' }, { status: 'done' }, { status: 'running' },
    ] });
  });
});

describe('stopped commands', () => {
  it('marks calls cut off by a stop as stopped, not failed, and keeps real failures', () => {
    const blocks = buildBlocks([
      event(1, 'command', 'sleep 99', 'a'),
      event(2, 'command', 'ls', 'b'),
      event(3, 'command', 'false', 'c'),
      event(4, 'result', '', 'a', true),
      event(5, 'result', 'boom', 'c', true),
      event(6, 'interrupted', ''),
    ]);
    const items = blocks.flatMap(b => b.kind === 'commands' ? b.items : []);
    expect(items.map(i => [i.cmd, Boolean(i.stopped), i.failed])).toEqual([
      ['sleep 99', true, false],
      ['ls', true, false],
      ['false', false, true],
    ]);
    expect(blocks.at(-1)?.kind).toBe('interrupted');
  });
});

it('joins a command to its result when the agent commented in between, also incrementally', () => {
  const start = [event(1, 'user', 'go'), event(2, 'command', 'npm test', 'a'), event(3, 'assistant', 'Running the tests.')];
  const all = [...start, event(4, 'result', 'passed', 'a')];
  const blocks = buildBlocks(all);
  expect(blocks.find(b => b.kind === 'commands')).toMatchObject({ items: [{ cmd: 'npm test', result: 'passed', failed: false }] });
  expect(buildBlocksIncremental({ events: start, blocks: buildBlocks(start) }, all)).toEqual(blocks);
  const stopped = [...start, event(4, 'interrupted', '')];
  expect(buildBlocksIncremental({ events: start, blocks: buildBlocks(start) }, stopped)).toEqual(buildBlocks(stopped));
});

it('counts changed lines that begin with ++ or --, but not file headers', async () => {
  const { diffCounts } = await import('./blocks');
  expect(diffCounts('+++i;\n---i;')).toEqual({ added: 1, removed: 1 });
  expect(diffCounts('--- a/x.ts\n+++ b/x.ts\n@@ -1 +1 @@\n-a\n+b')).toEqual({ added: 1, removed: 1 });
});
