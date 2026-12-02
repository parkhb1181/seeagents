import { useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type PointerEvent as ReactPointerEvent } from 'react';
import { ArrowLeft, FolderOpen, History, Plus, Terminal as TerminalIcon, X } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { useSettings } from '../state/app';
import { phoneMode } from '../lib/phone';
import { folderOf, sessionKey } from '../lib/status';
import { folderName, isTerminal, newTerminalRef, type TerminalState } from '../lib/terminals';
import { paneKey } from '../lib/layout';
import type { BoardProvider, BoardSession, HistoryItem, LayoutPane, PaneRef, TerminalRef } from '../types';
import { ProviderMark, StatusDot } from './ui';
import { DISMISS_MENUS } from './Menu';
import './tabs.css';

const AGENTS: { provider: BoardProvider; name: string }[] = [
  { provider: 'claude', name: 'Claude' },
  { provider: 'codex', name: 'Codex' },
  { provider: 'antigravity', name: 'Antigravity' },
];

export interface TabStripProps {
  panelPrefix?: string;
  panes: LayoutPane[];
  focus: number;
  max: number;
  terminalStates?: Record<string, TerminalState>;
  byKey: Map<string, BoardSession>;
  /** Every session on the board, for "Open a session". */
  sessions: BoardSession[];
  /** Recent project folders, most recent first. */
  folders: string[];
  onFocus: (index: number) => void;
  onClose: (index: number) => void;
  onMove: (from: number, to: number) => void;
  onNewSession: (provider: BoardProvider) => void;
  onTerminal: (term: TerminalRef) => void;
  onOpenSession: (ref: PaneRef) => void;
}

/** Tab label for a pane: the session's folder and title, or the terminal's folder. */
function tabTitle(p: LayoutPane, s: BoardSession | undefined, untitled: string): string {
  if (isTerminal(p)) return folderName(p.cwd);
  return s ? `${folderOf(s)} · ${s.title || untitled}` : p.id;
}

/**
 * Chrome-style tabs over the panes: one per open pane (a session or a terminal).
 * Click focuses, × closes, dragging reorders; + opens a new session, a terminal or an
 * existing session as a new tab.
 */
