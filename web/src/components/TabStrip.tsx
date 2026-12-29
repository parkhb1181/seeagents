import { SessionLabel } from './SessionLabel';
import { maskEmails } from '../lib/format';
import { usePopoverFocus } from './usePopoverFocus';
import { IconButton, InlineError, EmptyState, Button } from './common';
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type RefObject, type KeyboardEvent as ReactKeyboardEvent, type PointerEvent as ReactPointerEvent } from 'react';
import { ArrowLeft, ChevronDown, FolderOpen, Grid2X2, History, Plus, Terminal as TerminalIcon, X } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { useSessionMeta, useSettings } from '../state/app';
import { phoneMode } from '../lib/phone';
import { folderOf, searchable, sessionKey } from '../lib/status';
import { folderName, isTerminal, newTerminalRef, type TerminalState } from '../lib/terminals';
import { isDraftPane } from '../lib/draftPane';
import { paneKey } from '../lib/layout';
import { popoverPosition } from '../lib/popover';
import type { BoardProvider, BoardSession, HistoryItem, LayoutPane, PaneRef, TerminalRef } from '../types';
import { Dialog, ProviderMark, StatusDot } from './ui';
import { Menu, MenuItemButton, navigateMenu } from './Menu';
import { SessionNameInput, sessionMenuItems } from './SessionMenu';
import { useSessionContextMenu, type MenuAnchor } from './useSessionContextMenu';
import type { ArchiveSession } from '../lib/archive';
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
  onArrange?: () => void;
  onMove: (from: number, to: number) => void;
  onNewSession: (provider?: BoardProvider) => void;
  onTerminal: (term: TerminalRef) => void;
  onOpenSession: (ref: PaneRef) => void;
}

