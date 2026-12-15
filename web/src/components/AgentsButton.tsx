import { useCallback, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { Bot } from 'lucide-react';
import { popoverPosition } from '../lib/popover';
import { usePopoverFocus } from './usePopoverFocus';
import { useT } from '../i18n';
import { fmtDuration, maskEmails } from '../lib/format';
import { nextNeeds, orderSubagents, providerOfModel, sessionKey } from '../lib/status';
import { DelegateModelPicker, NewSessionModelPicker } from './DelegateModelPicker';
import { phoneMode } from '../lib/phone';
import { useSettings } from '../state/app';
import type { AgentStatus, BoardSession, PaneRef, SubagentSummary } from '../types';
import { AnchoredPopover, EmptyState, IconButton, SegmentedControl } from './common';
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
  return <button type="button" className="agent-entry" data-status={status} onClick={onClick}
    title={`${title} · ${t(`status.${status}`)} · ${fmtDuration(elapsed, lang)}`}>
    <ProviderMark provider={provider} size={15} title={provider} />
    <span className="agent-entry-name">{title}</span>
    <span className="agent-entry-meta"><StatusDot status={status} size={6} />
      <span className="agent-entry-time">{fmtDuration(elapsed, lang)}</span>
    </span>
  </button>;
}

export function subagentName(sub: SubagentSummary) {
  return sub.description || sub.agent_type || sub.agent_id;
}

export function AgentList({ agents, onSelect, empty }: {
  agents: ReturnType<typeof runningAgents>; onSelect: (target: AgentTarget) => void; empty?: string;
}) {
  const { t } = useT();
  const { settings: { privacy } } = useSettings();
  const mask = privacy.mask || privacy.redactSecrets;
  if (!agents.count) return <EmptyState>{empty ?? t('agents.empty')}</EmptyState>;
  return <ul className="agent-groups">{agents.groups.map(({ session, running, children }) => {
    const { provider, id } = session;
    const title = maskEmails(session.title || t('sidebar.untitled'), mask);
    return <li key={sessionKey(session)} className="agent-group">
      {running
        ? <AgentEntry provider={provider} title={title} status={session.status} elapsed={session.elapsed_seconds}
            onClick={() => onSelect({ provider, id })} />
        : <span className="agent-parent"><ProviderMark provider={provider} size={13} title={provider} /><span>{title}</span></span>}
      {children.length > 0 && <ul className="agent-children">{children.map(sub =>
        <li key={sub.agent_id}><AgentEntry provider={providerOfModel(sub.model, provider)} title={maskEmails(subagentName(sub), mask)}
          status={sub.status} elapsed={sub.elapsed_seconds} onClick={() => onSelect({ provider, id, agentId: sub.agent_id })} /></li>
      )}</ul>}
    </li>;
  })}</ul>;
}

/** One session's running agents (itself and its subagents): a Bot badge with the count that
 *  opens the same list as the sidebar's agents button. The session can choose its default delegate even while idle. */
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
  const shown = open;
  const close = useCallback(() => setOpen(false), []);
  const returnFocus = useCallback(() => trigger.current?.focus({ preventScroll: true }), []);
  usePopoverFocus(popover, shown, close, { trigger, returnFocus });
  // Portaled and fixed: a sidebar row sits inside a scrolling list that would clip it.
  useLayoutEffect(() => {
    const node = popover.current;
    const anchor = trigger.current;
    if (!shown || !node || !anchor) return;
    let frame = 0;
    const place = () => {
      const size = { width: node.offsetWidth, height: node.scrollHeight + 2 };
      const at = popoverPosition(anchor.getBoundingClientRect(), size, { width: window.innerWidth, height: window.innerHeight }, placement === 'above' ? 'left' : 'right', placement === 'above');
      Object.assign(node.style, { left: at.left + 'px', top: at.top + 'px', maxHeight: Math.min(480, at.maxHeight) + 'px', visibility: 'visible' });
    };
    const schedule = () => { cancelAnimationFrame(frame); frame = requestAnimationFrame(place); };
    place();
    node.focus({ preventScroll: true });
    const observer = new ResizeObserver(schedule);
    observer.observe(node);
    window.addEventListener('resize', schedule);
    window.addEventListener('scroll', schedule, true);
    return () => {
      observer.disconnect();
      cancelAnimationFrame(frame);
      window.removeEventListener('resize', schedule);
      window.removeEventListener('scroll', schedule, true);
    };
  }, [shown, placement]);
  const label = t('agents.session', { n: agents.count }) + (phoneMode() ? '' : ' · ' + t('agents.delegateModel'));
  const list = shown && <div ref={popover} id={id} className="agents-popover session-agents-popover" role="dialog" tabIndex={-1} aria-label={t('agents.sessionTitle')}>
    <div className="agents-section-head"><strong>{t('agents.sessionTitle')}</strong><span className="agents-section-count">{agents.count}</span></div>
    <AgentList agents={agents} empty={t('agents.sessionEmpty')} onSelect={target => {
      setOpen(false);
      if (trigger.current) onOpen(target, trigger.current);
    }} />
    {!phoneMode() && <details className="agents-settings">
      <summary>{t('agents.delegateModel')}</summary>
      <DelegateModelPicker session={sessionKey(session)} showLabel={false} />
    </details>}
  </div>;
  return <>
    <IconButton ref={trigger} className={`agents-button session-agents${className ? ` ${className}` : ''}`} data-running={agents.count > 0}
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

