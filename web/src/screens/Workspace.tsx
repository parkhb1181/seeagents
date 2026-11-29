import { useCallback, useEffect, useMemo, useReducer, useRef, useState, type MouseEvent as ReactMouseEvent } from 'react';
import { AddAccountDialog, useDiscover } from '../components/AccountDialogs';
import { DropTarget, Pane, type DropZone, type PaneAccount } from '../components/Pane';
import { Sidebar } from '../components/Sidebar';
import { Mark, Skeleton, StateCard } from '../components/ui';
import { useT } from '../i18n';
import { accountName, pickWindows, rankedAccounts } from '../lib/format';
import { EMPTY_LAYOUT, MAX_PANES, layoutReducer, paneKey } from '../lib/layout';
import { parseOpenKey } from '../lib/route';
import { allSessions, byUrgency, folderOf, nextNeeds, sessionKey } from '../lib/status';
import { useData, useSettings } from '../state/app';
import type { AgentStatus, BoardSession, PaneRef } from '../types';

interface DragState {
  ref: PaneRef;
  title: string;
}

function Onboarding() {
  const { t } = useT();
  const discover = useDiscover();
  const [adding, setAdding] = useState(false);
  return (
    <div className="onboard">
      <Mark size={56} />
      <h1>{t('onboard.title')}</h1>
      <p>{t('onboard.body')}</p>
      <div className="btn-row">
        <button type="button" className="btn btn-primary btn-lg" disabled={discover.busy} onClick={discover.run}>
          {discover.busy ? t('common.loading') : t('onboard.detect')}
        </button>
        <button type="button" className="btn btn-lg" onClick={() => setAdding(true)}>
          {t('acct.add')}
        </button>
      </div>
      <p className={discover.result?.tone === 'error' ? 'inline-error' : 'muted'} role="status">
        {discover.result?.text}
      </p>
      <section className="onboard-explain" aria-label={t('onboard.readsTitle')}>
        <h2>{t('onboard.readsTitle')}</h2>
        <ul>
          <li>{t('onboard.reads1')}</li>
          <li>{t('onboard.reads2')}</li>
          <li>{t('onboard.reads3')}</li>
        </ul>
      </section>
      {adding && <AddAccountDialog onClose={() => setAdding(false)} />}
    </div>
  );
}