export function TabStrip(props: TabStripProps) {
  const { panes, focus, byKey, terminalStates, onFocus, onClose, onMove } = props;
  const { t } = useT();
  const [adding, setAdding] = useState(false);
  const strip = useRef<HTMLDivElement>(null);
  // Reorder by dragging: which tab, how far, and where it would land.
  const [drag, setDrag] = useState<{ from: number; dx: number; to: number } | null>(null);
  const suppressClick = useRef(false);

  const tabEls = () => Array.from(strip.current?.querySelectorAll<HTMLElement>('[data-tab]') ?? []);

  useEffect(() => {
    strip.current?.querySelector('[data-tab].active')?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }, [focus, panes.length]);

  const onPointerDown = (e: ReactPointerEvent<HTMLElement>, index: number) => {
    if (e.button !== 0 || (e.target as HTMLElement).closest('.tab-close')) return;
    const startX = e.clientX;
    const el = e.currentTarget;
    let active = false;
    let destination = index;
    const rects = tabEls().map((t) => t.getBoundingClientRect());
    const move = (ev: PointerEvent) => {
      const dx = ev.clientX - startX;
      if (!active && Math.abs(dx) < 6) return;
      if (!active) {
        active = true;
        el.setPointerCapture(ev.pointerId);
      }
      const mid = rects[index].left + rects[index].width / 2 + dx;
      let to = index;
      rects.forEach((r, i) => {
        if (dx > 0 && mid > r.left + r.width / 2) to = Math.max(to, i);
      });
      if (dx < 0) {
        to = rects.findIndex((r) => mid < r.left + r.width / 2);
        if (to < 0) to = rects.length - 1;
      }
      destination = to;
      setDrag({ from: index, dx, to });
    };
    const up = (event: PointerEvent) => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', up);
      if (active) {
        suppressClick.current = true;
        setTimeout(() => (suppressClick.current = false), 0);
        if (event.type !== 'pointercancel' && destination !== index) onMove(index, destination);
        setDrag(null);
      }
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', up);
  };

  const onTabKey = (e: ReactKeyboardEvent, index: number) => {
    const n = panes.length;
    let next = -1;
    if (e.key === 'ArrowRight') next = (index + 1) % n;
    else if (e.key === 'ArrowLeft') next = (index - 1 + n) % n;
    else if (e.key === 'Home') next = 0;
    else if (e.key === 'End') next = n - 1;
    else if (e.key === 'Delete') {
      e.preventDefault();
      onClose(index);
      requestAnimationFrame(() => {
        const target = strip.current?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]') ??
          strip.current?.querySelector<HTMLElement>('.tab-add');
        target?.focus();
      });
      return;
    }
    if (next < 0) return;
    e.preventDefault();
    // Alt+Shift+arrow moves the tab itself.
    if (e.altKey && e.shiftKey && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) onMove(index, next);
    else onFocus(next);
    requestAnimationFrame(() => tabEls()[next]?.querySelector<HTMLElement>('[role="tab"]')?.focus());
  };

  // Where the other tabs shift while one is dragged over them.
  const shiftOf = (i: number): number => {
    if (!drag || i === drag.from) return 0;
    const w = tabEls()[drag.from]?.getBoundingClientRect().width ?? 0;
    if (drag.from < drag.to && i > drag.from && i <= drag.to) return -w;
    if (drag.from > drag.to && i < drag.from && i >= drag.to) return w;
    return 0;
  };

  return (
    <div className="tab-strip" ref={strip}>
      <div className="tab-list" role="tablist" aria-label={t('tabs.label')}>
        {panes.map((p, i) => {
          const s = isTerminal(p) ? undefined : byKey.get(paneKey(p));
          const title = tabTitle(p, s, t('sidebar.untitled'));
          const dragging = drag?.from === i;
          const terminalState = terminalStates?.[p.id] ?? 'connecting';
          const x = dragging ? drag.dx : shiftOf(i);
          return (
            <div
              key={paneKey(p)}
              data-tab
              className={`tab${i === focus ? ' active' : ''}${dragging ? ' dragging' : ''}`}
              style={x ? { transform: `translateX(${x}px)` } : undefined}
              onPointerDown={(e) => onPointerDown(e, i)}
            >
              <button
                type="button"
                role="tab"
                id={props.panelPrefix && `${props.panelPrefix}-${i}-tab`}
                aria-controls={props.panelPrefix && `${props.panelPrefix}-${i}`}
                className="tab-main"
                aria-selected={i === focus}
                tabIndex={i === focus ? 0 : -1}
                title={isTerminal(p) ? p.cwd : title}
                onClick={() => !suppressClick.current && onFocus(i)}
                onKeyDown={(e) => onTabKey(e, i)}
              >
                {isTerminal(p) ? (
                  <>
                    <span className={`tab-terminal-dot ${terminalState}`} aria-hidden="true" />
                    <TerminalIcon className="tab-term" size={13} aria-hidden="true" />
                    <span className="sr-only">{phoneMode() ? t('tabs.phoneNoTerminal') : t(terminalState === 'open' ? 'terminal.open' : terminalState === 'connecting' ? 'terminal.connecting' : 'terminal.closed')}</span>
                  </>
                ) : (
                  <>
                    {s && <StatusDot status={s.status} size={7} researching={s.researching} />}
                    <ProviderMark provider={p.provider} size={11} />
                  </>
                )}
                <span className="tab-title">{title}</span>
                {s && <span className="sr-only">{t(`status.${s.status}`)}</span>}
              </button>
              <button type="button" className="tab-close" tabIndex={-1} aria-label={t('tabs.close', { title })} title={t('tabs.close', { title })} onClick={() => onClose(i)}>
                <X size={12} aria-hidden="true" />
              </button>
            </div>
          );
        })}
      </div>
      <div className="tab-add-wrap">
        <button
          type="button"
          className="tab-add icon-btn"
          aria-label={t('tabs.add')}
          title={t('tabs.add')}
          aria-haspopup="dialog"
          aria-expanded={adding}
          onClick={() => setAdding((v) => !v)}
        >
          <Plus size={16} aria-hidden="true" />
        </button>
        {adding && <AddMenu {...props} onDone={() => setAdding(false)} />}
      </div>
    </div>
  );
}

