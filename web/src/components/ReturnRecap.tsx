import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { X } from 'lucide-react';
import { useT } from '../i18n';
import { approvalsFor } from '../lib/approvals';
import { phoneMode, phoneStorageKey } from '../lib/phone';
import { summarizeReturn, visitCursor, type RecapTarget, type ReturnSummary, type VisitCursor } from '../lib/returnSummary';
import { useLiveSelect, type LiveStore } from '../lib/useLive';
import type { BoardSession } from '../types';
import type { SessionEventsState } from './sessionEvents';
import { IconButton } from './common';

function subscribeFocus(notify: () => void) {
  window.addEventListener('focus', notify);
  window.addEventListener('blur', notify);
  return () => {
    window.removeEventListener('focus', notify);
    window.removeEventListener('blur', notify);
  };
}

function readCursor(key: string): VisitCursor | null {
  try {
    const value = JSON.parse(localStorage.getItem(key) ?? 'null');
    return value && Number.isSafeInteger(value.offset) && Number.isSafeInteger(value.index) &&
      typeof value.timestamp === 'string' ? value : null;
  } catch { return null; }
}

const windowFocused = () => document.hasFocus();
const serverFocused = () => false;

/** Freeze changes at the first fresh poll after returning, then checkpoint only while reading. */
export function ReturnRecap({ session, state, feed, reading, onReveal }: {
  session: BoardSession; state: SessionEventsState; feed: LiveStore; reading: boolean;
  onReveal: (target: RecapTarget) => void;
}) {
  const { t } = useT();
  const region = useRef<HTMLElement>(null);
  const focused = useSyncExternalStore(subscribeFocus, windowFocused, serverFocused);
  const active = reading && focused;
  const id = 'seeagents.visit.' + session.provider + ':' + session.id;
  const visit = useRef<{ key: string; cursor: VisitCursor | null; request: number; captured: boolean } | null>(null);
  const [summary, setSummary] = useState<ReturnSummary | null>(null);
  const approvals = useLiveSelect(feed, snap => approvalsFor(snap?.approvals, session.provider, session.id).length);
  const pending = approvals || (session.status === 'needs' ? 1 : 0);
  useEffect(() => {
    setSummary(null);
    if (!active) return;
    let key = id;
    try { if (phoneMode()) key = phoneStorageKey(key); } catch { /* optional storage */ }
    const cursor = readCursor(key);
    visit.current = { key, cursor, request: cursor ? state.verifyVisit?.() ?? 0 : 0, captured: false };
    return () => { visit.current = null; };
  }, [active, id, state.verifyVisit]);

  useEffect(() => {
    const current = visit.current;
    if (!current || !active || !state.synced || state.error || (state.verifiedThrough ?? 0) < current.request) return;
    if (!current.captured) {
      current.captured = true;
      if (current.cursor) setSummary(summarizeReturn(state.events, current.cursor, state.hasOlder || state.partial));
    }
    const next = visitCursor(state.events.at(-1));
    if (current.cursor?.offset === next.offset && current.cursor.index === next.index && current.cursor.timestamp === next.timestamp) return;
    current.cursor = next;
    try { localStorage.setItem(current.key, JSON.stringify(next)); } catch { /* optional storage */ }
  }, [active, id, state.events, state.hasOlder, state.partial, state.synced, state.verifiedThrough, state.error]);

  if (!active || !summary || !(summary.files || summary.failures || pending)) return null;
  const showRequest = () => {
    const card = region.current?.closest('.pane')?.querySelector<HTMLElement>('.composer .needs-card');
    if (card) {
      card.tabIndex = -1;
      card.focus({ preventScroll: true });
      card.scrollIntoView({ block: 'nearest' });
    }
  };
  // Floats over the top of the conversation (see .pane-overlay), so appearing on return
  // or disappearing when the window loses focus does not move it.
  return <div className="pane-overlay"><aside className="return-recap" ref={region} aria-label={t('agents.returnTitle')}>
    <strong>{t('agents.returnTitle')}</strong>
    {summary.partial && <small>{t('agents.returnPartial')}</small>}
    {summary.fileTarget && <button type="button" className="link-btn" onClick={() => onReveal({ ...summary.fileTarget! })}>{t('agents.files', { n: summary.files })}</button>}
    {summary.failureTarget && <button type="button" className="link-btn" onClick={() => onReveal({ ...summary.failureTarget! })}>{t('agents.failures', { n: summary.failures })}</button>}
    {pending > 0 && <button type="button" className="link-btn" onClick={showRequest}>{t('agents.waiting', { n: pending })}</button>}
    <IconButton className="icon-sm" label={t('common.close')} onClick={() => setSummary(null)}><X size={13} aria-hidden="true" /></IconButton>
  </aside></div>;
}
