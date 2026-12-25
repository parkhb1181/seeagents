import { describe, expect, it } from 'vitest';
import { buildBlocks, buildBlocksIncremental, earlierCursor, fillEventGap, mergeEvents, sameBlock, splitRedacted } from './blocks';
import { fmtPercent, maskEmail, pickWindows, quotaLevel } from './format';
import { deepMerge, nextDelay } from './poll';
import {
  allSessions,
  byUrgency,
  countStatuses,
  expressionFor,
  folderOf,
  groupOf,
  groupSessions,
  nextNeeds,
  orderSubagents,
  sessionKey,
  groupByProject,
  isUnseen,
  providerOfModel,
  tallySubagents,
} from './status';
import type { AgentStatus, BoardSession, BoardSnapshot, ChatEvent, QuotaWindow, SubagentSummary } from '../types';

function session(id: string, status: AgentStatus, extra: Partial<BoardSession> = {}): BoardSession {
  return {
    id,
    provider: 'claude',
    title: `title ${id}`,
    project: `proj-${id}`,
    cwd: `/demo/${id}`,
    status,
    updated_at: '2026-01-01T00:00:00Z',
    subagents: [],
    ...extra,
  } as BoardSession;
}

const sub = (agent_id: string, parent: string | null = null): SubagentSummary =>
  ({ agent_id, parent_agent_id: parent, status: 'running' }) as SubagentSummary;

let offset = 0;
const ev = (kind: string, text: string, file = '', failed = false): ChatEvent => ({
  offset: (offset += 10),
  index: 0,
  kind,
  text,
  file,
  failed,
  timestamp: '',
});

describe('status grouping', () => {
  it('maps the five statuses onto the four sidebar groups', () => {
    expect(groupOf('needs')).toBe('needs');
    expect(groupOf('running')).toBe('running');
    expect(groupOf('failed')).toBe('attention');
    expect(groupOf('stopped')).toBe('attention');
    expect(groupOf('done')).toBe('done');
  });

  it('orders groups Needs input → Running → Needs attention → Done and drops empty ones', () => {
    const groups = groupSessions([
      session('d', 'done'),
      session('s', 'stopped'),
      session('r', 'running'),
      session('f', 'failed'),
      session('n', 'needs'),
    ]);
    expect(groups.map((g) => g.id)).toEqual(['needs', 'running', 'attention', 'done']);
    expect(groupSessions([session('r', 'running')]).map((g) => g.id)).toEqual(['running']);
    expect(groupSessions([])).toEqual([]);
  });

  it('merges failed and stopped into one group, failures first', () => {
    const [attention] = groupSessions([
      session('s1', 'stopped', { updated_at: '2026-01-03T00:00:00Z' }),
      session('f1', 'failed', { updated_at: '2026-01-01T00:00:00Z' }),
      session('f2', 'failed', { updated_at: '2026-01-02T00:00:00Z' }),
    ]);
    expect(attention.id).toBe('attention');
    expect(attention.sessions.map((s) => s.id)).toEqual(['f2', 'f1', 's1']);
  });

  it('sorts each group by most recent activity', () => {
    const [running] = groupSessions([
      session('old', 'running', { updated_at: '2026-01-01T00:00:00Z' }),
      session('new', 'running', { updated_at: '2026-01-02T00:00:00Z' }),
    ]);
    expect(running.sessions.map((s) => s.id)).toEqual(['new', 'old']);
  });

  it('filters by title, folder or path, case-insensitively', () => {
    const list = [session('a', 'running', { title: 'Fix Tests' }), session('b', 'needs', { project: 'Landing' })];
    expect(groupSessions(list, 'TESTS').flatMap((g) => g.sessions.map((s) => s.id))).toEqual(['a']);
    expect(groupSessions(list, 'land').flatMap((g) => g.sessions.map((s) => s.id))).toEqual(['b']);
    expect(groupSessions(list, '/demo/a').flatMap((g) => g.sessions.map((s) => s.id))).toEqual(['a']);
    expect(groupSessions(list, 'zzz')).toEqual([]);
    expect(groupSessions(list, '   ')).toHaveLength(2);
  });

  it('flattens a board snapshot without duplicates', () => {
    const a = session('a', 'running');
    const board = { groups: { running: [a, a], needs: [session('b', 'needs')], failed: [], stopped: [], done: [] } } as unknown as BoardSnapshot;
    expect(allSessions(board).map(sessionKey)).toEqual(['claude:b', 'claude:a']);
    expect(allSessions(null)).toEqual([]);
    expect(allSessions({} as BoardSnapshot)).toEqual([]);
  });

  it('counts statuses', () => {
    expect(countStatuses([session('a', 'running'), session('b', 'running'), session('c', 'failed')])).toEqual({
      running: 2,
      needs: 0,
      failed: 1,
      stopped: 0,
      done: 0,
    });
  });

  it('derives the folder from project, then cwd, then provider', () => {
    expect(folderOf({ project: 'docs', cwd: '/x/y', provider: 'claude' })).toBe('docs');
    expect(folderOf({ project: null, cwd: 'C:\\work\\api-server\\', provider: 'codex' })).toBe('api-server');
    expect(folderOf({ project: ' ', cwd: null, provider: 'codex' })).toBe('codex');
  });
});

