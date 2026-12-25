import { InlineError, Button, IconButton } from './common';
import { Suspense, lazy, useCallback, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type PointerEvent as ReactPointerEvent } from 'react';
import { ChevronDown, X } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { errorText } from '../lib/apiError';
import { sessionTermId } from '../lib/terminals';
import type { PaneRef } from '../types';
import { Skeleton } from './ui';
import './tabs.css';

const TerminalPanel = lazy(() => import('./TerminalPanel').then((m) => ({ default: m.TerminalPanel })));

const HEIGHT_KEY = 'seeagents.terminalDrawerHeight';
const MIN_HEIGHT = 120;
export function drawerMax(paneHeight: number): number {
  return Math.max(0, Math.min(paneHeight * 0.45, Math.max(MIN_HEIGHT, paneHeight - 160)));
}

function savedHeight(): number {
  try {
    const n = Number(localStorage.getItem(HEIGHT_KEY));
    return Number.isFinite(n) && n >= MIN_HEIGHT ? n : 260;
  } catch {
    return 260;
  }
}

/**
 * The session folder's terminal, folded out under the conversation (which stays
 * visible). Folding it away keeps the shell running; the × ends it.
 */
export function TerminalDrawer({ pane, launchNative, native, queued, onNativeSent, onNativeGone, onCollapse }: {
  pane: PaneRef;
  launchNative: boolean;
  native?: string;
  queued: boolean;
  onNativeSent: () => void;
  /** The CLI ended meanwhile: return the command to the queue or composer. */
  onNativeGone: () => void;
  onCollapse: (ended?: boolean) => void;
}) {
  const { t } = useT();
  const [height, setHeight] = useState(savedHeight);
  const termId = useRef<string | null>(null);
  /** Ended before the server named the terminal: close it as soon as it does. */
  const endedEarly = useRef(false);
  const box = useRef<HTMLDivElement>(null);
  const [attachedNative, setAttachedNative] = useState<boolean>();
  const [connectError, setConnectError] = useState('');
  const connect = useCallback(
    (reopen: boolean) => {
      const start = reopen ? (attachedNative ?? launchNative) : launchNative && !termId.current;
      return (start ? api.nativeTerminal(pane.provider, pane.id) : api.terminalTicket(pane.provider, pane.id)).then((r) => {
        setConnectError('');
        setAttachedNative(Boolean(r.term?.startsWith('native-')));
        if (r.term) termId.current = r.term;
        if (r.term && endedEarly.current) void api.closeTerminal(r.term).catch(() => undefined);
        return r;
      }).catch(error => { setConnectError(errorText(t, error)); throw error; });
    },
    [pane.provider, pane.id, launchNative, attachedNative, t],
  );
  useEffect(() => { if (native && attachedNative === false) onNativeGone(); }, [native, attachedNative]);
  useEffect(() => {
    try {
      localStorage.setItem(HEIGHT_KEY, String(Math.round(height)));
    } catch {
      /* per-browser convenience only */
    }
  }, [height]);

  // Account for the actual chrome (including a wrapping composer). A fixed
  // percentage alone can leave zero transcript space in a stacked pane.
  const availableHeight = (paneEl: Element) => {
    const chrome = Array.from(paneEl.children).filter((child) =>
      child.matches('.pane-head, .pane-notice, .composer, .limit-banner, .pane-ask'));
    const used = chrome.reduce((sum, child) => sum + child.getBoundingClientRect().height, 0);
    return Math.max(0, Math.min(drawerMax(paneEl.getBoundingClientRect().height), paneEl.getBoundingClientRect().height - used - 48));
  };
  useLayoutEffect(() => {
    const el = box.current;
    const paneEl = el?.closest('.pane');
    if (!el || !paneEl) return;
    const fit = () => el.style.setProperty('--drawer-room', availableHeight(paneEl) + 'px');
    fit();
    const observer = new ResizeObserver(fit);
    const watch = () => {
      observer.disconnect();
      observer.observe(paneEl);
      Array.from(paneEl.children).filter(child => child !== el && !child.matches('.tx-wrap')).forEach(child => observer.observe(child));
      fit();
    };
    const children = new MutationObserver(watch);
    children.observe(paneEl, { childList: true });
    watch();
    return () => { children.disconnect(); observer.disconnect(); };
  }, []);

  const [ending, setEnding] = useState(false);
  const [endError, setEndError] = useState<string | null>(null);
  const end = async () => {
    if (ending) return;
    setEnding(true);
    setEndError(null);
    try {
      if (!termId.current && (launchNative || !connectError)) { endedEarly.current = true; onCollapse(true); return; }
      await api.closeTerminal(termId.current ?? sessionTermId(pane.provider, pane.id));
      onCollapse(true);
    } catch (error) {
      setEndError(t('terminal.endFailed', { msg: error instanceof Error ? error.message : String(error) }));
    } finally {
      setEnding(false);
    }
  };

  // Drag the top edge to change the height (the pane keeps at least ~160px for the conversation).
  const onGrip = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    const el = box.current;
    const paneEl = el?.closest('.pane') as HTMLElement | null;
    if (!el || !paneEl) return;
    e.preventDefault();
    const startY = e.clientY;
    const start = el.getBoundingClientRect().height;
    const max = availableHeight(paneEl);
    const target = e.currentTarget;
    target.setPointerCapture(e.pointerId);
    const move = (ev: PointerEvent) => setHeight(Math.min(max, Math.max(Math.min(MIN_HEIGHT, max), start + startY - ev.clientY)));
    const up = () => {
      target.removeEventListener('pointermove', move);
      target.removeEventListener('pointerup', up);
      target.removeEventListener('pointercancel', up);
    };
    target.addEventListener('pointermove', move);
    target.addEventListener('pointerup', up);
    target.addEventListener('pointercancel', up);
  };
  const onGripKey = (e: ReactKeyboardEvent) => {
    if (e.key !== 'ArrowUp' && e.key !== 'ArrowDown') return;
    const el = box.current;
    const paneEl = el?.closest('.pane');
    if (!el || !paneEl) return;
    const max = availableHeight(paneEl);
    const current = el.getBoundingClientRect().height;
    setHeight(Math.min(max, Math.max(Math.min(MIN_HEIGHT, max), current + (e.key === 'ArrowUp' ? 24 : -24))));
    e.preventDefault();
  };

  return (
    <div ref={box} className="terminal-drawer" style={{ height }}>
      <div
        className="terminal-grip"
        role="separator"
        aria-orientation="horizontal"
        aria-label={t('terminal.resize')}
        tabIndex={0}
        onPointerDown={onGrip}
        onKeyDown={onGripKey}
      />
      {connectError && <InlineError>{connectError}</InlineError>}
      {endError && <InlineError as="div">
        {endError} <Button type="button" small onClick={end}>{t('common.retry')}</Button>
      </InlineError>}
      <Suspense fallback={<Skeleton lines={2} />}>
        <TerminalPanel
          connect={connect}
          connKey={`${pane.provider}:${pane.id}`}
          nativeCommand={attachedNative ? native : undefined} queued={queued} onNativeSent={onNativeSent}
          resume={(attachedNative ?? launchNative) ? undefined : pane}
          actions={
            <>
              <IconButton label={t('terminal.collapse')} onClick={() => onCollapse()}>
                <ChevronDown size={16} aria-hidden="true" />
              </IconButton>
              <IconButton label={t('terminal.end')} disabled={ending} onClick={end}>
                <X size={16} aria-hidden="true" />
              </IconButton>
            </>
          }
        />
      </Suspense>
    </div>
  );
}