/** Primary tab label: the session title, or the terminal folder. */
function tabTitle(p: LayoutPane, s: BoardSession | undefined, untitled: string): string {
  if (isTerminal(p)) return folderName(p.cwd);
  return s?.title || untitled;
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
  const { meta, update } = useSessionMeta();
  const { settings: { privacy } } = useSettings();
  const hideEmails = privacy.mask || privacy.redactSecrets;
  const [menu, setMenu] = useState<{ key: string; anchor: MenuAnchor } | null>(null);
  const [renaming, setRenaming] = useState<ArchiveSession | null>(null);
  const [folderError, setFolderError] = useState<string | null>(null);
  const context = useSessionContextMenu((key, anchor) => { setAdding(false); setMenu({ key, anchor }); });
  const addTrigger = useRef<HTMLButtonElement>(null);
  const strip = useRef<HTMLDivElement>(null);
  // Reorder by dragging: which tab, how far, and where it would land.
  const [drag, setDrag] = useState<{ from: number; dx: number; to: number } | null>(null);
  const suppressClick = useRef(false);

  const tabEls = () => Array.from(strip.current?.querySelectorAll<HTMLElement>('[data-tab]') ?? []);

  useEffect(() => {
    if (menu && !panes.some(p => paneKey(p) === menu.key)) setMenu(null);
  }, [menu, panes]);

  useEffect(() => {
    strip.current?.querySelector('[data-tab].active')?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }, [focus, panes.length]);

  const onPointerDown = (e: ReactPointerEvent<HTMLElement>, index: number) => {
    if (e.button !== 0 || !e.currentTarget.contains(e.target as Node) || (e.target as HTMLElement).closest('.tab-close')) return;
    const startX = e.clientX;
    const el = e.currentTarget;
    let active = false;
    let destination = index;
    const rects = tabEls().map((t) => t.getBoundingClientRect());
    const move = (ev: PointerEvent) => {
      if (context.wasHeld(paneKey(panes[index]))) return;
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
          const key = paneKey(p);
          const m = meta[key] ?? {};
          const session: ArchiveSession | null = isTerminal(p) || isDraftPane(p) ? null : (s ?? { provider: p.provider, id: p.id, title: m.title || m.archiveTitle });
          const title = isDraftPane(p) ? t('library.newSession') : !s && session ? m.title || m.archiveTitle || t('sidebar.untitled') : tabTitle(p, s, t('sidebar.untitled'));
          const shownTitle = maskEmails(title, hideEmails);
          const menuAnchor = menu?.key === key ? menu.anchor : undefined;
          const path = s ? maskEmails(s.cwd || folderOf(s), hideEmails) : undefined;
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
              {renaming && sessionKey(renaming) === key ? <SessionNameInput
                name={m.title || renaming.title || ''} onSave={title => update(key, { title })} onClose={() => setRenaming(null)}
              /> : <button
                type="button"
                role="tab"
                id={props.panelPrefix && `${props.panelPrefix}-${i}-tab`}
                aria-controls={props.panelPrefix && `${props.panelPrefix}-${i}`}
                className="tab-main"
                aria-selected={i === focus}
                tabIndex={i === focus ? 0 : -1}
                title={isTerminal(p) ? maskEmails(p.cwd, hideEmails) : path ? `${maskEmails(title, hideEmails)} · ${path}` : maskEmails(title, hideEmails)}
                aria-description={path}
                onClick={() => { if (menuAnchor) setMenu(null); if (!suppressClick.current) onFocus(i); }}
                onDoubleClick={session ? () => setRenaming(session) : undefined}
                {...(session ? context.bindings(key) : {})}
                aria-expanded={session ? Boolean(menuAnchor) : undefined}
                onKeyDown={(e) => {
                  if (session && context.onKeyDown(key, e)) return;
                  if (session && e.key === 'F2') { e.preventDefault(); setRenaming(session); return; }
                  onTabKey(e, i);
                }}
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
                    {isDraftPane(p) ? <Plus size={12} aria-hidden="true" /> : <ProviderMark provider={p.provider} size={11} />}
                  </>
                )}
                <SessionLabel title={maskEmails(title, hideEmails)} titleClassName="tab-title" />
                {s && <span className="sr-only">{t(`status.${s.status}`)}</span>}
              </button>}
              <button type="button" className="tab-close" tabIndex={-1} aria-label={t('tabs.close', { title: shownTitle })} title={isTerminal(p) ? t('tabs.closeTerminal', { name: shownTitle }) : t('tabs.close', { title: shownTitle })} onClick={() => onClose(i)}>
                <X size={12} aria-hidden="true" />
              </button>
              {session && menuAnchor && <Menu anchor={menuAnchor} align="left" label={t('sidebar.rowMenu', { title: shownTitle })} onClose={() => setMenu(null)} items={[
                ...sessionMenuItems(t, session, m, {
                  update: change => update(key, change),
                  rename: () => setRenaming(session),
                  reportLocalError: phoneMode() ? undefined : setFolderError,
                }),
                { key: 'close', label: t('tabs.close', { title: shownTitle }), separator: true, onSelect: () => onClose(i) },
              ]} />}
            </div>
          );
        })}
      </div>
      <div className="tab-add-wrap">
        <IconButton className="tab-add" label={t('library.newSession')} disabled={panes.length >= props.max}
          onClick={() => { setAdding(false); props.onNewSession(); }}>
          <Plus size={16} aria-hidden="true" />
        </IconButton>
        <IconButton ref={addTrigger} className="tab-options" label={t('tabs.add')} aria-haspopup="dialog"
          aria-expanded={adding} onClick={() => setAdding(v => !v)}>
          <ChevronDown size={13} aria-hidden="true" />
        </IconButton>
        {adding && <AddMenu {...props} trigger={addTrigger} onDone={() => setAdding(false)} />}
      </div>
      {props.onArrange && props.panes.length > 1 && <IconButton className="tab-arrange" label={t('tabs.arrange')} onClick={props.onArrange}>
        <Grid2X2 size={16} aria-hidden="true" />
      </IconButton>}
      {folderError && <Dialog title={t('ev.error')} onClose={() => setFolderError(null)}><InlineError>{folderError}</InlineError></Dialog>}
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
  trigger,
}: TabStripProps & { onDone: () => void; trigger?: RefObject<HTMLButtonElement | null> }) {
  const { t } = useT();
  const [view, setView] = useState<'root' | 'terminal' | 'sessions'>('root');
  const [query, setQuery] = useState('');
  const [history, setHistory] = useState<HistoryItem[]>([]);
  const [error, setError] = useState<string | null>(null);
  const box = useRef<HTMLDivElement>(null);
  const phone = phoneMode();
  const { meta, settings } = useSettings();
  const sessionMeta = settings.sessionMeta;
  const hideEmails = settings.privacy.mask || settings.privacy.redactSecrets;
  const [validating, setValidating] = useState(false);
  const validationLock = useRef(false);
  const mounted = useRef(false);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  const [folderPath, setFolderPath] = useState('');

  useLayoutEffect(() => {
    const anchor = trigger?.current;
    const menu = box.current;
    if (!menu || !anchor) return;
    const place = () => {
      const rect = anchor.getBoundingClientRect();
      const at = popoverPosition(rect, { width: menu.offsetWidth, height: menu.offsetHeight },
        { width: window.innerWidth, height: window.innerHeight }, 'left', false);
      menu.style.left = (at.left - rect.left) + 'px';
    };
    place();
    const observer = new ResizeObserver(place);
    const tabs = anchor.closest('.tab-strip')?.querySelector('.tab-list');
    if (tabs) observer.observe(tabs);
    observer.observe(menu);
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    return () => {
      observer.disconnect();
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
    };
  }, [trigger]);
  usePopoverFocus(box, true, onDone, { trigger });
  useEffect(() => {
    // The first control of each view takes the focus.
    const selector = view === 'sessions' ? 'input[type="search"]' : 'input, button:not(:disabled)';
    box.current?.querySelector<HTMLElement>(selector)?.focus();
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
    const words = searchable(query).split(/\s+/).filter(Boolean);
    const items: (BoardSession | HistoryItem)[] = [...sessions];
    const seen = new Set(sessions.map(sessionKey));
    for (const h of history) if (!seen.has(sessionKey(h))) {
      const custom = sessionMeta?.[sessionKey(h)]?.title?.trim();
      items.push(custom ? { ...h, title: custom } : h);
    }
    return items
      .sort((a, b) => (b.updated_at ?? '').localeCompare(a.updated_at ?? ''))
      .filter((s) => {
        if (!query.trim() && sessionMeta?.[sessionKey(s)]?.archived) return false;
        const hay = searchable(`${('status' in s ? folderOf(s) : s.folder) ?? ''} ${s.title} ${s.cwd ?? ''} ${s.provider} ${s.id}`);
        return words.every((w) => hay.includes(w));
      })
      .slice(0, 60);
  }, [sessions, history, query, sessionMeta]);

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
    <div ref={box} className="menu tab-menu" role="dialog" aria-label={t('tabs.add')}
      onKeyDown={event => {
        if (event.key === 'Tab') {
          const controls = box.current?.querySelectorAll<HTMLElement>('button:not(:disabled), input:not(:disabled)');
          if (controls?.length && event.target === controls[event.shiftKey ? 0 : controls.length - 1]) {
            if (event.shiftKey) event.preventDefault();
            trigger?.current?.focus();
            onDone();
          }
        } else navigateMenu(event);
      }}>
      {full && <p className="tab-menu-note muted small">{t('tabs.full', { n: max })}</p>}
      {view === 'root' && (
        <>
          {AGENTS.filter(a => settings.providers[a.provider]).map((a) => (
            <MenuItemButton
              key={a.provider}
              disabled={full}
              onClick={() => {
                trigger?.current?.focus();
                onDone();
                onNewSession(a.provider);
              }}
            >
              <ProviderMark provider={a.provider} size={12} />
              <span className="menu-text">{t('tabs.newSession', { agent: a.name })}</span>
            </MenuItemButton>
          ))}
          <hr className="menu-sep" aria-hidden="true" />
          {!phone && (
            <MenuItemButton disabled={full} onClick={() => setView('terminal')}>
              <TerminalIcon size={14} aria-hidden="true" />
              <span className="menu-text">{t('tabs.terminal')}</span>
            </MenuItemButton>
          )}
          <MenuItemButton onClick={() => setView('sessions')}>
            <History size={14} aria-hidden="true" />
            <span className="menu-text">{t('tabs.openSession')}</span>
          </MenuItemButton>
        </>
      )}
      {view === 'terminal' && (
        <>
          <button type="button" className="tab-menu-back" disabled={validating} onClick={() => { setError(null); setView('root'); }}>
            <ArrowLeft size={14} aria-hidden="true" />
            <span className="menu-text">{t('tabs.pickFolder')}</span>
          </button>
          {folders.length === 0 && <EmptyState className="tab-menu-note muted small">{t('tabs.noFolders')}</EmptyState>}
          {folders.slice(0, 12).map((f) => (
            <MenuItemButton key={f} title={maskEmails(f, hideEmails)} disabled={validating} onClick={() => terminal(f)}>
              <FolderOpen size={14} aria-hidden="true" />
              <span className="menu-text">
                {maskEmails(folderName(f), hideEmails)} <span className="muted">{maskEmails(f, hideEmails)}</span>
              </span>
            </MenuItemButton>
          ))}
          <hr className="menu-sep" aria-hidden="true" />
          {meta?.platform === 'macos' ? <MenuItemButton disabled={validating} onClick={browse}>
            <FolderOpen size={14} aria-hidden="true" />
            <span className="menu-text">{t('tabs.browse')}</span>
          </MenuItemButton> : <form className="tab-menu-note" onSubmit={e => { e.preventDefault(); if (folderPath.trim()) terminal(folderPath.trim()); }}>
            <label className="field"><span>{t('library.folderManual')}</span><input className="input" value={folderPath} onChange={e => setFolderPath(e.target.value)} /></label>
            <Button type="submit" small disabled={validating || !folderPath.trim()}>{t('tabs.terminal')}</Button>
          </form>}
          {error && <InlineError className="small tab-menu-note">{error}</InlineError>}
        </>
      )}
      {view === 'sessions' && (
        <>
          {error && <InlineError className="small tab-menu-note">{error}</InlineError>}
          <div className="tab-menu-search">
            <IconButton label={t('tabs.back')} onClick={() => setView('root')}>
              <ArrowLeft size={14} aria-hidden="true" />
            </IconButton>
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
          {matches.length === 0 && <EmptyState className="tab-menu-note muted small">{t('tabs.noMatch')}</EmptyState>}
          {matches.map((s) => {
            const key = sessionKey(s);
            const here = open.has(key);
            return (
              <MenuItemButton
                key={key}
                aria-current={here ? 'true' : undefined}
                disabled={full && !here}
                onClick={() => {
                  onDone();
                  onOpenSession({ provider: s.provider, id: s.id });
                }}
              >
                {'status' in s && <StatusDot status={s.status} size={7} />}
                <ProviderMark provider={s.provider} size={11} />
                <SessionLabel
                  title={maskEmails(s.title || t('sidebar.untitled'), hideEmails)}
                  project={maskEmails('status' in s ? folderOf(s) : s.folder || folderName(s.cwd || ''), hideEmails)}
                />
                {'status' in s && <span className="muted small">{t(`status.${s.status}`)}</span>}
              </MenuItemButton>
            );
          })}
        </>
      )}
    </div>
  );
}