describe('urgency', () => {
  it('picks the expression of the most urgent session', () => {
    expect(expressionFor([])).toBe('idle');
    expect(expressionFor([session('a', 'done')])).toBe('done');
    expect(expressionFor([session('a', 'done'), session('b', 'stopped')])).toBe('idle');
    expect(expressionFor([session('a', 'done'), session('b', 'running')])).toBe('running');
    expect(expressionFor([session('a', 'running'), session('b', 'failed')])).toBe('failed');
    expect(expressionFor([session('a', 'failed'), session('b', 'needs')])).toBe('needs');
  });

  it('sorts by urgency and keeps the original order within a status', () => {
    const sorted = byUrgency([session('r1', 'running'), session('d', 'done'), session('n', 'needs'), session('r2', 'running'), session('f', 'failed')]);
    expect(sorted.map((s) => s.id)).toEqual(['n', 'f', 'r1', 'r2', 'd']);
  });

  it('cycles through needs-input sessions', () => {
    const list = [session('a', 'needs'), session('b', 'running'), session('c', 'needs')];
    expect(nextNeeds(list, null)?.id).toBe('a');
    expect(nextNeeds(list, 'claude:a')?.id).toBe('c');
    expect(nextNeeds(list, 'claude:c')?.id).toBe('a');
    expect(nextNeeds([session('b', 'running')], null)).toBeNull();
  });

  it('lists subagents with children directly after their parent', () => {
    const ordered = orderSubagents([sub('a'), sub('b'), sub('a1', 'a'), sub('orphan', 'gone'), sub('a1x', 'a1')]);
    expect(ordered.map((s) => s.agent_id)).toEqual(['a', 'a1', 'a1x', 'b', 'orphan']);
  });

  it('survives a parent cycle', () => {
    expect(orderSubagents([sub('x', 'y'), sub('y', 'x')]).map((s) => s.agent_id).sort()).toEqual(['x', 'y']);
  });
});