/** The + menu: a new session (agent picked), a terminal in a folder, or an existing session. */
export function AddMenu({
  panes,
  max,
  sessions,
  folders,
  onNewSession,
  onTerminal,
  onOpenSession,
  onDone,
}: TabStripProps & { onDone: () => void }) {
  const { t } = useT();
  const [view, setView] = useState<'root' | 'terminal' | 'sessions'>('root');
  const [query, setQuery] = useState('');
  const [history, setHistory] = useState<HistoryItem[]>([]);
  const [error, setError] = useState<string | null>(null);
  const box = useRef<HTMLDivElement>(null);
  const doneRef = useRef(onDone);
  doneRef.current = onDone;
  const phone = phoneMode();
  const { meta, settings } = useSettings();
  const [validating, setValidating] = useState(false);
  const validationLock = useRef(false);
  const mounted = useRef(false);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  const [folderPath, setFolderPath] = useState('');

  useEffect(() => {
    const onDown = (e: MouseEvent) => {
      if (!box.current?.contains(e.target as Node) && !(e.target as HTMLElement).closest?.('.tab-add')) doneRef.current();
    };
    const onKey = (e: KeyboardEvent) => {
      if (box.current?.contains(e.target as Node) && !e.isComposing && e.key === 'Escape') {
        e.stopPropagation();
        doneRef.current();
        document.querySelector<HTMLElement>('.tab-add')?.focus();
      }
    };
    const onFocus = (e: FocusEvent) => {
      if (!box.current?.parentElement?.contains(e.target as Node)) doneRef.current();
    };
    const dismiss = () => doneRef.current();
    window.addEventListener(DISMISS_MENUS, dismiss);
    document.addEventListener('focusin', onFocus);
    document.addEventListener('mousedown', onDown, true);
    document.addEventListener('keydown', onKey, true);
    return () => {
      window.removeEventListener(DISMISS_MENUS, dismiss);
      document.removeEventListener('focusin', onFocus);
      document.removeEventListener('mousedown', onDown, true);
      document.removeEventListener('keydown', onKey, true);
    };
  }, []);
  useEffect(() => {
    // The first control of each view takes the focus.
    box.current?.querySelector<HTMLElement>('input, button:not([disabled])')?.focus();
  }, [view]);

  useEffect(() => {
    if (view !== 'sessions' || phone) return;
    let active = true;
    setHistory([]);
    setError(null);
    const timer = setTimeout(() => {
      api.getHistory(query.trim()).then(
        (page) => { if (active) setHistory(page.items); },
        e => { if (active) { setHistory([]); setError(e instanceof Error ? e.message : String(e)); } },
      );
    }, 180);
    return () => { active = false; clearTimeout(timer); };
  }, [view, phone, query]);

  const open = useMemo(() => new Set(panes.map(paneKey)), [panes]);
  const matches = useMemo(() => {
    const words = query.toLowerCase().split(/\s+/).filter(Boolean);
    const items: (BoardSession | HistoryItem)[] = [...sessions];
    const seen = new Set(sessions.map(sessionKey));
    for (const h of history) if (!seen.has(sessionKey(h))) items.push(h);
    return items
      .sort((a, b) => (b.updated_at ?? '').localeCompare(a.updated_at ?? ''))
      .filter((s) => {
        const hay = `${('status' in s ? folderOf(s) : s.folder) ?? ''} ${s.title} ${s.cwd ?? ''} ${s.provider} ${s.id}`.toLowerCase();
        return words.every((w) => hay.includes(w));
      })
      .slice(0, 60);
  }, [sessions, history, query]);

  const terminal = async (cwd: string) => {
    if (validationLock.current || !mounted.current) return;
    validationLock.current = true;
    setValidating(true);
    setError(null);
    const term = newTerminalRef(cwd);
    try {
      // The ticket endpoint checks the absolute directory without starting a shell.
      await api.folderTerminalTicket(term.id, cwd);
      if (mounted.current) { onTerminal(term); onDone(); }
    } catch (e) {
      setError(e instanceof Error && e.message === 'bad_folder' ? t('tabs.invalidFolder') : e instanceof Error ? e.message : String(e));
    } finally {
      validationLock.current = false;
      setValidating(false);
    }
  };
  const browse = () => {
    setError(null);
    api.pickFolder().then(
      (r) => { if (r.path) void terminal(r.path); },
      () => setError(t('tabs.pickFailed')),
    );
  };
  const full = panes.length >= max;

  return (
    <div ref={box} className="menu tab-menu" role="dialog" aria-label={t('tabs.add')}>
      {full && <p className="tab-menu-note muted small">{t('tabs.full', { n: max })}</p>}
      {view === 'root' && (
        <>
          {AGENTS.filter(a => settings.providers[a.provider]).map((a) => (
            <button
              key={a.provider}
              type="button"
              disabled={full}
              onClick={() => {
                box.current?.parentElement?.querySelector<HTMLButtonElement>('.tab-add')?.focus();
                onDone();
                onNewSession(a.provider);
              }}
            >
              <ProviderMark provider={a.provider} size={12} />
              <span className="menu-text">{t('tabs.newSession', { agent: a.name })}</span>
            </button>
          ))}
          <hr className="menu-sep" aria-hidden="true" />
          {!phone && (
            <button type="button" disabled={full} onClick={() => setView('terminal')}>
              <TerminalIcon size={14} aria-hidden="true" />
              <span className="menu-text">{t('tabs.terminal')}</span>
            </button>
          )}
          <button type="button" onClick={() => setView('sessions')}>
            <History size={14} aria-hidden="true" />
            <span className="menu-text">{t('tabs.openSession')}</span>
          </button>
        </>
      )}
      {view === 'terminal' && (
        <>
          <button type="button" className="tab-menu-back" disabled={validating} onClick={() => { setError(null); setView('root'); }}>
            <ArrowLeft size={14} aria-hidden="true" />
            <span className="menu-text">{t('tabs.pickFolder')}</span>
          </button>
          {folders.length === 0 && <p className="tab-menu-note muted small">{t('tabs.noFolders')}</p>}
          {folders.slice(0, 12).map((f) => (
            <button key={f} type="button" title={f} disabled={validating} onClick={() => terminal(f)}>
              <FolderOpen size={14} aria-hidden="true" />
              <span className="menu-text">
                {folderName(f)} <span className="muted">{f}</span>
              </span>
            </button>
          ))}
          <hr className="menu-sep" aria-hidden="true" />
          {meta?.platform === 'macos' ? <button type="button" disabled={validating} onClick={browse}>
            <FolderOpen size={14} aria-hidden="true" />
            <span className="menu-text">{t('tabs.browse')}</span>
          </button> : <form className="tab-menu-note" onSubmit={e => { e.preventDefault(); if (folderPath.trim()) terminal(folderPath.trim()); }}>
            <label className="field"><span>{t('library.folderManual')}</span><input className="input" value={folderPath} onChange={e => setFolderPath(e.target.value)} /></label>
            <button type="submit" className="btn btn-small" disabled={validating || !folderPath.trim()}>{t('tabs.terminal')}</button>
          </form>}
          {error && <p className="inline-error small tab-menu-note" role="alert">{error}</p>}
        </>
      )}
      {view === 'sessions' && (
        <>
          {error && <p className="inline-error small tab-menu-note" role="alert">{error}</p>}
          <div className="tab-menu-search">
            <button type="button" className="icon-btn" aria-label={t('tabs.back')} title={t('tabs.back')} onClick={() => setView('root')}>
              <ArrowLeft size={14} aria-hidden="true" />
            </button>
            <input
              type="search"
              className="input"
              value={query}
              placeholder={t('tabs.searchSessions')}
              aria-label={t('tabs.searchSessions')}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
                if (e.key === 'Enter' && matches[0] && (!full || open.has(sessionKey(matches[0])))) {
                  onDone();
                  onOpenSession({ provider: matches[0].provider, id: matches[0].id });
                }
              }}
            />
          </div>
          {matches.length === 0 && <p className="tab-menu-note muted small">{t('tabs.noMatch')}</p>}
          {matches.map((s) => {
            const key = sessionKey(s);
            const here = open.has(key);
            return (
              <button
                key={key}
                type="button"
                aria-current={here ? 'true' : undefined}
                disabled={full && !here}
                onClick={() => {
                  onDone();
                  onOpenSession({ provider: s.provider, id: s.id });
                }}
              >
                {'status' in s && <StatusDot status={s.status} size={7} />}
                <ProviderMark provider={s.provider} size={11} />
                <span className="menu-text">
                  {('status' in s ? folderOf(s) : s.folder || folderName(s.cwd || ''))} · {s.title || t('sidebar.untitled')}
                </span>
                {'status' in s && <span className="muted small">{t(`status.${s.status}`)}</span>}
              </button>
            );
          })}
        </>
      )}
    </div>
  );
}