export function Workspace({ openParam }: { openParam: string | null }) {
  const { t } = useT();
  const { board, dashboard } = useData();
  const { settings, loaded, patch } = useSettings();
  const [layout, dispatch] = useReducer(layoutReducer, EMPTY_LAYOUT);
  const [restored, setRestored] = useState(false);
  const [drag, setDrag] = useState<DragState | null>(null);
  const [hover, setHover] = useState<{ index: number; zone: DropZone } | null>(null);
  const [announce, setAnnounce] = useState('');
  const searchRef = useRef<HTMLInputElement>(null);
  const ghostRef = useRef<HTMLDivElement>(null);
  const pendingDrag = useRef<{ session: BoardSession; x: number; y: number } | null>(null);
  const dragRef = useRef<DragState | null>(null);
  const hoverRef = useRef<{ index: number; zone: DropZone } | null>(null);
  const suppressClick = useRef(false);
  const autoOpened = useRef(false);
  const savedLayout = useRef('');
  const statuses = useRef(new Map<string, AgentStatus>());

  const sessions = useMemo(() => allSessions(board.data), [board.data]);
  const byKey = useMemo(() => new Map(sessions.map((s) => [sessionKey(s), s])), [sessions]);
  const focus = Math.min(layout.focus, Math.max(0, layout.panes.length - 1));
  const focusedRef: PaneRef | undefined = layout.panes[focus];
  const focusedKey = focusedRef ? paneKey(focusedRef) : null;

  // Restore the saved layout once settings are known.
  useEffect(() => {
    if (!loaded || restored) return;
    const saved = settings.layout;
    dispatch({
      type: 'restore',
      layout: settings.sessions.restoreLayout ? saved : { view: 'split', panes: [], focus: 0, sidebarOpen: saved.sidebarOpen },
    });
    savedLayout.current = JSON.stringify(saved);
    setRestored(true);
  }, [loaded, restored, settings]);

  // Persist layout changes (the settings store debounces the network write).
  useEffect(() => {
    if (!restored) return;
    const json = JSON.stringify(layout);
    if (json === savedLayout.current) return;
    savedLayout.current = json;
    patch({ layout });
  }, [layout, restored, patch]);

  // Deep link from the tray: #/?open=provider:id
  useEffect(() => {
    if (!restored || !openParam) return;
    const ref = parseOpenKey(openParam);
    if (ref) dispatch({ type: 'open', ref });
    // Consume the link and tell the router it is gone, so the same link works again
    // (a second notification for the same session must refocus it).
    history.replaceState(null, '', '#/');
    window.dispatchEvent(new Event('hashchange'));
  }, [restored, openParam]);

  // Nothing open yet: start with the most urgent session.
  useEffect(() => {
    if (!restored || autoOpened.current || sessions.length === 0) return;
    autoOpened.current = true;
    if (layout.panes.length === 0 && !openParam) {
      const first = byUrgency(sessions)[0];
      dispatch({ type: 'open', ref: { provider: first.provider, id: first.id } });
    }
  }, [restored, sessions, layout.panes.length, openParam]);

  // Politely announce status changes for screen readers.
  useEffect(() => {
    const changes: string[] = [];
    const seen = statuses.current;
    for (const s of sessions) {
      const key = sessionKey(s);
      const before = seen.get(key);
      if (before && before !== s.status) changes.push(`${folderOf(s)} · ${s.title}: ${t(`status.${s.status}`)}`);
      seen.set(key, s.status);
    }
    if (changes.length) setAnnounce(changes.join('. '));
  }, [sessions, t]);

  const paneNumbers = useMemo(
    () => new Map(layout.panes.map((p, i) => [paneKey(p), i + 1])),
    [layout.panes],
  );

  const open = useCallback((ref: PaneRef) => {
    if (suppressClick.current) return;
    dispatch({ type: 'open', ref });
  }, []);
  const openNew = useCallback(
    (ref: PaneRef) => {
      dispatch({ type: 'split', index: focus, ref });
    },
    [focus],
  );

  // ── drag a sidebar row onto a pane (mouse events, not HTML5 drag-and-drop) ──
  const onDragStart = useCallback((session: BoardSession, e: ReactMouseEvent) => {
    if (e.button !== 0) return;
    pendingDrag.current = { session, x: e.clientX, y: e.clientY };
  }, []);
  const setHoverZone = useCallback((value: { index: number; zone: DropZone } | null) => {
    hoverRef.current = value;
    setHover(value);
  }, []);
  const endDrag = useCallback(() => {
    pendingDrag.current = null;
    dragRef.current = null;
    hoverRef.current = null;
    setDrag(null);
    setHover(null);
  }, []);

  useEffect(() => {
    const onMove = (e: MouseEvent) => {
      const pending = pendingDrag.current;
      if (pending && !dragRef.current && Math.hypot(e.clientX - pending.x, e.clientY - pending.y) > 5) {
        const s = pending.session;
        dragRef.current = { ref: { provider: s.provider, id: s.id }, title: `${folderOf(s)} · ${s.title}` };
        setDrag(dragRef.current);
      }
      if (dragRef.current && ghostRef.current) {
        ghostRef.current.style.transform = `translate(${e.clientX + 12}px, ${e.clientY + 12}px)`;
      }
    };
    const onUp = () => {
      const active = dragRef.current;
      const target = hoverRef.current;
      if (active) {
        // The click that follows this mouseup must not also open the session.
        suppressClick.current = true;
        setTimeout(() => {
          suppressClick.current = false;
        }, 0);
        if (target?.zone === 'replace') dispatch({ type: 'replace', index: target.index, ref: active.ref });
        else if (target) dispatch({ type: 'split', index: target.index, ref: active.ref, side: target.zone });
      }
      endDrag();
    };
    window.addEventListener('mousemove', onMove);
    window.addEventListener('mouseup', onUp);
    window.addEventListener('blur', endDrag);
    return () => {
      window.removeEventListener('mousemove', onMove);
      window.removeEventListener('mouseup', onUp);
      window.removeEventListener('blur', endDrag);
    };
  }, [endDrag]);

  // ── keyboard shortcuts ──
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && dragRef.current) {
        endDrag();
        return;
      }
      if (!(e.ctrlKey || e.metaKey) || e.altKey) return;
      const key = e.key.toLowerCase();
      if (key === 'k' && !e.shiftKey) {
        e.preventDefault();
        dispatch({ type: 'sidebar', open: true });
        // The input may only mount on the next frame when the sidebar was closed.
        requestAnimationFrame(() => {
          searchRef.current?.focus();
          searchRef.current?.select();
        });
      } else if (e.key === '\\' || e.code === 'Backslash') {
        e.preventDefault();
        const active = document.activeElement as HTMLElement | null;
        const fromRow = active?.dataset?.sessionKey ? byKey.get(active.dataset.sessionKey) : undefined;
        const candidate = fromRow ?? byUrgency(sessions).find((s) => !paneNumbers.has(sessionKey(s)));
        if (candidate) openNew({ provider: candidate.provider, id: candidate.id });
      } else if (/^[1-4]$/.test(e.key) && !e.shiftKey) {
        const index = Number(e.key) - 1;
        if (index < layout.panes.length) {
          e.preventDefault();
          dispatch({ type: 'focus', index });
          requestAnimationFrame(() => document.querySelector<HTMLElement>(`[data-pane="${index}"]`)?.focus());
        }
      } else if (key === 'w' && !e.shiftKey) {
        if (layout.panes.length > 0) {
          e.preventDefault();
          dispatch({ type: 'close', index: focus });
        }
      } else if (key === 'u' && e.shiftKey) {
        e.preventDefault();
        const next = nextNeeds(sessions, focusedKey);
        if (next) dispatch({ type: 'open', ref: { provider: next.provider, id: next.id } });
        else setAnnounce(t('state.noNeeds'));
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [byKey, sessions, paneNumbers, layout.panes.length, focus, focusedKey, openNew, endDrag, t]);

  const accountFor = useCallback(
    (session: BoardSession | undefined): PaneAccount | null => {
      const data = dashboard.data;
      if (!data || !session) return null;
      const account = rankedAccounts(data.accounts, data.recommendations).find((a) => a.provider === session.provider);
      return account ? { name: accountName(account), five: pickWindows(account.windows).five?.remaining_percent ?? null } : null;
    },
    [dashboard.data],
  );

  const count = layout.panes.length;
  const dragOpenAlready = drag ? paneNumbers.has(paneKey(drag.ref)) : false;

  const renderPane = (ref: PaneRef, index: number) => {
    const session = byKey.get(paneKey(ref));
    return (
      <Pane
        key={paneKey(ref)}
        paneRef={ref}
        session={session}
        sessions={sessions}
        index={index}
        count={count}
        focused={index === focus}
        showDock
        showClose
        account={accountFor(session)}
        boardReady={Boolean(board.data)}
        drag={
          drag
            ? {
                canSplit: count < MAX_PANES || dragOpenAlready,
                hover: hover?.index === index ? hover.zone : null,
                onHover: (zone) => setHoverZone(zone ? { index, zone } : null),
              }
            : null
        }
        onFocus={() => dispatch({ type: 'focus', index })}
        onClose={() => dispatch({ type: 'close', index })}
        onSwitch={(next) => dispatch({ type: 'replace', index, ref: next })}
      />
    );
  };

  let main;
  if (!board.data && board.loading) {
    main = (
      <div className="center-state">
        <Skeleton lines={6} />
      </div>
    );
  } else if (!board.data && board.error) {
    main = (
      <div className="center-state">
        <StateCard tone="error" title={t('state.offlineTitle')} body={t('state.offlineBody')} action={{ label: t('common.retry'), onClick: board.refresh }} />
      </div>
    );
  } else if (sessions.length === 0 && dashboard.data && dashboard.data.accounts.length === 0) {
    main = <Onboarding />;
  } else if (sessions.length === 0 && count === 0) {
    main = (
      <div className="center-state">
        <StateCard title={t('state.emptyTitle')} body={t('state.emptyBody')} />
      </div>
    );
  } else if (count === 0) {
    main = (
      <div className="center-state pane-placeholder">
        {drag && (
          <DropTarget
            canSplit={false}
            hover={hover ? hover.zone : null}
            onHover={(zone) => setHoverZone(zone ? { index: 0, zone } : null)}
          />
        )}
        <StateCard title={t('state.pickTitle')} body={t('state.pickBody')} />
      </div>
    );
  } else {
    main = layout.panes.map(renderPane);
  }

  return (
    <div className={`app${drag ? ' dragging' : ''}`}>
      {board.error && board.data && (
        <p className="banner" role="status">
          {t('state.reconnecting')}
        </p>
      )}
      <div className="workspace">
        <Sidebar
            open={layout.sidebarOpen}
            onToggle={() => dispatch({ type: 'sidebar' })}
            sessions={sessions}
            loading={board.loading}
            paneNumbers={paneNumbers}
            focusedKey={focusedKey}
            focusNo={focus + 1}
            canSplit={count < MAX_PANES}
            hiddenDone={board.data?.hidden_done ?? 0}
            searchRef={searchRef}
            onOpen={open}
            onOpenNew={openNew}
            onDragStart={onDragStart}
          />
        <main id="main" className="panes">
          {main}
        </main>
      </div>
      <div className="sr-only" aria-live="polite" role="status">
        {announce}
      </div>
      {drag && (
        <div ref={ghostRef} className="drag-ghost" aria-hidden="true">
          {drag.title}
        </div>
      )}
    </div>
  );
}