describe('transcript blocks', () => {
  it('folds commands with their results into one collapsed group', () => {
    const blocks = buildBlocks([ev('user', 'go'), ev('command', 'ls'), ev('result', 'a b'), ev('command', 'pwd'), ev('result', '/demo'), ev('assistant', 'done')]);
    expect(blocks.map((b) => b.kind)).toEqual(['user', 'commands', 'say']);
    const group = blocks[1];
    expect(group.kind === 'commands' && group.items.map((i) => [i.cmd, i.result])).toEqual([
      ['ls', 'a b'],
      ['pwd', '/demo'],
    ]);
  });

  it('surfaces a trailing failure as an error line', () => {
    const blocks = buildBlocks([ev('command', 'cargo test'), ev('result', '\n3 failed\nmore', '', true), ev('assistant', 'hm')]);
    expect(blocks.map((b) => b.kind)).toEqual(['commands', 'error', 'say']);
    expect(blocks[1]).toMatchObject({ kind: 'error', text: '3 failed' });
  });

  it('aggregates consecutive diffs into one file card with +/- counts', () => {
    const blocks = buildBlocks([ev('diff', '+a\n+b\n-c', 'x.rs'), ev('diff', '+d', 'x.rs'), ev('diff', '--- old\n+++ new\n-z', 'y.rs')]);
    expect(blocks).toHaveLength(1);
    expect(blocks[0]).toMatchObject({
      kind: 'files',
      items: [
        { name: 'x.rs', added: 3, removed: 1 },
        { name: 'y.rs', added: 0, removed: 1 },
      ],
    });
  });

  it('turns subagent spawns into a single delegation note', () => {
    const blocks = buildBlocks([ev('command', 'Task Explore: a'), ev('result', 'ok'), ev('command', 'Task Explore: b'), ev('command', 'ls')]);
    expect(blocks.map((b) => b.kind)).toEqual(['delegated', 'commands']);
    expect(blocks[0]).toMatchObject({ count: 2 });
  });

  it('skips blank messages and unknown kinds', () => {
    expect(buildBlocks([ev('assistant', '  '), ev('mystery', 'x')])).toEqual([]);
  });

  it('merges pages by key in file order, newer copy winning', () => {
    const a: ChatEvent = { offset: 10, index: 0, kind: 'user', text: 'old', file: '', failed: false, timestamp: '' };
    const b: ChatEvent = { ...a, offset: 20 };
    const merged = mergeEvents([b, a], [{ ...a, text: 'new' }, { ...a, offset: 5 }]);
    expect(merged.map((e) => [e.offset, e.text])).toEqual([
      [5, 'old'],
      [10, 'new'],
      [20, 'old'],
    ]);
    expect(mergeEvents([], [a])).toEqual([a]);
  });

  it('splits redaction markers', () => {
    expect(splitRedacted('key=[REDACTED] and [가림].')).toEqual(['key=', '[REDACTED]', ' and ', '[가림]', '.']);
    expect(splitRedacted('plain')).toEqual(['plain']);
  });

  it('preserves edit-only status for clipped and masked prompts', () => {
    const [full, clipped, masked] = buildBlocks([
      ev('user', 'complete…'),
      { ...ev('user', 'partial…'), truncated: true },
      ev('user', 'replace [REDACTED]'),
    ]);
    expect(full).toHaveProperty('editOnly', false);
    expect(clipped).toHaveProperty('editOnly', true);
    expect(masked).toHaveProperty('editOnly', true);
  });

  it('loads the missing transcript between polls before joining the newest events', async () => {
    const page = (start: number, end: number) => ({
      events: Array.from({ length: end - start + 1 }, (_, i) => ({ ...ev('user', 'message'), offset: i + start })),
      has_older: start > 1,
    });
    const newest = page(111, 510);
    const loaded = await fillEventGap(newest, 10, async (before) => {
      expect(before).toBe(111);
      return page(1, 110);
    });
    expect(loaded.events.map((e) => e.offset)).toEqual(Array.from({ length: 510 }, (_, i) => i + 1));
    expect(loaded.has_older).toBe(false);
    expect(await fillEventGap(newest, 111, () => { throw new Error('unexpected request'); })).toBe(newest);
  });

  it('keeps the newest page available when an intervening history request fails', async () => {
    const newest = { events: [{ ...ev('user', 'recent'), offset: 500 }], has_older: true };
    expect(await fillEventGap(newest, 10, async () => { throw new Error('offline'); })).toBe(newest);
  });
});

describe('quota helpers', () => {
  const win = (id: string, seconds: number | null, remaining: number | null): QuotaWindow => ({
    id,
    label: id,
    remaining_percent: remaining,
    used_percent: null,
    window_seconds: seconds,
    resets_at: null,
    extra_note: null,
  });

  it('classifies remaining quota: grey, amber under 20%, red under 5%', () => {
    expect(quotaLevel(50)).toBe('ok');
    expect(quotaLevel(20)).toBe('ok');
    expect(quotaLevel(19.9)).toBe('low');
    expect(quotaLevel(5)).toBe('low');
    expect(quotaLevel(4.9)).toBe('critical');
    expect(quotaLevel(null)).toBe('unknown');
    expect(fmtPercent(17.6)).toBe('18%');
    expect(fmtPercent(null)).toBe('—');
  });

  it('picks the 5-hour and weekly windows', () => {
    const { five, week } = pickWindows([win('extra', null, 10), win('w', 7 * 86400, 64), win('s', 5 * 3600, 18)]);
    expect(five?.id).toBe('s');
    expect(week?.id).toBe('w');
    expect(pickWindows([])).toEqual({ five: null, week: null });
  });

  it('masks e-mail addresses only when asked', () => {
    expect(maskEmail('demo@example.invalid', false)).toBe('demo@example.invalid');
    expect(maskEmail('demo@example.invalid', true)).toBe('d•••@•••.invalid');
    expect(maskEmail(null, true)).toBe('');
  });
});

