import { renderToStaticMarkup as render } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { allSessions } from '../lib/status';
import { buildBoard } from '../mock/fixtures';
import type { BoardSession } from '../types';
import { AgentList, AgentsButton, SessionAgents, runningAgents } from './AgentsButton';
import { SessionRow, type RowActions } from './SessionRow';
import { PaneHeader } from './PaneHeader';
import { AgentPanel } from './AgentPanel';
import { ComposerFooter } from './ComposerFooter';

const sessions = allSessions(buildBoard());
const parent = sessions.find(s => s.provider === 'claude' && s.subagents.length > 0)!;
const [child, sibling] = parent.subagents;
const idle = { ...parent, status: 'done' as const, title: 'Previous session', subagents: [child] };
const active = { ...parent, provider: 'codex' as const, title: 'Current session', subagents: [
  { ...sibling, model: 'claude-opus', status: 'running' as const }, { ...child, status: 'needs' as const },
] };

it('counts running sessions and children independently, including under a finished parent', () => {
  const agents = runningAgents([idle, active]);
  expect(agents.count).toBe(3);
  const html = render(<AgentList agents={agents} onSelect={vi.fn()} />);
  expect(html.match(/<button /g)).toHaveLength(3);
  expect(html).toMatch(/class="agent-parent"><img[^>]*\/><span>Previous session<\/span><\/span><ul class="agent-children">/);
  expect(html).toContain('Current session');
  expect(html).toContain(sibling.description);
  expect(html).toContain('prov-codex');
  expect(html).toContain('prov-claude');
  expect(html).toContain('class="agent-entry-meta"');
  const trigger = render(<AgentsButton sessions={[idle, active]} onOpen={vi.fn()} />);
  expect(trigger).toContain('class="icon-btn agents-button"');
  expect(trigger).toContain('aria-haspopup="dialog"');
  expect(trigger).toContain('lucide-bot');
  expect(trigger).not.toContain('<span>Agents</span>');
  expect(trigger).toContain('data-running="true"');
  expect(trigger).toContain('class="agents-count">3</b>');
  expect(trigger).toContain('aria-label="Agents · 3 running"');
});

it('uses strict activity rather than tentative board status, excluding finished, stale and waiting agents across polls', () => {
  const stale = { ...idle, status: 'running' as const, actively_running: false, subagents: [
    { ...child, actively_running: false },
    { ...sibling, finished: true, status: 'running' as const },
  ] };
  const current = { ...active, actively_running: true, subagents: [
    { ...sibling, actively_running: true },
    { ...child, status: 'needs' as const, actively_running: true },
    { ...sibling, actively_running: true },
  ] };
  const waiting = { ...current, id: 'waiting', status: 'needs' as const, subagents: [] };
  const check = (rows: BoardSession[], n: number) => {
    const agents = runningAgents(rows);
    expect(agents.count).toBe(n);
    expect(render(<AgentList agents={agents} onSelect={vi.fn()} />).match(/class="agent-entry"/g) ?? []).toHaveLength(n);
    const trigger = render(<AgentsButton sessions={rows} onOpen={vi.fn()} />);
    expect(trigger).toContain(`aria-label="Agents · ${n} running"`);
    expect(trigger).toContain(`class="agents-count">${n}</b>`);
  };
  check([stale, current, waiting, current], 2);
  check([waiting, current, stale], 2);
  check([{ ...current, actively_running: false }, stale, waiting], 1);
  check([{ ...current, actively_running: false, subagents: [] }, stale, waiting], 0);
});

it('shows a neutral zero and the empty list after the final agent stops', () => {
  const stopped = { ...idle, subagents: [{ ...child, status: 'stopped' as const }] };
  const agents = runningAgents([stopped]);
  expect(agents).toEqual({ count: 0, groups: [] });
  const trigger = render(<AgentsButton sessions={[stopped]} onOpen={vi.fn()} />);
  expect(trigger).toContain('data-running="false"');
  expect(trigger).toContain('class="agents-count">0</b>');
  expect(trigger).toContain('aria-label="Agents · 0 running"');
  expect(render(<AgentList agents={agents} onSelect={vi.fn()} />)).toContain('No running agents');
});

