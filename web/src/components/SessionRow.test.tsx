import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { renamedTitle, SessionRow, type RowActions } from './SessionRow';
import { HistorySessionRow } from './History';
import { PaneHeader } from './PaneHeader';
import type { BoardSession, SubagentSummary } from '../types';
import { maskEmails } from '../lib/format';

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
  it('uses a single title with the full path in the tooltip and accessible description', () => {
    for (const [phone, stack] of [[false, false], [true, false], [false, true]]) {
      mode.phone = phone;
      const html = renderToStaticMarkup(<SessionRow {...props} stack={stack} />);
      expect(html).toContain('class="session-label-title row-text">Provider conversation title</span>');
      expect(html).not.toContain('session-label-project');
      expect(html).toContain('title="Provider conversation title · /work/project"');
      expect(html).toContain('aria-description="/work/project"');
    }
    mode.phone = false;
  });

  it('keeps a manual name exactly as entered, ahead of the provider title', () => {
    const html = renderToStaticMarkup(<SessionRow {...props} m={{ title: '[Mine] Renamed' }} />);
    expect(html).toContain('class="session-label-title row-text">[Mine] Renamed</span>');
    expect(html).toContain('title="[Mine] Renamed · /work/project"');
    expect(html).not.toContain('Provider conversation title');
  });

  it('saves a rename only when the name changed', () => {
    // Opening rename and leaving does not pin the automatic title.
    expect(renamedTitle('  Provider title ', undefined, 'Provider title')).toBeNull();
    expect(renamedTitle('Mine', 'Mine', 'Provider title')).toBeNull();
    expect(renamedTitle('Mine ', undefined, 'Provider title')).toBe('Mine');
    // A real change over a custom name is saved; clearing it returns to the automatic title.
    expect(renamedTitle('Provider title', 'Mine', 'Provider title')).toBe('Provider title');
    expect(renamedTitle('  ', 'Mine', 'Provider title')).toBe('');
  });

  it('masks emails in path attributes and falls back to the project when cwd is missing', () => {
    const cwd = '/work/user@example.com/project';
    const html = renderToStaticMarkup(<SessionRow {...props} s={{ ...session, cwd }} />);
    expect(html).toContain(`aria-description="${maskEmails(cwd, true)}"`);
    expect(html).not.toContain(cwd);
    const missing = renderToStaticMarkup(<SessionRow {...props} s={{ ...session, cwd: null }} />);
    expect(missing).toContain('aria-description="project"');
  });

  it('keeps project context for flat history rows, but not for grouped history', () => {
    const item = { provider: session.provider, id: session.id, title: session.title, cwd: '/work/project', folder: 'project', updated_at: '2026-12-04T00:00:00Z' };
    const row = { item, paneNo: undefined, onOpen: vi.fn(), onOpenNew: vi.fn() };
    const grouped = renderToStaticMarkup(<HistorySessionRow {...row} grouped />);
    expect(grouped).not.toContain('session-label-project');
    expect(grouped).toContain('aria-description="/work/project"');
    expect(grouped).toContain('title="Provider conversation title · /work/project"');
    const flat = renderToStaticMarkup(<HistorySessionRow {...row} />);
    expect(flat).toContain('class="session-label-project">project</span>');
  });

  it('keeps the pane header single-line and accessible on desktop and the phone stack', () => {
    for (const onBack of [undefined, vi.fn()]) {
      const html = renderToStaticMarkup(<PaneHeader paneRef={session} session={session} getSessions={() => [session]}
        onSwitch={vi.fn()} onRename={vi.fn()} title={session.title + ' · project'} n={1} hasTranscript archive={false}
        changesOnly={false} review={false} terminal={false} onToggleChanges={vi.fn()} onToggleReview={vi.fn()}
        onToggleTerminal={vi.fn()} onBack={onBack} />);
      expect(html).toContain('class="session-label-title">Provider conversation title</span>');
      expect(html).not.toContain('session-label-project');
      expect(html).toContain('title="Provider conversation title · /work/project"');
      expect(html).toContain('aria-description="/work/project"');
      expect(html.includes('phone-back')).toBe(Boolean(onBack));
    }
  });
});

describe('compact subagent summaries', () => {
  const sub: SubagentSummary = {
    agent_id: 'worker-1', agent_type: 'worker', description: 'Review labels',
    status: 'done', finished: true, depth: 1, parent_agent_id: null, model: null,
    started_at: null, updated_at: '2026-12-04T00:00:00Z',
    elapsed_seconds: 1, tool_calls: 1, tokens, now_doing: '',
  };
  const subs = [sub, { ...sub, agent_id: 'worker-2' }];

  it('keeps the sidebar toggle label, tally and expanded details', () => {
    for (const subsOpen of [false, true]) {
      const html = renderToStaticMarkup(<SessionRow {...props} s={{ ...session, subagents: subs }} subsOpen={subsOpen} />);
      expect(html).toContain(`class="sb-sub-sum subagent-summary" aria-expanded="${subsOpen}" aria-label="Subagents of Provider conversation title"`);
      expect(html).toContain('class="subagent-summary-line"');
      expect(html).toContain('2 done');
      expect(html.includes('class="sb-sub-list"')).toBe(subsOpen);
    }
  });
});
