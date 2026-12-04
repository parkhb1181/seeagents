import { describe, expect, it, vi } from 'vitest';
import { archiveActivity, archiveChange, archiveMany, finishedToArchive, restoreArchive, selectSession } from './archive';
import { groupByProject } from './status';
import { deepMerge } from './poll';
import type { AgentStatus, BoardSession, SessionMeta } from '../types';

const at = '2026-12-04T00:00:00Z';
const newer = '2026-12-04T00:00:01Z';
const session = (id: string, status: AgentStatus = 'done', updated_at = at) =>
  ({ provider: 'claude', id, title: id, status, updated_at, project: 'demo' }) as BoardSession;

describe('session archive', () => {
  it('reuses archived, unpins the session and keeps all other metadata', () => {
    const s = session('one');
    const previous: Record<string, SessionMeta> = { 'claude:one': { pinned: true, title: 'My session', unread: true }, 'claude:two': { title: 'Keep' } };
    const meta = deepMerge(previous, archiveMany([s]));
    expect(meta['claude:one']).toMatchObject({ archived: true, pinned: false, title: 'My session', unread: true, archiveUpdatedAt: at });
    expect(meta['claude:two']).toEqual(previous['claude:two']);
    expect(groupByProject([s], meta).groups).toEqual([]);
    expect(groupByProject([s], meta).archived).toEqual([s]);
    const restored = deepMerge(meta, { 'claude:one': restoreArchive() });
    expect(groupByProject([s], restored).groups[0].sessions).toEqual([s]);
  });

  it('restores only later activity, even after a settings round trip', () => {
    const s = session('one');
    const meta = JSON.parse(JSON.stringify(archiveMany([s])));
    expect(archiveActivity([s], meta)).toEqual({});
    expect(archiveActivity([session('one', 'done', '2026-12-03T23:00:00Z')], meta)).toEqual({});
    expect(archiveActivity([session('one', 'done', newer)], meta)['claude:one']).toMatchObject({ archived: false, archiveRestoredAt: expect.any(String) });
    expect(archiveActivity([session('other', 'running', newer)], meta)).toEqual({});
    expect(archiveActivity([session('one', 'running', at)], meta)['claude:one']).toMatchObject({ archived: false });
    const running = session('live', 'running');
    expect(archiveActivity([running], archiveMany([running]))).toEqual({});
    expect(archiveActivity([session('live', 'needs')], archiveMany([running]))['claude:live']).toMatchObject({ archived: false });
  });

  it('migrates previously hidden sessions without unarchiving them on the first observation', () => {
    const meta = { 'claude:old': { archived: true, title: 'Legacy' } };
    const s = session('old');
    const migration = archiveActivity([s], meta);
    expect(migration['claude:old']).toMatchObject({ archiveUpdatedAt: at, archiveTitle: 'old' });
    const migrated = deepMerge<Record<string, SessionMeta>>(meta, migration);
    expect(migrated['claude:old']).toMatchObject({ archived: true, title: 'Legacy' });
    expect(archiveActivity([s], migrated)).toEqual({});
    expect(archiveActivity([{ ...s, updated_at: newer }], migrated)['claude:old']).toMatchObject({ archived: false });
  });

  it('does not bulk archive active, stopped, failed, pinned or already archived sessions', () => {
    const sessions = [session('done'), session('live', 'running'), session('ask', 'needs'), session('stop', 'stopped'), session('fail', 'failed'), session('pin'), session('archived')];
    expect(finishedToArchive(sessions, { 'claude:pin': { pinned: true }, 'claude:archived': { archived: true } }).map(s => s.id)).toEqual(['done']);
  });

  it('records a fallback watermark for tabs that are temporarily missing from the board', () => {
    vi.useFakeTimers();
    try {
      vi.setSystemTime(new Date(at));
      expect(archiveChange({ provider: 'codex', id: 'missing' })).toMatchObject({ archiveUpdatedAt: new Date(at).toISOString(), archiveTitle: 'missing' });
    } finally { vi.useRealTimers(); }
  });
});

describe('sidebar selection', () => {
  const order = ['a', 'b', 'c', 'd', 'e'];
  it('Cmd/Ctrl toggles, Shift selects a contiguous range, and combined modifiers extend it', () => {
    let selected = selectSession(order, new Set(), null, 'b', false, true);
    expect([...selected]).toEqual(['b']);
    selected = selectSession(order, selected, 'b', 'd', false, true);
    expect([...selected]).toEqual(['b', 'd']);
    selected = selectSession(order, selected, 'd', 'b', true, false);
    expect([...selected]).toEqual(['b', 'c', 'd']);
    selected = selectSession(order, selected, 'd', 'e', true, true);
    expect([...selected]).toEqual(['b', 'c', 'd', 'e']);
    expect([...selectSession(order, selected, 'e', 'c', false, true)]).toEqual(['b', 'd', 'e']);
  });
});
