import { useId, useMemo, useRef, useState } from 'react';
import { Bot } from 'lucide-react';
import { useT } from '../i18n';
import { fmtDuration, maskEmails } from '../lib/format';
import { orderSubagents, providerOfModel, sessionKey } from '../lib/status';
import { useSettings } from '../state/app';
import type { AgentStatus, BoardSession, PaneRef, SubagentSummary } from '../types';
import { AnchoredPopover, EmptyState } from './common';
import { ProviderMark, StatusDot } from './ui';
import './agents.css';

export type AgentTarget = PaneRef & { agentId?: string };
export type OpenAgent = (target: AgentTarget, trigger: HTMLButtonElement) => void;

export function runningAgents(sessions: BoardSession[]) {
  const groups = [];
  let count = 0;
  for (const session of sessions) {
    const children = orderSubagents(session.subagents.filter(sub => sub.status === 'running'));
    const running = session.status === 'running';
    if (!running && !children.length) continue;
    count += Number(running) + children.length;
    groups.push({ session, children });
  }
  return { count, groups };
}

function AgentEntry({ provider, title, status, elapsed, onClick }: {
  provider: string; title: string; status: AgentStatus; elapsed: number; onClick: () => void;
}) {
  const { t, lang } = useT();
  return <button type="button" className="agent-entry" onClick={onClick}>
    <ProviderMark provider={provider} size={15} title={provider} />
    <span className="agent-entry-name">{title}</span>
    <span className="agent-entry-meta"><StatusDot status={status} size={6} />
      {t(`status.${status}`)} · {fmtDuration(elapsed, lang)}
    </span>
  </button>;
}

export function subagentName(sub: SubagentSummary) {
  return sub.description || sub.agent_type || sub.agent_id;
}

export function AgentList({ agents, onSelect }: {
  agents: ReturnType<typeof runningAgents>; onSelect: (target: AgentTarget) => void;
}) {
  const { t } = useT();
  const { settings: { privacy } } = useSettings();
  const mask = privacy.mask || privacy.redactSecrets;
  if (!agents.count) return <EmptyState>{t('agents.empty')}</EmptyState>;
  return <ul className="agent-groups">{agents.groups.map(({ session, children }) => {
    const { provider, id } = session;
    const title = maskEmails(session.title || t('sidebar.untitled'), mask);
    return <li key={sessionKey(session)}>
      {session.status === 'running'
        ? <AgentEntry provider={provider} title={title} status={session.status} elapsed={session.elapsed_seconds}
            onClick={() => onSelect({ provider, id })} />
        : <span className="agent-parent">{title}</span>}
      {children.length > 0 && <ul className="agent-children">{children.map(sub =>
        <li key={sub.agent_id}><AgentEntry provider={providerOfModel(sub.model, provider)} title={maskEmails(subagentName(sub), mask)}
          status={sub.status} elapsed={sub.elapsed_seconds} onClick={() => onSelect({ provider, id, agentId: sub.agent_id })} /></li>
      )}</ul>}
    </li>;
  })}</ul>;
}

export function AgentsButton({ sessions, onOpen }: { sessions: BoardSession[]; onOpen: OpenAgent }) {
  const { t } = useT();
  const [open, setOpen] = useState(false);
  const agents = useMemo(() => runningAgents(sessions), [sessions]);
  const trigger = useRef<HTMLButtonElement>(null);
  const id = useId();
  return <AnchoredPopover className="agents-nav" open={open} onClose={() => setOpen(false)}>
    <button type="button" ref={trigger} className="nav-item agents-button" data-running={agents.count > 0}
      aria-expanded={open} aria-controls={open ? id : undefined} aria-haspopup="dialog"
      aria-label={t('agents.count', { n: agents.count })} onClick={() => setOpen(v => !v)}>
      <Bot size={16} aria-hidden="true" /><span>{t('agents.title')}</span><b className="agents-count">{agents.count}</b>
    </button>
    {open && <div id={id} className="agents-popover" role="dialog" tabIndex={-1} aria-label={t('agents.title')}>
      <AgentList agents={agents} onSelect={target => {
        setOpen(false);
        if (trigger.current) onOpen(target, trigger.current);
      }} />
    </div>}
  </AnchoredPopover>;
}