describe('polling and settings merge', () => {
  it('backs off on errors, when hidden and when offline', () => {
    const idle = { hidden: false, offline: false, fails: 0 };
    expect(nextDelay(1500, idle)).toBe(1500);
    expect(nextDelay(1500, { ...idle, fails: 1 })).toBe(3000);
    expect(nextDelay(1500, { ...idle, fails: 20 })).toBe(30_000);
    expect(nextDelay(30 * 60_000, { ...idle, fails: 1 })).toBe(30 * 60_000);
    expect(nextDelay(1500, { ...idle, hidden: true })).toBe(10_000);
    expect(nextDelay(30_000, { ...idle, hidden: true })).toBe(120_000);
    expect(nextDelay(1000, { ...idle, offline: true })).toBe(10_000);
  });

  it('deep-merges partial settings, replacing arrays', () => {
    const base = { a: 1, nested: { x: 1, y: [1, 2], deep: { on: true, off: false } } };
    const merged = deepMerge(base, { nested: { y: [9], deep: { off: true } } });
    expect(merged).toEqual({ a: 1, nested: { x: 1, y: [9], deep: { on: true, off: true } } });
    expect(base.nested.y).toEqual([1, 2]);
    expect(deepMerge(base, undefined)).toBe(base);
  });
});

describe('groupByProject', () => {
  const s = (id: string, status: AgentStatus, project: string, updated = '2033-01-01T00:00:00Z') =>
    ({ ...session(id, status), project, cwd: `/w/${project}`, updated_at: updated }) as BoardSession;

  it('groups by folder, waiting folders first, pinned on top, archived left out', () => {
    const list = [
      s('a', 'done', 'web', '2033-01-03T00:00:00Z'),
      s('b', 'needs', 'api', '2033-01-01T00:00:00Z'),
      s('c', 'running', 'web', '2033-01-02T00:00:00Z'),
      s('d', 'done', 'docs'),
      s('e', 'done', 'docs'),
    ];
    const { groups, archived } = groupByProject(list, { 'claude:d': { pinned: true }, 'claude:e': { archived: true } });
    expect(groups.map((g) => g.key)).toEqual(['pinned', 'project:/w/api', 'project:/w/web']);
    expect(groups[2].sessions.map((x) => x.id)).toEqual(['c', 'a']);
    expect(archived.map((x) => x.id)).toEqual(['e']);
  });

  it('keeps pinned folders in pin order, including folders with only past sessions', () => {
    const recent = s('recent', 'needs', 'active');
    const old = s('old', 'done', 'web');
    const sameName = { ...old, id: 'elsewhere', cwd: '/other/web', status: 'needs' as const };
    const pins = { 'project:/w/web': 10, 'project:/old/web': 20 };
    const keys = (folders = {}, q = '') =>
      groupByProject([recent, sameName, old], {}, q, folders, pins).groups.map(g => g.key);
    expect(keys().slice(0, 2)).toEqual(['project:/w/web', 'project:/old/web']);
    expect(keys({ 'project:/w/web': 'hidden', 'project:/old/web': 'archived' })).toHaveLength(2);
    expect(keys({}, 'absent')).toEqual([]);
    expect(keys({}, 'active')).toEqual(['project:/w/active']);
    expect(groupByProject([recent, old], {}, '', {}, { ...pins, 'project:/w/web': null }).groups
      .map(g => g.key)).toEqual(['project:/old/web', 'project:/w/active', 'project:/w/web']);
  });

  it('keeps equal folder names separate and respects saved folder choices on the next poll', () => {
    const a = s('a', 'done', 'web');
    const b = { ...a, id: 'b', cwd: '/elsewhere/web' };
    const prefs = { 'project:/w/web': 'hidden', 'project:/elsewhere/web': 'archived' } as const;
    const result = groupByProject([a, b, { ...a, id: 'new' }], { 'claude:a': { pinned: true } }, '', prefs);
    expect(result.groups).toEqual([]);
    expect(result.stored.get('project:/elsewhere/web')).toEqual([b]);
    expect(groupByProject([a, b]).groups.map(g => g.key).sort()).toEqual(Object.keys(prefs).sort());
  });

  it('folds exec and unattached agent runs while keeping pinned, managed and waiting sessions reachable', () => {
    const run = { ...s('exec', 'done', 'web'), non_interactive: true };
    const orphan = { ...s('child', 'done', 'web'), orphan_subagent: true };
    const live = { ...run, id: 'managed', managed: true };
    const waiting = { ...run, id: 'wait', status: 'needs' as const };
    const { groups } = groupByProject([run, orphan, live, waiting, { ...run, id: 'pin' }], { 'claude:pin': { pinned: true } });
    expect(groups[0].sessions.map(s => s.id)).toEqual(['pin']);
    expect(groups[1].runs.map(s => s.id).sort()).toEqual(['child', 'exec']);
    expect(groups[1].sessions.map(s => s.id)).toEqual(['wait', 'managed']);
  });

  it('hides run-only folders and matching search results while preserving pins and sessions needing attention', () => {
    const run = { ...s('exec', 'done', 'generated'), non_interactive: true };
    const orphan = { ...s('child', 'running', 'generated'), orphan_subagent: true };
    const keep = { ...s('manual', 'done', 'web') };
    const sessions = [run, orphan, keep, { ...run, id: 'pin' }, { ...keep, id: 'ask', non_interactive: true, status: 'needs' as const }];
    const group = (query: string, hide: boolean) => groupByProject(sessions, { 'claude:pin': { pinned: true } }, query, {}, {}, hide).groups;
    expect(group('', true).map(g => g.key)).toEqual(['pinned', 'project:/w/web']);
    expect(group('', true).flatMap(g => g.sessions.map(s => s.id))).toEqual(['pin', 'ask', 'manual']);
    expect(group('child', true)).toEqual([]);
    expect(group('', false).flatMap(g => g.runs).length).toBe(2);
  });

  it('searches the name given in the app', () => {
    const { groups } = groupByProject([s('a', 'done', 'web')], { 'claude:a': { title: 'Billing fix' } }, 'billing');
    expect(groups[0].sessions.map((x) => x.id)).toEqual(['a']);
  });
});