export function AgentsButton({ sessions, onOpen, waiting = [], focusedKey, onRequest }: {
  sessions: BoardSession[]; onOpen: OpenAgent; waiting?: BoardSession[]; focusedKey?: string | null;
  onRequest?: (session: PaneRef) => void;
}) {
  const { t } = useT();
  const [open, setOpen] = useState(false);
  const [scope, setScope] = useState<'chat' | 'delegate'>('chat');
  const agents = useMemo(() => runningAgents(sessions), [sessions]);
  const trigger = useRef<HTMLButtonElement>(null);
  const id = useId();
  const { settings: { privacy } } = useSettings();
  const next = nextNeeds(waiting, focusedKey ?? null);
  const openRequest = (s: BoardSession) => {
    setOpen(false);
    onRequest?.({ provider: s.provider, id: s.id });
  };
  const count = t('agents.count', { n: agents.count });
  const activity = waiting.length ? `${count} · ${t('agents.waiting', { n: waiting.length })}` : count;
  return <AnchoredPopover className="agents-nav" open={open} onClose={() => setOpen(false)}>
    <IconButton ref={trigger} className="agents-button" data-running={agents.count > 0}
      aria-expanded={open} aria-controls={open ? id : undefined} aria-haspopup="dialog"
      label={activity} title={phoneMode() ? activity : `${t('agents.newSessionModel')} · ${activity}`} onClick={() => setOpen(v => !v)}>
      <Bot size={18} aria-hidden="true" />
      {/* One badge: requests waiting for an answer come first, else the running count (the label says both). */}
      {waiting.length > 0
        ? <b className="agents-count agents-waiting">{waiting.length > 99 ? '99+' : waiting.length}</b>
        : <b className="agents-count">{agents.count > 99 ? '99+' : agents.count}</b>}
    </IconButton>
    {open && <div id={id} className="agents-popover agents-main-popover" role="dialog" tabIndex={-1} aria-label={t('agents.title')}>
      {onRequest && next && <section className="agent-queue">
        <div className="agents-section-head"><strong>{t('agents.waiting', { n: waiting.length })}</strong>
          <button type="button" className="link-btn" onClick={() => openRequest(next)}>{t('agents.next')}</button></div>
        <ul className="agent-groups">{waiting.map(s => <li key={sessionKey(s)}>
          <AgentEntry title={maskEmails(s.title || t('sidebar.untitled'), privacy.mask || privacy.redactSecrets)}
            provider={s.provider} status="needs" elapsed={s.elapsed_seconds} onClick={() => openRequest(s)} />
        </li>)}</ul>
      </section>}
      <div className="agents-section-head"><strong>{t('agents.running')}</strong><span className="agents-section-count">{agents.count}</span></div>
      <AgentList agents={agents} onSelect={target => {
        setOpen(false);
        if (trigger.current) onOpen(target, trigger.current);
      }} />
      {!phoneMode() && <details className="agents-settings">
        <summary>{t('agents.defaults')}</summary>
        <div className="mc-scope"><SegmentedControl group="radiogroup" label={t('composer.model')} value={scope} onChange={setScope}
          options={[{ value: 'chat', label: t('agents.chatScope') }, { value: 'delegate', label: t('agents.delegateScope') }]} /></div>
        {scope === 'chat' ? <NewSessionModelPicker showLabel={false} /> : <DelegateModelPicker showLabel={false} />}
      </details>}
    </div>}
  </AnchoredPopover>;
}