it('opens a read-only transcript for a session and an independent detail view for a child', () => {
  const target = { provider: parent.provider, id: parent.id };
  const session = render(<AgentPanel session={parent} target={target} onClose={vi.fn()} />);
  expect(session).toContain('role="log"');
  expect(session).toContain('role="separator"');
  expect(session).not.toContain('<textarea');
  const sub = render(<AgentPanel session={parent} target={{ ...target, agentId: child.agent_id }} onClose={vi.fn()} />);
  expect(sub).toContain('class="sub-details"');
  expect(sub).toContain(child.now_doing);
  expect(sub).not.toContain('role="log"');
});

it('badges each session composer footer with only its own running agents, and nothing when none run there', () => {
  const rowActions: RowActions = {
    open: vi.fn(), openNew: vi.fn(), movePin: vi.fn(), openWindow: vi.fn(), dragStart: vi.fn(), rename: vi.fn(),
    menu: vi.fn(), update: vi.fn(), trash: vi.fn(), hover: vi.fn(), toggleSubs: vi.fn(),
    select: vi.fn(() => false), archiveSelected: vi.fn(), folderError: vi.fn(), openAgent: vi.fn(),
  };
  const row = (s: BoardSession, m = {}) => render(<SessionRow s={s} m={m} unseen={false} current={false} paneNo={undefined}
    renaming={false} selected={false} selectedCount={0} focusNo={0} canSplit splitBelow={false} pinZone={false}
    canMoveUp={false} canMoveDown={false} directionalSplit={false} dropBefore={false} dragging={false} subsOpen={false}
    actions={rowActions} />);
  const header = (s: BoardSession) => render(<PaneHeader paneRef={s} session={s} getSessions={() => [s]}
    onSwitch={vi.fn()} onRename={vi.fn()} title={s.title} n={1} hasTranscript archive={false} changesOnly={false} review={false}
    terminal={false} onToggleChanges={vi.fn()} onToggleReview={vi.fn()} onToggleTerminal={vi.fn()} />);
  const running = { ...active, status: 'running' as const, actively_running: true };
  const stopped = { ...idle, subagents: [{ ...child, status: 'stopped' as const }] };
  // A finished parent still counts its running child; the board total is the sum of the badges.
  expect(runningAgents([idle]).count).toBe(1);
  expect(runningAgents([running]).count).toBe(2);
  expect(runningAgents([idle, running, stopped]).count).toBe(3);

  const badge = render(<SessionAgents session={running} onOpen={vi.fn()} />);
  expect(badge).toContain('class="icon-btn agents-button session-agents"');
  expect(badge).toContain('aria-haspopup="dialog"');
  expect(badge).toContain('aria-expanded="false"');
  expect(badge).toContain('aria-label="Running in this session · 2 · Default subagent model"');
  expect(badge).toContain('lucide-bot');
  expect(badge).toContain('class="agents-count">2</b>');
  expect(render(<SessionAgents session={stopped} onOpen={vi.fn()} />)).toContain('data-running="false"');

  // The badge sits at the left of the pane's composer footer, not on sidebar rows or pane headers.
  const foot = render(<ComposerFooter session={running} compacting={false} model={null} permissions={null}
    agents={<SessionAgents session={running} className="foot-agents" placement="above" onOpen={vi.fn()} />} />);
  expect(foot).toContain('class="composer-agents"');
  expect(foot).toContain('class="icon-btn agents-button session-agents foot-agents"');
  expect(foot.indexOf('composer-agents')).toBeLessThan(foot.indexOf('composer-model'));
  expect(render(<ComposerFooter session={stopped} compacting={false} model={null} permissions={null} />)).not.toContain('composer-agents');
  expect(row(running)).not.toContain('session-agents');
  expect(header(running)).not.toContain('session-agents');
});