describe('searching names', () => {
  it('finds a name whether its letters are composed or not', () => {
    const composed = '프로젝트';
    const split = composed.normalize('NFD');
    expect(split).not.toBe(composed);
    const list = [composed, split].map((name, i) => session(String(i), 'done', { project: name, cwd: `/w/${name}` }));
    const pins = { [`project:/pins/${split}`]: 1 };
    for (const query of [composed, split]) {
      expect(groupSessions(list, query)[0]?.sessions).toHaveLength(2);
      // The folder keys stay as they are stored.
      expect(groupByProject(list, {}, query, {}, pins).groups.map(g => g.key).sort())
        .toEqual([`project:/pins/${split}`, `project:/w/${composed}`, `project:/w/${split}`].sort());
    }
  });
});

describe('isUnseen', () => {
  const done = { status: 'done' as const, updated_at: '2033-01-02T00:00:00Z' };
  it('is blue when it finished after the last look', () => {
    expect(isUnseen(done, { seenAt: '2033-01-01T00:00:00Z' }, undefined)).toBe(true);
    expect(isUnseen(done, { seenAt: '2033-01-03T00:00:00Z' }, undefined)).toBe(false);
  });
  it('uses the first-run baseline for sessions never opened', () => {
    expect(isUnseen(done, undefined, '2033-01-03T00:00:00Z')).toBe(false);
    expect(isUnseen(done, undefined, '2033-01-01T00:00:00Z')).toBe(true);
  });
  it('honours "mark as unread" and ignores unfinished sessions', () => {
    expect(isUnseen(done, { unread: true, seenAt: '2033-01-03T00:00:00Z' }, undefined)).toBe(true);
    expect(isUnseen({ ...done, status: 'running' }, { unread: true }, undefined)).toBe(false);
  });
});

