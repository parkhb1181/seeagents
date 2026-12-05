import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { Bot } from 'lucide-react';
import { popoverPosition } from '../lib/popover';
import { usePopoverFocus } from './usePopoverFocus';
import { useT } from '../i18n';
import { fmtDuration, maskEmails } from '../lib/format';
import { orderSubagents, providerOfModel, sessionKey } from '../lib/status';
import { useSettings } from '../state/app';
import type { AgentStatus, BoardSession, PaneRef, SubagentSummary } from '../types';
import { AnchoredPopover, EmptyState, IconButton } from './common';
import { ProviderMark, StatusDot } from './ui';
import './agents.css';

export type AgentTarget = PaneRef & { agentId?: string };
export type OpenAgent = (target: AgentTarget, trigger: HTMLButtonElement) => void;

export function runningAgents(sessions: BoardSession[]) {
  const groups = [];
  let count = 0;
  const seen = new Set<string>();
  for (const session of sessions) {
    const key = sessionKey(session);
    if (seen.has(key)) continue;
    seen.add(key);
    const children = orderSubagents(session.subagents.filter(sub => sub.status === 'running' && !sub.finished && sub.actively_running !== false));
    const running = session.status === 'running' && session.actively_running !== false;
    if (!running && !children.length) continue;
    count += Number(running) + children.length;
    groups.push({ session, running, children });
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
  return <ul className="agent-groups">{agents.groups.map(({ session, running, children }) => {
    const { provider, id } = session;
    const title = maskEmails(session.title || t('sidebar.untitled'), mask);
    return <li key={sessionKey(session)}>
      {running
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

/** One session's running agents (itself and its subagents): a Bot badge with the count that
 *  opens the same list as the sidebar's agents button. Nothing when nothing runs there. */
export function SessionAgents({ session, onOpen, className, placement = 'beside' }: {
  session: BoardSession; onOpen: OpenAgent; className?: string;
  /** `above`: opens upward from a badge at the bottom of a pane. */
  placement?: 'beside' | 'above';
}) {
  const { t } = useT();
  const [open, setOpen] = useState(false);
  const agents = useMemo(() => runningAgents([session]), [session]);
  const trigger = useRef<HTMLButtonElement>(null);
  const popover = useRef<HTMLDivElement>(null);
  const id = useId();
  const shown = open && agents.count > 0;
  const close = useCallback(() => setOpen(false), []);
  const returnFocus = useCallback(() => trigger.current?.focus({ preventScroll: true }), []);
  usePopoverFocus(popover, shown, close, { trigger, returnFocus });
  useEffect(() => { if (!agents.count) setOpen(false); }, [agents.count]);
  // Portaled and fixed: a sidebar row sits inside a scrolling list that would clip it.
  useLayoutEffect(() => {
    const node = popover.current;
    const anchor = trigger.current;
    if (!shown || !node || !anchor) return;
    let frame = 0;
    const place = () => {
      const size = { width: node.offsetWidth, height: node.scrollHeight + 2 };
      const at = popoverPosition(anchor.getBoundingClientRect(), size, { width: window.innerWidth, height: window.innerHeight }, placement === 'above' ? 'left' : 'right', placement === 'above');
      Object.assign(node.style, { left: at.left + 'px', top: at.top + 'px', maxHeight: Math.min(360, at.maxHeight) + 'px', visibility: 'visible' });
    };
    const schedule = () => { cancelAnimationFrame(frame); frame = requestAnimationFrame(place); };
    place();
    node.focus({ preventScroll: true });
    window.addEventListener('resize', schedule);
    window.addEventListener('scroll', schedule, true);
    return () => {
      cancelAnimationFrame(frame);
      window.removeEventListener('resize', schedule);
      window.removeEventListener('scroll', schedule, true);
    };
  }, [shown, placement]);
  if (!agents.count) return null;
  const label = t('agents.session', { n: agents.count });
  const list = shown && <div ref={popover} id={id} className="agents-popover session-agents-popover" role="dialog" tabIndex={-1} aria-label={t('agents.sessionTitle')}>
    <AgentList agents={agents} onSelect={target => {
      setOpen(false);
      if (trigger.current) onOpen(target, trigger.current);
    }} />
  </div>;
  return <>
    <IconButton ref={trigger} className={`agents-button session-agents${className ? ` ${className}` : ''}`} data-running="true"
      aria-expanded={shown} aria-controls={shown ? id : undefined} aria-haspopup="dialog" label={label}
      onMouseDown={e => e.stopPropagation()}
      onDoubleClick={e => e.stopPropagation()}
      onContextMenu={e => e.stopPropagation()}
      onClick={e => { e.stopPropagation(); setOpen(v => !v); }}>
      <Bot size={14} aria-hidden="true" /><b className="agents-count">{agents.count}</b>
    </IconButton>
    {list && (typeof document === 'undefined' ? list : createPortal(list, document.body))}
  </>;
}

export function AgentsButton({ sessions, onOpen }: { sessions: BoardSession[]; onOpen: OpenAgent }) {
  const { t } = useT();
  const [open, setOpen] = useState(false);
  const agents = useMemo(() => runningAgents(sessions), [sessions]);
  const trigger = useRef<HTMLButtonElement>(null);
  const id = useId();
  return <AnchoredPopover className="agents-nav" open={open} onClose={() => setOpen(false)}>
    <IconButton ref={trigger} className="agents-button" data-running={agents.count > 0}
      aria-expanded={open} aria-controls={open ? id : undefined} aria-haspopup="dialog"
      label={t('agents.count', { n: agents.count })} onClick={() => setOpen(v => !v)}>
      <Bot size={16} aria-hidden="true" /><b className="agents-count">{agents.count}</b>
    </IconButton>
    {open && <div id={id} className="agents-popover" role="dialog" tabIndex={-1} aria-label={t('agents.title')}>
      <AgentList agents={agents} onSelect={target => {
        setOpen(false);
        if (trigger.current) onOpen(target, trigger.current);
      }} />
    </div>}
  </AnchoredPopover>;
}
