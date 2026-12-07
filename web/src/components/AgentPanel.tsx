import { useLayoutEffect, useRef, useState } from 'react';
import { X } from 'lucide-react';
import { useT } from '../i18n';
import { fmtDuration, maskEmails } from '../lib/format';
import { providerOfModel, sessionKey } from '../lib/status';
import { useDocumentVisible, useFollowLive, useLiveSelect, useLiveStore } from '../lib/useLive';
import { useSettings } from '../state/app';
import type { BoardSession, PaneRef } from '../types';
import { subagentName, type AgentTarget } from './AgentsButton';
import { IconButton } from './common';
import { useSessionEvents } from './sessionEvents';
import { SubagentDetails } from './SubagentDetails';
import { Transcript } from './Transcript';
import { ProviderMark, StatusDot } from './ui';

function SessionConversation({ target, session }: { target: PaneRef; session?: BoardSession }) {
  const visible = useDocumentVisible();
  const { settings, redactApplied } = useSettings();
  const feed = useLiveStore(sessionKey(target), redactApplied ?? settings.privacy.redactSecrets);
  const streaming = useLiveSelect(feed, snap => Boolean(snap?.running));
  const running = session?.status === 'running' || streaming;
  const state = useSessionEvents(target, true, visible, running);
  const reconnect = useFollowLive(feed, target.provider, target.id, visible && Boolean(session?.managed || state.activeRun), state.refresh, true, visible);
  return <Transcript state={state} live={running} changesOnly={false} feed={feed} reconnect={reconnect} provider={target.provider} />;
}

export function AgentPanel({ target, session, onClose }: {
  target: AgentTarget; session?: BoardSession; onClose: () => void;
}) {
  const { t, lang } = useT();
  const { settings: { privacy } } = useSettings();
  const panel = useRef<HTMLElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const [width, setWidth] = useState(360);
  const [maxWidth, setMaxWidth] = useState(680);
  const visibleWidth = Math.min(width, maxWidth);
  const drag = useRef<{ x: number; width: number } | null>(null);
  const sub = session?.subagents.find(s => s.agent_id === target.agentId);
  const agent = target.agentId ? sub : session;
  const name = target.agentId ? (sub ? subagentName(sub) : target.agentId) : session?.title || t('sidebar.untitled');
  const provider = providerOfModel(sub?.model, target.provider);
  useLayoutEffect(() => {
    const node = panel.current;
    const workspace = node?.parentElement;
    if (!node || !workspace) return;
    const sync = () => {
      if (!workspace.clientWidth) return;
      const overlay = getComputedStyle(node).position === 'absolute';
      setMaxWidth(Math.min(680, Math.floor(workspace.clientWidth / (overlay ? 1 : 2))));
    };
    sync();
    const observer = new ResizeObserver(sync);
    observer.observe(workspace);
    return () => observer.disconnect();
  }, []);
  const resize = (desired: number) => setWidth(Math.min(maxWidth, Math.max(280, Math.round(desired))));
  useLayoutEffect(() => { close.current?.focus({ preventScroll: true }); }, [target]);
  return <aside ref={panel} className="agent-panel" aria-label={t('agents.title')}
    style={{ width: visibleWidth }}
    onKeyDown={e => {
      const closeShortcut = (e.metaKey || e.ctrlKey) && !e.shiftKey && e.key.toLowerCase() === 'w';
      if ((e.key === 'Escape' || closeShortcut) && !e.defaultPrevented && !e.nativeEvent.isComposing) {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }
    }}>
    <div className="agent-resize" role="separator" aria-orientation="vertical" aria-label={t('agents.resize')}
      aria-valuemin={Math.min(280, maxWidth)} aria-valuemax={maxWidth} aria-valuenow={visibleWidth}
      tabIndex={0} onPointerDown={e => {
        if (e.button !== 0 || !panel.current) return;
        e.preventDefault();
        e.currentTarget.setPointerCapture(e.pointerId);
        drag.current = { x: e.clientX, width: panel.current.getBoundingClientRect().width };
      }}
      onPointerMove={e => { if (drag.current) resize(drag.current.width + drag.current.x - e.clientX); }}
      onLostPointerCapture={() => { drag.current = null; }}
      onDoubleClick={() => setWidth(360)}
      onKeyDown={e => {
        if (!panel.current || !['ArrowLeft', 'ArrowRight', 'Home'].includes(e.key)) return;
        e.preventDefault();
        if (e.key === 'Home') setWidth(360);
        else resize(panel.current.getBoundingClientRect().width + (e.key === 'ArrowLeft' ? 24 : -24));
      }} />
    <header className="agent-panel-head">
      <ProviderMark provider={provider} title={provider} size={19} />
      <div className="agent-panel-heading">
        <h2>{maskEmails(name, privacy.mask || privacy.redactSecrets)}</h2>
        {agent && <span className="agent-panel-meta">
          <StatusDot status={agent.status} size={7} /> {t(`status.${agent.status}`)} · {fmtDuration(agent.elapsed_seconds, lang)}
        </span>}
      </div>
      <IconButton ref={close} label={t('common.close')} onClick={onClose}><X size={17} aria-hidden="true" /></IconButton>
    </header>
    {target.agentId
      ? <SubagentDetails key={JSON.stringify([target.provider, target.id, target.agentId])}
          provider={target.provider} sessionId={target.id} agentId={target.agentId} sub={sub} />
      : <SessionConversation key={sessionKey(target)} target={target} session={session} />}
  </aside>;
}