describe('providerOfModel', () => {
  it('reads the service from the model name, else the parent session', () => {
    expect(providerOfModel('claude-sonnet-5-5', 'codex')).toBe('claude');
    expect(providerOfModel('gpt-6.2-sol', 'claude')).toBe('codex');
    expect(providerOfModel('gemini-3-pro', 'claude')).toBe('antigravity');
    expect(providerOfModel(null, 'codex')).toBe('codex');
  });
});

describe('tallySubagents', () => {
  it('counts working, finished (stopped included), waiting and failed', () => {
    const st = (status: 'running' | 'needs' | 'failed' | 'stopped' | 'done') => ({ status });
    expect(tallySubagents([st('running'), st('running'), st('done'), st('stopped'), st('needs'), st('failed')])).toEqual({
      running: 2,
      done: 2,
      needs: 1,
      failed: 1,
    });
  });
});

describe('cursor and stable transcript regressions', () => {
  it('follows an empty page using the server cursor', async () => {
    const event = { offset: 100, index: 0, kind: 'assistant', text: 'hello', file: '', failed: false, timestamp: '' };
    const newest = { events: [event], has_older: true, next_before: 90 };
    const visited: number[] = [];
    const page = await fillEventGap(newest, 10, async before => {
      visited.push(before);
      return before === 90 ? { events: [], has_older: true, next_before: 20 } :
        { events: [{ ...event, offset: 10 }], has_older: false, next_before: null };
    });
    expect(visited).toEqual([90, 20]);
    expect(page.events.map(e => e.offset)).toEqual([10, 100]);
    expect(earlierCursor(page)).toBeUndefined();
    expect(earlierCursor({ events: [], has_older: true, next_before: 0 })).toBe(0);
  });
  it('keeps the old event array across overlapping unchanged polls', () => {
    const a = { offset: 1, index: 0, kind: 'assistant', text: 'hello', file: '', failed: false, timestamp: '' };
    const prior = Array.from({ length: 5000 }, (_, i) => ({ ...a, offset: i }));
    const newest = prior.slice(-400).map(e => ({ ...e }));
    expect(mergeEvents(prior, newest)).toBe(prior);
    const changed = mergeEvents(prior, [{ ...prior[4999], text: 'changed' }]);
    expect(changed[4998]).toBe(prior[4998]);
    expect(changed[4999].text).toBe('changed');
  });
  it('shows tool activity without inventing a command result', () => {
    const tool = { offset: 1, index: 0, kind: 'tool', text: 'read_file', file: '', failed: false, timestamp: '' };
    expect(buildBlocks([tool])).toEqual([{ kind: 'tool', key: '1:0', text: 'read_file' }]);
    expect(sameBlock({ kind: 'say', key: 'a', text: 'same', at: '1' }, { kind: 'say', key: 'a', text: 'same', at: '2' })).toBe(false);
  });
});

it('rebuilds only the latest message segment on an appended event', () => {
  const events = Array.from({ length: 5000 }, (_, i) => ({
    offset: i, index: 0, kind: 'assistant', text: 'message ' + i, file: '', failed: false, timestamp: '',
  }));
  const blocks = buildBlocks(events);
  const next = [...events, { ...events[0], offset: 5000, kind: 'command', text: 'synthetic command' }];
  const updated = buildBlocksIncremental({ events, blocks }, next);
  expect(updated).toEqual(buildBlocks(next));
  expect(updated.slice(0, 4999).every((b, i) => b === blocks[i])).toBe(true);
  const result = [...next, { ...next[5000], offset: 5001, kind: 'result', text: 'done' }];
  expect(buildBlocksIncremental({ events: next, blocks: updated }, result)).toEqual(buildBlocks(result));
});


it('matches parallel command results by call id, ignoring results of other tools', () => {
  const blocks = buildBlocks([
    { ...ev('command', 'first'), tool_use_id: 'a' },
    { ...ev('command', 'second'), tool_use_id: 'b' },
    { ...ev('result', 'unrelated'), tool_use_id: 'other' },
    { ...ev('result', 'first result'), tool_use_id: 'a' },
    { ...ev('result', 'second result'), tool_use_id: 'b' },
  ]);
  expect(blocks[0]).toMatchObject({ kind: 'commands', items: [
    { cmd: 'first', result: 'first result' }, { cmd: 'second', result: 'second result' },
  ] });
});
