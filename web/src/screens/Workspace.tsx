import { keepScroll } from '../lib/transcriptScroll';
import { useDocumentVisible, useWindowFocused } from '../lib/useLive';
import { useNarrowScreen } from '../lib/phoneViewport';
import { conversationMap, headsOnly, type ConversationLink } from '../lib/conversations';
import { usePoll, refreshErrorStatus } from '../lib/poll';
import { Suspense, lazy, useCallback, useEffect, useId, useLayoutEffect, useMemo, useReducer, useRef, useState, type CSSProperties, type ReactNode, type MouseEvent as ReactMouseEvent } from 'react';
import { createPortal } from 'react-dom';
import { DISMISS_MENUS } from '../components/Menu';
import { AddAccountDialog, useDiscover } from '../components/AccountDialogs';
import { Pane, type PaneMoves } from '../components/Pane';
import { TabStrip } from '../components/TabStrip';
import { TerminalPane } from '../components/TerminalPane';
import { discardLayoutTerminals, folderName, isTerminal, setDrawerOpen, type TerminalState } from '../lib/terminals';
import { dropTargetAt, previewBox, type DropRect, type DropZone } from '../lib/dropZone';
import type { AgentTarget, OpenAgent } from '../components/AgentsButton';
import { AgentPanel } from '../components/AgentPanel';
import { Sidebar } from '../components/Sidebar';
import { FindSession } from '../components/FindSession';
import { CommandPalette, isPaletteKey, PALETTE_KEY } from '../components/CommandPalette';
import { ShortcutsDialog, hasWorkspaceModifier, isHelpKey, isNextNeedsKey } from '../components/Shortcuts';
import { RecoveryNotice } from '../components/RecoveryNotice';
import { ApprovalsBar, initialPhoneNotices, NoticesBar } from '../components/Phone';
import { shownInPane } from '../lib/approvals';
import type { LibraryView } from '../components/LibraryNav';
import { saveDraft } from '../lib/composerDraft';
import { queueEntries } from '../lib/sessionQueue';
import { clearNewSessionDraft, draftHasWork, isDraftPane, newDraftPane, setDraftFolder } from '../lib/draftPane';
import { focusedFolder, newSessionDefaults } from '../lib/newSessionDefaults';
import { columnsThatFit, splitterWidth, visibleColumns } from '../lib/paneWindow';
import { carryDraft } from '../lib/handoffCarry';
import { maskEmails } from '../lib/format';
import type { ApprovalOrigin } from '../components/Approvals';
import { usePaneLimit } from '../lib/displayPanes';
import { phoneMode } from '../lib/phone';
import { Splitter, drawnSizes } from '../components/Splitter';
import { Skeleton, StateCard } from '../components/ui';
import { Button } from '../components/common';
import { useT } from '../i18n';
import { EMPTY_LAYOUT, besideIndex, columnsOf, reduceLayout, paneKey, phoneLayout, startsWithoutLayout, type LayoutAction, type SplitSide } from '../lib/layout';
import { parseHash, parseOpenKey, soloHash } from '../lib/route';
import { api, ApiError } from '../api';
import { allSessions, byUrgency, folderOf, isListed, isUnseen, nextNeeds, sessionKey } from '../lib/status';
import { useData, useSessionMeta, useSettings } from '../state/app';
import { NOT_APPLIED } from '../state/settings';
import type { AgentStatus, Approval, BoardProvider, BoardSession, LayoutPane, NoticesPage, PaneRef, MessageTarget } from '../types';

const Mobile = lazy(() => import('./Mobile').then(m => ({ default: m.Mobile })));
const Accounts = lazy(() => import('./Accounts').then(m => ({ default: m.Accounts })));
const LibraryPanel = lazy(() => import('../components/Library').then((m) => ({ default: m.LibraryPanel })));
const NewSessionPane = lazy(() => import('../components/NewSessionDialog').then(m => ({ default: m.NewSessionPane })));

interface DragState {
  ref: LayoutPane;
  title: string;
}

interface Hit {
  index: number;
  zone: DropZone;
  rect: DropRect;
}

/** Scrolled boxes inside the panes whose place a pane move must not lose. */
const KEPT_SCROLLERS = '.tx, .xterm-viewport';

// Keep each pane's React tree and portal host together as it moves between columns.
function MountedPane({ slotId, children }: { slotId: string; children: ReactNode }) {
  const [host] = useState(() => {
    const element = document.createElement('div');
    element.style.display = 'contents';
    return element;
  });
  const [restoreScroll] = useState(() => keepScroll(host));
  const [ready, setReady] = useState(false);
  useLayoutEffect(() => {
    const slot = document.getElementById(slotId);
    if (slot && host.parentNode !== slot) {
      slot.appendChild(host);
      restoreScroll();
      setReady(true);
    }
  });
  useLayoutEffect(() => () => host.remove(), [host]);
  return ready && createPortal(children, host);
}

const AGENT_NAMES = { claude: 'Claude Code', codex: 'Codex', antigravity: 'Antigravity' };
const INSTALL_GUIDES = [['Claude Code', 'https://code.claude.com/docs/en/setup'], ['Codex', 'https://developers.openai.com/codex/cli'], ['Antigravity', 'https://antigravity.google/docs/getting-started/?tab=cli']] as const;

export function Onboarding({ count, onNew, onFind }: { count: number; onNew: () => void; onFind: () => void }) {
  const { t } = useT();
  const { meta } = useSettings();
  const installed = meta?.installed;
  const none = installed?.length === 0;
  const discover = useDiscover();
  const [adding, setAdding] = useState(false);
  return (
    <div className="onboard">
      <h1>{t('onboard.title')}</h1>
      <dl>
        {!!installed && <div>
          <dt>{t('onboard.agents')}</dt>
          <dd>{none ? t('onboard.agentsNone') : installed.map(p => AGENT_NAMES[p]).join(', ')}</dd>
          {none && <dd className="btn-row">
            {INSTALL_GUIDES.map(([name, url]) => (
              <a key={name} className="btn" href={url} target="_blank" rel="noopener noreferrer">{t('onboard.cliGuide', { name })}</a>
            ))}
          </dd>}
        </div>}
        <div>
          <dt>{t('onboard.sessions')}</dt>
          <dd>{count ? t('onboard.sessionsSome', { n: count }) : t('onboard.sessionsNone')}</dd>
          <dd className="btn-row">
            <button type="button" className="btn" onClick={onFind}>{t('findSession.open')}</button>
            <button type="button" className="btn" onClick={onNew}>{t('library.newSession')}</button>
          </dd>
        </div>
        <div>
          <dt>{t('onboard.quota')}</dt>
          <dd>{t('onboard.quotaNone')}</dd>
          <dd className="btn-row">
            <button type="button" className="btn" disabled={discover.busy} onClick={discover.run}>
              {discover.busy ? t('common.loading') : t('onboard.detect')}
            </button>
            <button type="button" className="btn" onClick={() => setAdding(true)}>{t('acct.add')}</button>
          </dd>
          <dd className={discover.result?.tone === 'error' ? 'inline-error' : 'muted'} style={{ whiteSpace: 'pre-line' }} role="status">
            {discover.result?.text}
          </dd>
        </div>
      </dl>
      <details className="onboard-explain">
        <summary>{t('onboard.readsTitle')}</summary>
        <ul>
          <li>{t('onboard.reads1')}</li>
          <li>{t('onboard.reads2')}</li>
          <li>{t('onboard.reads3')}</li>
        </ul>
      </details>
      {adding && <AddAccountDialog onClose={() => setAdding(false)} />}
    </div>
  );
}

