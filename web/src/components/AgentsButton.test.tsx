import { renderToStaticMarkup as render } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { allSessions } from '../lib/status';
import { buildBoard } from '../mock/fixtures';
import { AgentList, AgentsButton, runningAgents } from './AgentsButton';
import { AgentPanel } from './AgentPanel';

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
  expect(html).toContain('class="agent-parent">Previous session</span><ul class="agent-children">');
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
});

it('shows a neutral zero and the empty list after the final agent stops', () => {
  const stopped = { ...idle, subagents: [{ ...child, status: 'stopped' as const }] };
  const agents = runningAgents([stopped]);
  expect(agents).toEqual({ count: 0, groups: [] });
  const trigger = render(<AgentsButton sessions={[stopped]} onOpen={vi.fn()} />);
  expect(trigger).toContain('data-running="false"');
  expect(trigger).toContain('class="agents-count">0</b>');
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
