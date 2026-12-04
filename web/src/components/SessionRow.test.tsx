import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { SessionRow, type RowActions } from './SessionRow';
import type { BoardSession } from '../types';

const mode = vi.hoisted(() => ({ phone: false }));
vi.mock('../lib/phone', () => ({ phoneMode: () => mode.phone }));

const actions: RowActions = {
  open: vi.fn(), openNew: vi.fn(), movePin: vi.fn(), openWindow: vi.fn(),
  dragStart: vi.fn(), rename: vi.fn(), menu: vi.fn(), update: vi.fn(),
  trash: vi.fn(), hover: vi.fn(), toggleSubs: vi.fn(),
  select: vi.fn(() => false), archiveSelected: vi.fn(), folderError: vi.fn(),
};
const tokens = { input: 0, output: 0, cache_creation: 0, cache_read: 0, total: 0, requests: 0, estimated: false };
const session: BoardSession = {
  id: 'fixture', provider: 'claude', title: 'Provider conversation title',
  cwd: '/work/project', project: 'project', status: 'running', subagents: [],
  model: null, effort: null, writer: 'alive', reported_status: null,
  doing: '', events: [], started_at: null, updated_at: '2026-12-04T00:00:00Z',
  age_seconds: 0, elapsed_seconds: 0, tool_calls: 0, tokens, own_tokens: tokens,
  subagent_counts: { running: 0, needs: 0, failed: 0, stopped: 0, done: 0 },
  orphan_subagent: false,
};
const props = {
  s: session, m: {}, unseen: false, current: true, paneNo: undefined,
  renaming: false, selected: false, selectedCount: 0, focusNo: 0, canSplit: true,
  splitBelow: false, pinZone: false, canMoveUp: false, canMoveDown: false,
  directionalSplit: false, dropBefore: false, dragging: false, subsOpen: false,
  actions,
};

describe('session title rows', () => {
  it('uses the provider title and a separate project line on desktop and phone', () => {
    for (const phone of [false, true]) {
      mode.phone = phone;
      const html = renderToStaticMarkup(<SessionRow {...props} />);
      expect(html).toContain('class="session-label-title row-text">Provider conversation title</span><span class="session-label-project">project</span>');
    }
    mode.phone = false;
  });

  it('keeps a manual name exactly as entered, ahead of the provider title', () => {
    const html = renderToStaticMarkup(<SessionRow {...props} m={{ title: '[Mine] Renamed' }} />);
    expect(html).toContain('class="session-label-title row-text">[Mine] Renamed</span>');
    expect(html).not.toContain('Provider conversation title');
  });
});