let workspacePainted = false;

/** A pane that must not make room for another: what was written there, or waits to be sent. */
const holdsWork = (pane: LayoutPane) => isDraftPane(pane) ? draftHasWork(pane.id)
  : !phoneMode() && !isTerminal(pane) && queueEntries(paneKey(pane)).length > 0;

export function Workspace({ openParam, solo = null, accountsOpen = false, mobileOpen = false }: { openParam: string | null; solo?: string | null; accountsOpen?: boolean; mobileOpen?: boolean }) {
  const { t } = useT();
  const { board, dashboard } = useData();
  const { settings, meta: computer, loaded, patch, saveError } = useSettings();
  const narrow = useNarrowScreen();
  const phone = phoneMode();
  const handoffs = usePoll(api.conversationLinks, 15_000, { enabled: !phone, pauseWhenHidden: true });
  const conversations = useMemo(() => conversationMap(handoffs.data ?? []), [handoffs.data]);
  const linksRef = useRef<ConversationLink[]>([]);
  linksRef.current = handoffs.data ?? [];
  const recordHandoff = useCallback((link: ConversationLink) => {
    const links = linksRef.current.filter(l => sessionKey(l.from) !== sessionKey(link.from)).concat(link);
    linksRef.current = links;
    handoffs.set(links);
    handoffs.refresh();
  }, [handoffs.set, handoffs.refresh]);
  const paneLimit = usePaneLimit(phone);
  const reducer = useMemo(() => reduceLayout.bind(null, paneLimit), [paneLimit]);
  const [layout, dispatch] = useReducer(reducer, EMPTY_LAYOUT);
  const [terminalStates, setTerminalStates] = useState<Record<string, TerminalState>>({});
  const reportTerminal = useCallback((id: string, state: TerminalState) => setTerminalStates((prev) => prev[id] === state ? prev : { ...prev, [id]: state }), []);
  const [restored, setRestored] = useState(false);
  const [initialApprovals, setInitialApprovals] = useState<Approval[] | null | undefined>(null);
  const [initialNotices, setInitialNotices] = useState<NoticesPage | null | undefined>(() => phoneMode() ? null : undefined);
  const [startupExpired, setStartupExpired] = useState(false);
  // Only the first workspace of the page waits for data: coming back from Settings
  // remounts it, and a skeleton there would flash the whole workspace.
  const startupPainted = useRef(workspacePainted);
  useEffect(() => {
    let active = true;
    api.getApprovals().then(
      (list) => { if (active) setInitialApprovals(list); },
      () => { if (active) setInitialApprovals(undefined); },
    );
    if (phoneMode()) initialPhoneNotices().then(
      (page) => { if (active) setInitialNotices(page); },
      () => { if (active) setInitialNotices(undefined); },
    );
    // Remain usable on a slow/offline server; this is only the first paint.
    const timer = setTimeout(() => setStartupExpired(true), 1200);
    return () => { active = false; clearTimeout(timer); };
  }, []);
  const [drag, setDrag] = useState<DragState | null>(null);
  const [agentTarget, setAgentTarget] = useState<AgentTarget | null>(null);
  const agentTrigger = useRef<HTMLButtonElement | null>(null);
  const openAgent = useCallback<OpenAgent>((target, trigger) => {
    agentTrigger.current = trigger;
    setAgentTarget(target);
  }, []);
  const closeAgent = useCallback(() => {
    setAgentTarget(null);
    agentTrigger.current?.focus({ preventScroll: true });
  }, []);
  const [selectedLibrary, selectLibrary] = useState<LibraryView | null>(null);
  const libraryView = accountsOpen ? 'accounts' : mobileOpen ? 'mobile' : selectedLibrary;
  const setLibraryView = useCallback((next: LibraryView | null) => {
    if (['accounts', 'mobile'].includes(parseHash(location.hash).name)) location.hash = '#/';
    selectLibrary(next);
  }, []);
  useEffect(() => {
    if (restored && (accountsOpen || mobileOpen) && narrow) dispatch({ type: 'sidebar', open: false });
  }, [accountsOpen, mobileOpen, narrow, restored]);
  const [palette, setPalette] = useState(false);
  const [finding, setFinding] = useState(false);
  const [announce, setAnnounce] = useState('');
  const [keysHelp, setKeysHelp] = useState(false);
  const searchRef = useRef<HTMLInputElement>(null);
  const panesRef = useRef<HTMLDivElement>(null);
  const [panesWidth, setPanesWidth] = useState(0);
  const windowStart = useRef(0);
  const ghostRef = useRef<HTMLDivElement>(null);
  // The drop preview is moved through these refs, never through React state:
  // pointer moves over the panes do not render anything.
  const previewRef = useRef<HTMLDivElement>(null);
  const previewLabel = useRef<HTMLSpanElement>(null);
  const pendingDrag = useRef<(DragState & { x: number; y: number }) | null>(null);
  const dragRef = useRef<DragState | null>(null);
  const hoverRef = useRef<Hit | null>(null);
  const suppressClick = useRef(false);
  const layoutRef = useRef(layout);
  layoutRef.current = layout;
  const tRef = useRef(t);
  tRef.current = t;
  // Scroll positions taken just before panes move, put back once they have.
  const keptScroll = useRef<Map<HTMLElement, number> | null>(null);
  const autoOpened = useRef(false);
  const savedLayout = useRef('');
  const restoredOnce = useRef(false);
  const statuses = useRef(new Map<string, AgentStatus>());

  const { meta, update: updateMeta, baseline } = useSessionMeta();
  // A name given in SeeAgents (right-click → Rename) replaces the first request everywhere.
  // Renamed copies are kept per board object, so an unchanged session stays the same
  // object across polls and its pane and row skip rendering.
  const titled = useRef(new WeakMap<BoardSession, BoardSession>());
  const sessions = useMemo(
    () =>
      headsOnly(allSessions(board.data), conversations).map((s) => {
        // The server already names a switched conversation by the title kept with its link.
        const title = meta[sessionKey(s)]?.title?.trim();
        if (!title) return s;
        const kept = titled.current.get(s);
        if (kept && kept.title === title) return kept;
        const copy = { ...s, title };
        titled.current.set(s, copy);
        return copy;
      }),
    [board.data, meta, conversations],
  );
  const activeSessions = useMemo(() => sessions.filter(s => isListed(s, { sessionMeta: meta, sidebarFolders: settings.sidebarFolders })), [sessions, meta, settings.sidebarFolders]);
  const needsLogin = !phone && board.error instanceof ApiError && board.error.status === 401;
  const sessionsRef = useRef(sessions);
  sessionsRef.current = sessions;
  const getSessions = useCallback(() => sessionsRef.current, []);
  const byKey = useMemo(() => new Map(sessions.map((s) => [sessionKey(s), s])), [sessions]);
  /** Project folders of recent sessions, most recent first: suggestions for new sessions. */
  const folders = useMemo(() => {
    const seen = new Set<string>();
    return [...sessions]
      .sort((a, b) => (b.updated_at ?? '').localeCompare(a.updated_at ?? ''))
      .map((s) => s.cwd)
      .filter((c): c is string => !!c && !seen.has(c) && !!seen.add(c));
  }, [sessions]);
  const focus = Math.min(layout.focus, Math.max(0, layout.panes.length - 1));
  const focusedRef: LayoutPane | undefined = layout.panes[focus];
  const focusedKey = focusedRef ? paneKey(focusedRef) : null;
  // Selecting the focused pane again leaves the layout unchanged.
  const [reselection, revealFocused] = useReducer(n => n + 1, 0);

  useLayoutEffect(() => {
    const strip = panesRef.current;
    const pane = strip?.querySelector<HTMLElement>('.pane.focused');
    if (!strip || !pane || !strip.clientWidth) return;
    const bounds = strip.getBoundingClientRect();
    const cell = pane.getBoundingClientRect();
    if (!narrow) {
      if (cell.left < bounds.left) strip.scrollLeft += cell.left - bounds.left;
      else if (cell.right > bounds.right) strip.scrollLeft += cell.right - bounds.right;
    }
    const column = pane.closest<HTMLElement>('.pane-col');
    if (column && column.scrollHeight > column.clientHeight) {
      const col = column.getBoundingClientRect();
      if (cell.top < col.top) column.scrollTop += cell.top - col.top;
      else if (cell.bottom > col.bottom) column.scrollTop += cell.bottom - col.bottom;
    }
  }, [focus, reselection, layout.panes, layout.sidebarOpen, narrow, libraryView, restored, board.loading, dashboard.loading, initialApprovals, initialNotices, startupExpired]);

  // The split's width, for the columns that fit. The element mounts after the startup skeleton.
  const sizing = useRef<{ el: HTMLElement; observer: ResizeObserver } | null>(null);
  useLayoutEffect(() => {
    const el = panesRef.current;
    if (!el || sizing.current?.el === el || typeof ResizeObserver === 'undefined') return;
    sizing.current?.observer.disconnect();
    // Hidden (a library view is open): keep the last width.
    const measure = () => { if (el.clientWidth > 0) setPanesWidth(el.clientWidth); };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    sizing.current = { el, observer };
  });
  useEffect(() => () => sizing.current?.observer.disconnect(), []);

  // Looking at a finished session in the focused pane marks it seen (blue dot → grey ring).
  // Keyed on the finish time only, so "Mark as unread" on the open session sticks.
  const focusedSession = focusedKey ? byKey.get(focusedKey) : undefined;
  const visible = useDocumentVisible();
  const windowFocused = useWindowFocused();
  const starting = !startupPainted.current && !startupExpired &&
    (!restored || board.loading || dashboard.loading || initialApprovals === null || initialNotices === null);
  const covered = !solo && narrow && layout.sidebarOpen;
  const [onScreen, setOnScreen] = useState<string | null>(null);
  const observePane = useCallback((pane: HTMLElement | null) => {
    if (!pane || typeof IntersectionObserver === 'undefined') return;
    // Include clipping by the scrolling column. Edge contact alone has zero area.
    const observer = new IntersectionObserver(entries => {
      const { isIntersecting, intersectionRect } = entries[entries.length - 1];
      setOnScreen(isIntersecting && intersectionRect.width > 0 && intersectionRect.height > 0 ? focusedKey : null);
    }, { threshold: Number.EPSILON });
    observer.observe(pane);
    return () => { observer.disconnect(); setOnScreen(null); };
  }, [focusedKey]);
  const reading = visible && windowFocused && !starting && !libraryView && !covered && onScreen === focusedKey;
  const seenFor = useRef<string | null>(null);
  const metaRef = useRef(meta);
  metaRef.current = meta;
  useEffect(() => {
    if (!focusedSession || focusedSession.status !== 'done') {
      seenFor.current = null;
      return;
    }
    if (!reading) return;
    const key = sessionKey(focusedSession);
    const mark = `${key}@${focusedSession.updated_at}`;
    if (seenFor.current === mark) return;
    seenFor.current = mark;
    if (isUnseen(focusedSession, metaRef.current[key], baseline)) {
      updateMeta(key, { unread: false, seenAt: new Date().toISOString() });
    }
  }, [focusedSession, baseline, updateMeta, reading, reselection]);

  // Restore before paint, so a saved rail does not flash as a full sidebar.
  useLayoutEffect(() => {
    if (!loaded || restored || restoredOnce.current) return;
    restoredOnce.current = true;
    if (solo) {
      const ref = parseOpenKey(solo);
      dispatch({ type: 'restore', layout: { view: 'split', panes: ref ? [ref] : [], focus: 0, sidebarOpen: false } });
      setRestored(true);
      return;
    }
    const saved = settings.layout;
    const remote = phoneMode();
    const empty = startsWithoutLayout(settings.sessions.restoreLayout);
    if (empty) {
      discardLayoutTerminals(saved.panes, remote, api.closeTerminal);
    }
    const restoredLayout = remote ? phoneLayout(saved) : saved;
    dispatch({
      type: 'restore',
      layout: empty ? { view: 'split', panes: [], focus: 0, sidebarOpen: saved.sidebarOpen } : restoredLayout,
    });
    savedLayout.current = JSON.stringify(saved);
    setRestored(true);
  }, [loaded, restored, settings, solo]);

  // Persist layout changes (the settings store debounces the network write).
  useEffect(() => {
    // A window of its own (dragged out) keeps its layout to itself.
    if (!restored || solo) return;
    const json = JSON.stringify(layout);
    if (json === savedLayout.current) return;
    savedLayout.current = json;
    // Settings patches merge, so equal widths are sent as [] to clear custom ones.
    patch({ layout: { ...layout, sizes: layout.sizes ?? [], rows: layout.rows ?? [], heights: layout.heights ?? [] } });
  }, [layout, restored, patch, solo]);

  // Removing a dedicated terminal tab ends its shell; switching focus, hiding the workspace or
  // reloading does not. Use the committed layout so moving/swapping tabs is safe.
  const previousPanes = useRef<LayoutPane[]>([]);
  useEffect(() => {
    if (!restored) return;
    const kept = new Set(layout.panes.map(paneKey));
    for (const pane of previousPanes.current) {
      if (kept.has(paneKey(pane)) || phoneMode()) continue;
      if (isDraftPane(pane)) { clearNewSessionDraft(pane.id); continue; }
      if (isTerminal(pane)) {
        setTerminalStates((prev) => {
          const next = { ...prev };
          delete next[pane.id];
          return next;
        });
        api.closeTerminal(pane.id).catch(() => undefined);
      } else {
        setDrawerOpen(paneKey(pane), false);
      }
    }
    previousPanes.current = layout.panes;
  }, [restored, layout.panes]);

  // Nothing open yet: start with the most urgent session before painting a placeholder.
  useLayoutEffect(() => {
    if (!restored || autoOpened.current || activeSessions.length === 0) return;
    autoOpened.current = true;
    if (layout.panes.length === 0 && !openParam) {
      const first = byUrgency(activeSessions)[0];
      dispatch({ type: 'open', ref: { provider: first.provider, id: first.id } });
    }
  }, [restored, activeSessions, layout.panes.length, openParam]);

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

  // Past sessions are not on the board until the saved layout reaches the backend
  // (open panes are always listed); show "loading" for them meanwhile, not "missing".
  const [arriving, setArriving] = useState<Set<string>>(() => new Set());
  const refreshBoard = board.refresh;
  const byKeyRef = useRef(byKey);
  byKeyRef.current = byKey;
  const expectArrival = useCallback(
    (ref: PaneRef) => {
      const key = paneKey(ref);
      if (isDraftPane(ref) || phoneMode() || byKeyRef.current.has(key)) return;
      setArriving((prev) => new Set(prev).add(key));
      // A branch of a switched conversation has its earlier part from the start.
      handoffs.refresh();
      setTimeout(refreshBoard, 700);
      setTimeout(refreshBoard, 2500);
      setTimeout(
        () =>
          setArriving((prev) => {
            const next = new Set(prev);
            next.delete(key);
            return next;
          }),
        15000,
      );
    },
    [refreshBoard, handoffs.refresh],
  );

  /** A window of its own for one session: the desktop app opens it; a browser opens a tab. */
  const openInWindow = useCallback((ref: PaneRef, x?: number, y?: number) => {
    const browser = () => Boolean(window.open(soloHash(ref.provider, ref.id), '_blank'));
    return api.openWindow(ref.provider, ref.id, x, y).then(r => r.ok || browser(), browser);
  }, []);
  const [blockedLink, setBlockedLink] = useState<PaneRef | null>(null);

  /**
   * Show a session without replacing a tab that holds unsent work. `false`: every tab is
   * a terminal or holds such work, so there is no place for it.
   */
  const openKeeping = useCallback((ref: PaneRef): boolean => {
    const { panes, focus: at } = layoutRef.current;
    const here = panes[at];
    if (here && paneKey(here) === paneKey(ref) && !phoneMode()) {
      seenFor.current = null;
      revealFocused();
    }
    // Closing a new-session tab deletes what was written in it and forgets its worktree.
    // Messages waiting in a session's queue are sent by its open pane.
    const keep = panes.filter(holdsWork).map(paneKey);
    const action: LayoutAction = { type: 'open', ref, keepFocused: Boolean(here && keep.includes(paneKey(here))), keep };
    const shown = panes.some(pane => paneKey(pane) === paneKey(ref));
    if (!shown && !phoneMode() && reduceLayout(paneLimit, layoutRef.current, action) === layoutRef.current) return false;
    dispatch(action);
    return true;
  }, [paneLimit]);
  const open = useCallback(
    (ref: PaneRef) => {
      if (suppressClick.current) return;
      setLibraryView(null);
      expectArrival(ref);
      if (!openKeeping(ref)) void openInWindow(ref).then(opened => { if (!opened) setBlockedLink(ref); });
      // On a phone-sized screen the list covers the pane: get it out of the way.
      if (window.matchMedia('(max-width: 760px)').matches) dispatch({ type: 'sidebar', open: false });
    },
    [expectArrival, openKeeping, openInWindow],
  );
  // Not part of the pane: the saved layout keeps those. Gone once shown, or when another pane is used.
  const [jump, setJump] = useState<MessageTarget | null>(null);
  const jumped = useCallback(() => setJump(null), []);
  const openFound = useCallback((ref: PaneRef, message?: string) => {
    open(ref);
    setJump(message ? { session: sessionKey(ref), message } : null);
  }, [open]);
  // An earlier part of a conversation is read above the session it goes on in.
  const jumpHead = jump && conversations.get(jump.session)?.head;
  const jumpPane = jumpHead ? sessionKey(jumpHead) : jump?.session;
  useEffect(() => {
    if (jump && focusedKey !== jumpPane && focusedKey !== jump.session) setJump(null);
  }, [jump, jumpPane, focusedKey]);
  const approvalOrigin = useCallback((a: Approval): ApprovalOrigin | undefined => {
    const s = byKeyRef.current.get(`${a.provider}:${a.session_id}`);
    if (!s) return undefined;
    const mask = settings.privacy.mask || settings.privacy.redactSecrets;
    return { title: maskEmails(s.title || t('sidebar.untitled'), mask), open: () => open({ provider: s.provider, id: s.id }) };
  }, [open, t, settings.privacy.mask, settings.privacy.redactSecrets]);
  const [queueKey, setQueueKey] = useState<string | null>(null);
  const openRequest = useCallback((ref: PaneRef) => {
    setQueueKey(sessionKey(ref));
    open(ref);
  }, [open]);
  useEffect(() => {
    if (queueKey && (libraryView || focusedKey !== queueKey)) setQueueKey(null);
  }, [queueKey, libraryView, focusedKey]);
  const nextRequest = queueKey ? nextNeeds(activeSessions.filter(s => sessionKey(s) !== queueKey), null) : null;
  const openNew = useCallback(
    (ref: PaneRef, side?: SplitSide) => {
      setLibraryView(null);
      expectArrival(ref);
      if (phoneMode()) {
        // A phone shows at most two sessions, one above the other: the second one goes
        // below the session on screen, or takes the place of the other one already there.
        const col = columnsOf(layout).find((c) => focus >= c.start && focus < c.start + c.panes.length);
        if (!col || layout.panes.length === 0) dispatch({ type: 'open', ref });
        else if (col.panes.length >= 2) dispatch({ type: 'replace', index: focus === col.start ? col.start + 1 : col.start, ref });
        else dispatch({ type: 'split', index: focus, ref, side: 'bottom' });
        dispatch({ type: 'sidebar', open: false });
        return;
      }
      dispatch({ type: 'split', index: focus, ref, side });
      if (window.matchMedia('(max-width: 760px)').matches) dispatch({ type: 'sidebar', open: false });
    },
    [focus, layout, expectArrival],
  );

  const addTab = useCallback((ref: LayoutPane) => {
    autoOpened.current = true;
    setLibraryView(null);
    const existing = layout.panes.findIndex((p) => paneKey(p) === paneKey(ref));
    if (existing >= 0) {
      dispatch({ type: 'focus', index: existing });
    } else if (layout.panes.length < paneLimit) {
      if (!isTerminal(ref)) expectArrival(ref);
      dispatch({ type: 'split', index: focus, ref, side: 'right' });
    }
    if (window.matchMedia('(max-width: 760px)').matches) dispatch({ type: 'sidebar', open: false });
  }, [layout.panes, focus, expectArrival, paneLimit]);

  useEffect(() => {
    if (!restored || !openParam) return;
    let active = true;
    const consume = () => {
      if (!active) return;
      history.replaceState(null, '', '#/');
      window.dispatchEvent(new Event('hashchange'));
    };
    const ref = parseOpenKey(openParam);
    if (ref && !openKeeping(ref)) {
      openInWindow(ref).then(opened => {
        if (!active) return;
        if (!opened) setBlockedLink(ref);
        consume();
      });
    } else {
      if (ref) setLibraryView(null);
      consume();
    }
    return () => { active = false; };
  }, [restored, openParam, openInWindow, openKeeping]);

  const openBranch = useCallback((next: PaneRef) => {
    if (layout.panes.length < paneLimit || layout.panes.some(p => paneKey(p) === paneKey(next))) addTab(next);
    else openInWindow(next);
  }, [layout.panes, addTab, openInWindow, paneLimit]);

  // Moving a pane's DOM to another slot resets its scroll boxes: note them first.
  const keepScroll = useCallback(() => {
    const kept = new Map<HTMLElement, number>();
    panesRef.current?.querySelectorAll<HTMLElement>(KEPT_SCROLLERS).forEach((el) => {
      if (el.scrollTop > 0) kept.set(el, el.scrollTop);
    });
    keptScroll.current = kept;
  }, []);
  const rearrange = useCallback((action: LayoutAction) => {
    keepScroll();
    dispatch(action);
  }, [keepScroll]);
  useLayoutEffect(() => {
    const kept = keptScroll.current;
    if (!kept) return;
    keptScroll.current = null;
    kept.forEach((top, el) => {
      if (el.isConnected && el.scrollTop !== top) el.scrollTop = top;
    });
  }, [layout]);

  // ── drag a sidebar row or a pane header onto a pane (mouse events, not HTML5 drag-and-drop) ──
  const onDragStart = useCallback((session: BoardSession, e: ReactMouseEvent) => {
    if (e.button !== 0) return;
    pendingDrag.current = { ref: { provider: session.provider, id: session.id }, title: `${folderOf(session)} · ${session.title}`, x: e.clientX, y: e.clientY };
  }, []);
  const onDragHead = useCallback((index: number, e: ReactMouseEvent) => {
    const ref = layoutRef.current.panes[index];
    if (e.button !== 0 || !ref || phoneMode()) return;
    const s = isTerminal(ref) ? undefined : byKeyRef.current.get(paneKey(ref));
    const title = isTerminal(ref) ? folderName(ref.cwd) : s ? `${folderOf(s)} · ${s.title || tRef.current('sidebar.untitled')}` : tRef.current('sidebar.untitled');
    pendingDrag.current = { ref, title, x: e.clientX, y: e.clientY };
  }, []);
  const movePane = useCallback((index: number, dir: -1 | 1) => {
    const to = besideIndex(layoutRef.current, index, dir);
    if (to >= 0) rearrange({ type: 'swap', from: index, to });
  }, [rearrange]);
  const paneMoves = useMemo<PaneMoves | undefined>(() => (phone ? undefined : { onDragHead, onMove: movePane }), [phone, onDragHead, movePane]);

  /** The pane and zone under the pointer while dragging, from the panes' boxes on screen. */
  const hitAt = useCallback((x: number, y: number): Hit | null => {
    const active = dragRef.current;
    const strip = panesRef.current;
    if (!active || !strip) return null;
    const box = strip.getBoundingClientRect();
    if (x < box.left || x >= box.right || y < box.top || y >= box.bottom) return null;
    // In a narrow window the list lies over the panes: a drop there is one in the list.
    if (document.elementsFromPoint(x, y).some(el => el.closest('.sidebar'))) return null;
    const { panes } = layoutRef.current;
    if (panes.length === 0) {
      const rect = { index: 0, left: box.left, top: box.top, width: box.width, height: box.height };
      return { index: 0, zone: 'replace', rect };
    }
    const rects: DropRect[] = [];
    strip.querySelectorAll<HTMLElement>('.pane[data-pane]').forEach((el) => {
      const r = el.getBoundingClientRect();
      rects.push({ index: Number(el.dataset.pane), left: r.left, top: r.top, width: r.width, height: r.height });
    });
    const self = panes.findIndex((p) => paneKey(p) === paneKey(active.ref));
    const hit = dropTargetAt(rects, x, y, {
      self,
      // Moving an open pane does not count against the limit.
      canSplit: panes.length < paneLimit || self >= 0,
      // A terminal tab, or one with unsent work in it, is never closed by a drop; it can
      // only trade places.
      canReplace: (i) => self >= 0 || !(isTerminal(panes[i]) || holdsWork(panes[i])),
    });
    const rect = hit && rects.find((r) => r.index === hit.index);
    return hit && rect ? { ...hit, rect } : null;
  }, [paneLimit]);

  /** Draw (or hide) the drop preview: the area the dragged item would take, and what happens. */
  const paintHit = useCallback((hit: Hit | null) => {
    const el = previewRef.current;
    if (!el) return;
    if (!hit) {
      el.style.opacity = '0';
      return;
    }
    const shown = el.style.opacity === '1';
    const box = previewBox(hit.rect, hit.zone);
    // Appearing: no slide in from the last spot, only fade in.
    el.style.transition = shown ? '' : 'opacity var(--motion-fast) ease';
    el.style.transform = `translate(${box.left}px, ${box.top}px)`;
    el.style.width = `${box.width}px`;
    el.style.height = `${box.height}px`;
    el.style.opacity = '1';
    const t = tRef.current;
    const moving = dragRef.current ? layoutRef.current.panes.some((p) => paneKey(p) === paneKey(dragRef.current!.ref)) : false;
    const label = layoutRef.current.panes.length === 0 ? t('pane.dropOpen')
      : hit.zone === 'replace' ? t(moving ? 'pane.dropSwap' : 'pane.dropReplace')
      : t(moving ? 'pane.dropMove' : 'pane.dropSplit');
    if (previewLabel.current && previewLabel.current.textContent !== label) previewLabel.current.textContent = label;
  }, []);

  const frame = useRef(0);
  const endDrag = useCallback(() => {
    cancelAnimationFrame(frame.current);
    frame.current = 0;
    pendingDrag.current = null;
    dragRef.current = null;
    hoverRef.current = null;
    setDrag(null);
  }, []);

  useEffect(() => {
    let point = { x: 0, y: 0 };
    const onMove = (e: MouseEvent) => {
      const pending = pendingDrag.current;
      if (pending && !dragRef.current && Math.hypot(e.clientX - pending.x, e.clientY - pending.y) > 5) {
        dragRef.current = { ref: pending.ref, title: pending.title };
        setDrag(dragRef.current);
      }
      if (!dragRef.current) return;
      if (ghostRef.current) ghostRef.current.style.transform = `translate(${e.clientX + 12}px, ${e.clientY + 12}px)`;
      // Hit-test once per frame, however many moves arrive.
      point = { x: e.clientX, y: e.clientY };
      if (!frame.current) frame.current = requestAnimationFrame(() => {
        frame.current = 0;
        const hit = hitAt(point.x, point.y);
        hoverRef.current = hit;
        paintHit(hit);
      });
    };
    const onUp = (e: MouseEvent) => {
      const active = dragRef.current;
      const target = active ? hitAt(e.clientX, e.clientY) : null;
      const outside = e.clientX < 0 || e.clientY < 0 || e.clientX > window.innerWidth || e.clientY > window.innerHeight;
      if (active && outside && !target) {
        // Dropped outside the window: open the session in a window of its own there.
        if (!isTerminal(active.ref)) openInWindow(active.ref, e.screenX, e.screenY);
        endDrag();
        return;
      }
      if (active) {
        // The click that follows this mouseup must not also open the session (or a header menu).
        suppressClick.current = true;
        const swallow = (ev: MouseEvent) => { ev.stopPropagation(); ev.preventDefault(); };
        window.addEventListener('click', swallow, { capture: true, once: true });
        setTimeout(() => {
          suppressClick.current = false;
          window.removeEventListener('click', swallow, { capture: true });
        }, 0);
        const from = layoutRef.current.panes.findIndex((p) => paneKey(p) === paneKey(active.ref));
        if (target?.zone === 'replace') {
          if (from >= 0) rearrange({ type: 'swap', from, to: target.index });
          else dispatch({ type: 'replace', index: target.index, ref: active.ref });
        } else if (target) {
          if (from >= 0) rearrange({ type: 'split', index: target.index, ref: active.ref, side: target.zone });
          else dispatch({ type: 'split', index: target.index, ref: active.ref, side: target.zone });
        }
      }
      endDrag();
    };
    // Some webviews never see the mouseup when it happens outside the window. Then
    // the pointer comes back (or the window loses focus) with no button held: that
    // was a drop outside too.
    let leftAt: { x: number; y: number } | null = null;
    const onLeave = (e: MouseEvent) => {
      if (dragRef.current) leftAt = { x: e.screenX, y: e.screenY };
    };
    const droppedOutside = () => {
      const active = dragRef.current;
      if (active && leftAt && !isTerminal(active.ref)) openInWindow(active.ref, leftAt.x, leftAt.y);
      leftAt = null;
      endDrag();
    };
    const onEnter = (e: MouseEvent) => {
      if (dragRef.current && leftAt && e.buttons === 0) droppedOutside();
      else leftAt = null;
    };
    const onBlur = () => (dragRef.current && leftAt ? droppedOutside() : endDrag());
    window.addEventListener('mousemove', onMove);
    window.addEventListener('mouseup', onUp);
    window.addEventListener('blur', onBlur);
    document.documentElement.addEventListener('mouseleave', onLeave);
    document.documentElement.addEventListener('mouseenter', onEnter);
    return () => {
      window.removeEventListener('mousemove', onMove);
      window.removeEventListener('mouseup', onUp);
      window.removeEventListener('blur', onBlur);
      document.documentElement.removeEventListener('mouseleave', onLeave);
      document.documentElement.removeEventListener('mouseenter', onEnter);
    };
  }, [endDrag, openInWindow, hitAt, paintHit, rearrange]);

  const showPalette = useCallback(() => {
    window.dispatchEvent(new Event(DISMISS_MENUS));
    setPalette(true);
  }, []);

  const openNextNeeds = useCallback(() => {
    const next = nextNeeds(activeSessions, focusedKey);
    if (next) openRequest({ provider: next.provider, id: next.id });
    else setAnnounce(t('state.noNeeds'));
  }, [activeSessions, focusedKey, openRequest, t]);

  // ── keyboard shortcuts ──
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing) return;
      // Ctrl+W/K/\ are shell editing or signals inside a terminal. Keep the
      // explicit command-palette shortcut available, but do not close its tab.
      if (e.ctrlKey && !e.metaKey && (e.target as HTMLElement | null)?.closest?.('.xterm') && !isPaletteKey(e)) return;
      if (e.key === 'Escape' && dragRef.current) {
        endDrag();
        return;
      }
      if (!phoneMode() && hasWorkspaceModifier(e) && isPaletteKey(e)) {
        if (!document.querySelector('[aria-modal="true"]') || palette) {
          e.preventDefault();
          if (palette) setPalette(false);
          else showPalette();
        }
        return;
      }
      if (document.querySelector('[aria-modal="true"]')) return;
      if (isHelpKey(e)) {
        e.preventDefault();
        setKeysHelp(true);
        return;
      }
      if (!hasWorkspaceModifier(e) || e.altKey) return;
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
        const candidate = fromRow ?? byUrgency(activeSessions).find((s) => !paneNumbers.has(sessionKey(s)));
        if (candidate) openNew({ provider: candidate.provider, id: candidate.id });
      } else if (/^[1-9]$/.test(e.key) && !e.shiftKey) {
        const index = Number(e.key) - 1;
        if (index < layout.panes.length) {
          e.preventDefault();
          setLibraryView(null);
          dispatch({ type: 'focus', index });
          // A new session puts the focus in its own form (see NewSessionPane).
          if (!isDraftPane(layout.panes[index])) requestAnimationFrame(() => document.querySelector<HTMLElement>(`[data-pane="${index}"]`)?.focus());
        }
      } else if (key === 'w' && !e.shiftKey) {
        if (libraryView) {
          e.preventDefault();
          setLibraryView(null);
        } else if (layout.panes.length > 0) {
          e.preventDefault();
          dispatch({ type: 'close', index: focus });
          // The focus went away with the pane. A new session puts it in its own form.
          const { panes, focus: at } = reduceLayout(paneLimit, layout, { type: 'close', index: focus });
          if (!panes[at] || !isDraftPane(panes[at])) requestAnimationFrame(() => {
            document.querySelector<HTMLElement>(panes.length ? `[data-pane="${at}"]` : '.tab-add, .center-state button')?.focus();
          });
        }
      } else if (isNextNeedsKey(e)) {
        e.preventDefault();
        openNextNeeds();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [byKey, activeSessions, paneNumbers, layout, paneLimit, focus, openNextNeeds, open, openNew, endDrag, openInWindow, palette, showPalette, libraryView]);

  const focusPane = useCallback((index: number) => dispatch({ type: 'focus', index }), []);
  const closePane = useCallback((index: number) => {
    dispatch({ type: 'close', index });
  }, []);
  const closeTrashed = useCallback((ref: PaneRef) => {
    dispatch({ type: 'closeRef', ref });
    // The part before it is a session of its own again.
    handoffs.refresh();
  }, [handoffs.refresh]);
  const switchPane = useCallback((index: number, next: PaneRef) => { expectArrival(next); dispatch({ type: 'replace', index, ref: next }); }, [expectArrival]);
  useEffect(() => {
    if (!restored || !conversations.size) return;
    const index = layout.panes.findIndex(pane => {
      const chat = conversations.get(paneKey(pane));
      return chat && sessionKey(chat.head) !== paneKey(pane);
    });
    if (index < 0) return;
    const { head } = conversations.get(paneKey(layout.panes[index]))!;
    expectArrival(head);
    carryDraft(layout.panes[index] as PaneRef, head);
    dispatch({ type: 'follow', index, ref: head });
  }, [restored, layout.panes, conversations, expectArrival]);
  const toggleSidebar = useCallback(() => dispatch({ type: 'sidebar' }), []);
  // A new session starts in the folder of the session in view (see NewSessionPane).
  const draftFolders = useRef(new Map<string, string>());
  const showNewSession = useCallback((provider?: BoardProvider | unknown) => {
    // Buttons may pass their click event: only a provider name picks the agent.
    const explicit = typeof provider === 'string' ? provider as BoardProvider : undefined;
    const draft = newDraftPane(newSessionDefaults(settings, explicit, computer?.installed).provider);
    const cwd = focusedFolder(focusedRef, focusedSession);
    if (cwd) { draftFolders.current.set(draft.id, cwd); setDraftFolder(draft.id, cwd); }
    if (layout.panes.length < paneLimit) addTab(draft);
    else open(draft);
  }, [settings, computer?.installed, layout.panes.length, paneLimit, addTab, open, focusedRef, focusedSession]);
  /** A new session of `provider` that starts from a file another agent made. */
  const useFile = useCallback((provider: BoardProvider, file: { path: string; cwd: string }) => {
    const draft = newDraftPane(provider);
    if (file.cwd) { draftFolders.current.set(draft.id, file.cwd); setDraftFolder(draft.id, file.cwd); }
    // Quoted: a message that starts with `/` is a command to the agent.
    saveDraft(draft.id, `\`${file.path}\`\n`, []);
    setLibraryView(null);
    if (layout.panes.length < paneLimit) addTab(draft);
    else open(draft);
  }, [layout.panes.length, paneLimit, addTab, open]);
  const tabMove = useCallback((from: number, to: number) => rearrange({ type: 'move', from, to }), [rearrange]);
  const tabFocus = (index: number) => { setLibraryView(null); focusPane(index); };
  const showLibrary = useCallback((v: LibraryView) => {
    setLibraryView(v);
    if (window.matchMedia('(max-width: 760px)').matches) dispatch({ type: 'sidebar', open: false });
  }, []);
  const toggleLibrary = useCallback((v: LibraryView) => {
    setLibraryView(libraryView === v ? null : v);
    if (window.matchMedia('(max-width: 760px)').matches) dispatch({ type: 'sidebar', open: false });
  }, [libraryView, setLibraryView]);

  const count = layout.panes.length;
  // A splitter drag moves the panes' flex directly and commits on release (see Splitter).
  const columns = columnsOf(layout);
  const sizes = drawnSizes(layout.sizes, columns.length);
  const heightsOf = (c: number) => drawnSizes(columns[c].heights ?? undefined, columns[c].panes.length);

  const renderPane = (ref: LayoutPane, index: number, style?: CSSProperties) => {
    if (isTerminal(ref)) return (
      <TerminalPane key={paneKey(ref)} term={ref} index={index} count={count}
        focused={index === focus} onFocus={focusPane} onClose={closePane} onState={reportTerminal} style={style}
        moves={paneMoves} />
    );
    if (isDraftPane(ref)) return <Suspense fallback={<Skeleton lines={2} />}>
      <NewSessionPane key={ref.id} draftId={ref.id} index={index} folders={folders} initialCwd={draftFolders.current.get(ref.id)} initialProvider={ref.provider}
        focused={index === focus} onFocus={() => focusPane(index)} onClose={() => closePane(index)} style={style}
        onOpen={next => {
          // While the launch was in flight its tab may have moved or closed.
          const at = layoutRef.current.panes.findIndex(p => paneKey(p) === paneKey(ref));
          if (at < 0) return;
          if (!isTerminal(next)) expectArrival(next);
          dispatch({ type: 'replace', index: at, ref: next });
        }} />
    </Suspense>;
    const session = byKey.get(paneKey(ref));
    return (
      <Pane
        key={paneKey(ref)}
        paneRef={ref}
        conversation={conversations.get(paneKey(ref))}
        onHandoff={recordHandoff}
        session={session}
        getSessions={getSessions}
        index={index}
        count={count}
        focused={index === focus}
        observePane={index === focus ? observePane : undefined}
        reading={index === focus && reading}
        requestNavigation={queueKey === paneKey(ref) && nextRequest ?
          <button type="button" className="link-btn agent-queue-next" onClick={() => openRequest({ provider: nextRequest.provider, id: nextRequest.id })}>{t('agents.next')}</button> : undefined}
        showClose
        refreshBoard={refreshBoard}
        boardReady={Boolean(board.data) && !(arriving.has(paneKey(ref)) && !session)}
        moves={paneMoves}
        canMoveLeft={besideIndex(layout, index, -1) >= 0}
        canMoveRight={besideIndex(layout, index, 1) >= 0}
        onFocus={focusPane}
        onClose={closePane}
        onSwitch={switchPane}
        onOpenBranch={openBranch}
        onAgent={openAgent}
        jumpTo={jumpPane === paneKey(ref) ? jump : null}
        onJumped={jumped}
        style={style}
      />
    );
  };

  const single = layout.view === 'single';
  const slotPrefix = useId();
  // Too narrow for every column: show the ones that fit around the focused one (no sideways scroll).
  const focusCol = columns.findIndex((c) => focus >= c.start && focus < c.start + c.panes.length);
  const fit = single || narrow || phone ? Infinity : columnsThatFit(panesWidth, undefined, splitterWidth());
  const shownCols = visibleColumns(columns.length, fit, focusCol, windowStart.current);
  windowStart.current = shownCols.start;
  const colHidden = (c: number) => c < shownCols.start || c >= shownCols.end;
  // A pane in a hidden column cannot show its approval: the bar on top has to.
  const visibleKeys = new Set(columns.slice(shownCols.start, shownCols.end).flatMap((c) => c.panes.map(paneKey)));
  // A phone looks for its sessions in its own list.
  const findButton = phone ? undefined : <Button variant="primary" onClick={() => setFinding(true)}>{t('findSession.open')}</Button>;
  let main;
  if (count === 0 && !board.data && board.loading) {
    main = (
      <div className="center-state">
        <Skeleton lines={6} />
      </div>
    );
  } else if (count === 0 && !board.data && board.error) {
    main = (
      <div className="center-state">
        <StateCard tone="error" title={t('state.offlineTitle')} body={t(needsLogin ? 'tx.reauth' : 'state.offlineBody')} action={{ label: t('common.retry'), onClick: board.refresh }} />
      </div>
    );
  } else if (count === 0 && !phoneMode() && dashboard.data && dashboard.data.accounts.length === 0) {
    main = <Onboarding count={sessions.length} onNew={showNewSession} onFind={() => setFinding(true)} />;
  } else if (sessions.length === 0 && count === 0) {
    main = (
      <div className="center-state">
        <StateCard title={t('state.emptyTitle')} body={t('state.emptyBody')} action={{ label: t('library.newSession'), onClick: showNewSession }}>{findButton}</StateCard>
      </div>
    );
  } else if (count === 0) {
    main = (
      <div className="center-state pane-placeholder">
        <StateCard title={t('state.pickTitle')} body={t(phoneMode() ? 'state.pickPhone' : 'state.pickBody')}>{findButton}</StateCard>
      </div>
    );
  } else {
    const mounted: ReactNode[] = [];
    const grid = columns.flatMap((col, c) => {
      const heights = heightsOf(c);
      const cells = col.panes.flatMap((ref, r) => {
        const index = col.start + r;
        const slotId = `${slotPrefix}-${index}`;
        const share = !single && col.panes.length > 1 ? { flex: `${heights[r]} 1 0` } : undefined;
        mounted.push(<MountedPane key={paneKey(ref)} slotId={slotId}>
          {renderPane(ref, index, share)}
        </MountedPane>);
        const pane = <div key={paneKey(ref)} id={slotId} role={solo ? undefined : 'tabpanel'}
          aria-labelledby={solo ? undefined : `${slotId}-tab`}
          className={single && index !== focus ? undefined : 'pane-slot'}
          style={{ display: single && index !== focus ? 'none' : undefined, ...share }} />;
        return single || r === 0
          ? [pane]
          : [
              <Splitter
                key={`hsplit-${paneKey(ref)}`}
                axis="y"
                index={r - 1}
                sizes={heights}
                label={t('pane.resize', { a: index, b: index + 1 })}
                onCommit={(next) => dispatch({ type: 'resizeRows', col: c, sizes: next })}
              />,
              pane,
            ];
      });
      const column = (
        // By place: a new session in its first pane must not rebuild the panes under it.
        <div
          key={`col-${c}`}
          className="pane-col"
          style={{
            display: (single && (focus < col.start || focus >= col.start + col.panes.length)) || (!single && colHidden(c)) ? 'none' : undefined,
            flex: !single && columns.length > 1 ? `${sizes[c]} 1 0` : undefined,
          }}
        >
          {cells}
        </div>
      );
      return single || c === 0 || colHidden(c) || c === shownCols.start
        ? [column]
        : [
            <Splitter
              key={`split-${paneKey(col.panes[0])}`}
              index={c - 1}
              sizes={sizes}
              label={t('pane.resize', { a: c, b: c + 1 })}
              onCommit={(next) => dispatch({ type: 'resize', sizes: next })}
            />,
            column,
          ];
    });
    main = <>{grid}{mounted}</>;
  }

  if (!startupPainted.current) {
    if (starting) {
      return <div className="center-state" aria-busy="true"><Skeleton lines={6} /></div>;
    }
    startupPainted.current = true;
    workspacePainted = true;
  }
  return (
    <div className={`app${drag ? ' dragging' : ''}`}>
      {board.error && (board.data || needsLogin && count > 0) && (
        <p className="banner banner-float" role="status">
          {t(refreshErrorStatus(board.error))}
        </p>
      )}
      {/* On a phone the session list covers the main pane: answers go above everything. */}
      {phone && <ApprovalsBar initial={initialApprovals ?? undefined} />}
      {phone && <NoticesBar onOpen={open} initial={initialNotices ?? undefined} />}
      {!phone && !solo && <RecoveryNotice />}
      {saveError && <p className="banner inline-error" role="alert">{saveError === NOT_APPLIED ? t('set.notApplied') : t('common.failed', { msg: saveError })}</p>}
      <div className="workspace">
        {!solo && (
        <Sidebar
            open={layout.sidebarOpen}
            narrow={narrow}
            onToggle={toggleSidebar}
            sessions={sessions}
            loading={board.loading}
            paneNumbers={paneNumbers}
            focusedKey={focusedKey}
            focusNo={focus + 1}
            canSplit={count < paneLimit}
            hiddenDone={board.data?.hidden_done ?? 0}
            searchRef={searchRef}
            onOpen={open}
            onOpenNew={openNew}
            onOpenWindow={openInWindow}
            onDragStart={onDragStart}
            libraryView={accountsOpen || mobileOpen ? null : selectedLibrary}
            accountsOpen={accountsOpen}
            mobileOpen={mobileOpen}
            onNewSession={showNewSession}
            onPalette={showPalette}
            onAgent={openAgent}
            onRequest={openRequest}
            onLibrary={toggleLibrary}
            onTrashed={closeTrashed}
            conversations={conversations}
          />
        )}
        <main id="main" className="panes-wrap" inert={covered}>
          {blockedLink && <a className="banner" href={soloHash(blockedLink.provider, blockedLink.id)} target="_blank" rel="noopener"
            onClick={() => setBlockedLink(null)}>{t('sidebar.openWindow')} · {byKey.get(paneKey(blockedLink))?.title ?? blockedLink.id}</a>}
          {!phone && <ApprovalsBar initial={initialApprovals ?? undefined} origin={approvalOrigin} elsewhere={!libraryView && Boolean(focusedKey)} skip={libraryView ? undefined : (a) => shownInPane(a, (narrow || single) ? { has: key => key === focusedKey } : visibleKeys)} />}
          {!solo && <TabStrip panelPrefix={slotPrefix} panes={layout.panes} focus={focus} max={paneLimit}
            byKey={byKey} terminalStates={terminalStates} sessions={sessions} folders={folders} onFocus={tabFocus}
            onArrange={phone || narrow || libraryView ? undefined : () => {
              const area = panesRef.current;
              if (area) rearrange({ type: 'arrange', portrait: area.clientHeight > area.clientWidth });
            }}
            onClose={closePane} onMove={tabMove} onNewSession={showNewSession}
            onTerminal={(term) => { if (!phoneMode()) addTab(term); }}
            onOpenSession={addTab} />}
          {libraryView && (
            <Suspense
              fallback={
                <div className="center-state">
                  <Skeleton lines={6} />
                </div>
              }
            >
              {libraryView === 'accounts' ? <Accounts onUsage={() => showLibrary('usage')} /> : libraryView === 'mobile' ? <Mobile embedded /> : <LibraryPanel
                view={libraryView}
                folders={folders}
                onClose={() => setLibraryView(null)}
                onOpenSession={openFound}
                onUseFile={useFile}
              />}
            </Suspense>
          )}
          <div ref={panesRef} className="panes" style={libraryView ? { display: 'none' } : undefined}>{main}</div>
        </main>
        {agentTarget && <AgentPanel target={agentTarget} session={byKey.get(sessionKey(agentTarget))} onClose={closeAgent} />}
        {finding && <FindSession onOpen={open} onClose={() => setFinding(false)} />}
        {palette && !phone && (
          <CommandPalette
            sessions={sessions}
            providers={settings.providers}
            mask={settings.privacy.mask || settings.privacy.redactSecrets}
            canTogglePane={Boolean(focusedSession)}
            canToggleSidebar={!solo}
            onClose={() => setPalette(false)}
            onNew={showNewSession}
            onSession={open}
            onNextNeeds={openNextNeeds}
            onSidebar={toggleSidebar}
            onPane={(command) => {
              setLibraryView(null);
              if (window.matchMedia('(max-width: 760px)').matches) dispatch({ type: 'sidebar', open: false });
              window.dispatchEvent(new CustomEvent(PALETTE_KEY, { detail: command }));
            }}
            onLibrary={showLibrary}
            onTheme={(theme) => patch({ theme })}
            onHelp={() => setKeysHelp(true)}
          />
        )}
        {keysHelp && <ShortcutsDialog onClose={() => setKeysHelp(false)} />}
      </div>
      <div className="sr-only" aria-live="polite" role="status">
        {announce}
      </div>
      {drag && (
        <div ref={ghostRef} className="drag-ghost" aria-hidden="true">
          {drag.title}
        </div>
      )}
      {drag && (
        <div ref={previewRef} className="drop-preview" aria-hidden="true">
          <span ref={previewLabel} className="drop-pill" />
        </div>
      )}
    </div>
  );
}
