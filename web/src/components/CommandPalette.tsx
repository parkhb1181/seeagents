import { EmptyState } from './common';
import { useEffect, useId, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { BellRing, Command, Search, Settings, PanelLeft, GitCompare, GitPullRequest, TerminalSquare, Users, ChartColumn, SunMoon, Keyboard } from 'lucide-react';
import { useT, type TKey, type TParams } from '../i18n';
import { api } from '../api';
import { maskEmails } from '../lib/format';
import { openWebLink, recentPrs } from '../lib/recentPrs';
import type { BoardProvider, BoardSession, HistoryItem, PaneRef, ThemeSetting } from '../types';
import { Dialog, ProviderMark } from './ui';
import { folderOf, searchable, sessionKey } from '../lib/status';
import './CommandPalette.css';

export const PALETTE_KEY = 'seeagents:pane-command';
export type PaneCommand = 'review' | 'terminal';
export function isPaletteKey(e: Pick<globalThis.KeyboardEvent, 'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey' | 'key'>) {
  return (e.ctrlKey || e.metaKey) && e.shiftKey && !e.altKey && e.key.toLowerCase() === 'p';
}

export interface PaletteItem {
  id: string;
  label: string;
  detail?: string;
  terms?: string;
  icon: ReactNode;
  run: () => void;
}

export function filterCommands(items: PaletteItem[], query: string) {
  const words = searchable(query).trim().split(/\s+/).filter(Boolean);
  return items.filter((item) => {
    const text = searchable([item.label, item.detail, item.terms].join(' '));
    return words.every((word) => text.includes(word));
  }).slice(0, 80);
}

export function moveSelection(index: number, count: number, step: -1 | 1) {
  return count ? (index + step + count) % count : 0;
}

export interface Props {
  sessions: BoardSession[];
  providers: Record<BoardProvider, boolean>;
  canTogglePane: boolean;
  mask: boolean;
  canToggleSidebar: boolean;
  onClose: () => void;
  onNew: (provider: BoardProvider) => void;
  onSession: (ref: PaneRef) => void;
  onNextNeeds: () => void;
  onSidebar: () => void;
  onPane: (command: PaneCommand) => void;
  onLibrary: (view: 'search' | 'usage') => void;
  onTheme: (theme: ThemeSetting) => void;
  onHelp: () => void;
}

export function buildPaletteItems(props: Props, t: (key: TKey, params?: TParams) => string, history: HistoryItem[] = [], prs = recentPrs()) {
  const items: PaletteItem[] = [];
  const add = (id: string, label: string, icon: ReactNode, run: () => void, terms?: string) =>
    items.push({ id, label, icon, run, terms });
  const icon = (Icon: typeof Command) => <Icon size={16} aria-hidden="true" />;
  for (const [provider, name] of [['claude', 'Claude Code'], ['codex', 'Codex'], ['antigravity', 'Antigravity']] as const) {
    if (props.providers[provider]) add('new-' + provider, t('palette.newSession', { provider: name }), <ProviderMark provider={provider} />, () => props.onNew(provider), 'new session');
  }
  add('next-needs', t('set.scNeeds'), icon(BellRing), props.onNextNeeds, 'next needs input waiting');
  add('settings', t('nav.settings'), icon(Settings), () => { location.hash = '#/settings'; }, 'settings preferences');
  add('accounts', t('nav.accounts'), icon(Users), () => { location.hash = '#/accounts'; }, 'accounts');
  if (props.canToggleSidebar) add('sidebar', t('nav.toggleSidebar'), icon(PanelLeft), props.onSidebar, 'sidebar toggle');
  if (props.canTogglePane) {
    add('review', t('palette.diff'), icon(GitCompare), () => props.onPane('review'), 'diff review');
    add('terminal', t('palette.terminal'), icon(TerminalSquare), () => props.onPane('terminal'), 'terminal');
  }
  add('search', t('library.search'), icon(Search), () => props.onLibrary('search'), 'search history');
  add('usage', t('usage.title'), icon(ChartColumn), () => props.onLibrary('usage'), 'usage');
  for (const [theme, label] of [['dark', 'set.dark'], ['light', 'set.light'], ['system', 'set.followSystem']] as const) {
    add('theme-' + theme, t('set.theme') + ': ' + t(label), icon(SunMoon), () => props.onTheme(theme), 'theme ' + theme);
  }
  add('help', t('keys.title'), icon(Keyboard), props.onHelp, 'shortcuts help');
  for (const pr of prs) {
    items.push({
      id: 'pr-' + pr.url, icon: icon(GitPullRequest),
      label: t('palette.pr', { n: pr.number, pr: maskEmails(pr.title || pr.repo, props.mask) }),
      detail: pr.title ? maskEmails(pr.repo, props.mask) : undefined,
      run: () => openWebLink(pr.url).catch(() => {}),
    });
  }
  for (const s of props.sessions) {
    items.push({
      id: 'session-' + sessionKey(s), label: maskEmails(s.title || t('sidebar.untitled'), props.mask),
      detail: maskEmails(folderOf(s), props.mask), terms: s.provider + ' ' + maskEmails(s.cwd ?? '', props.mask) + ' ' + s.id + ' session',
      icon: <ProviderMark provider={s.provider} />,
      run: () => props.onSession({ provider: s.provider, id: s.id }),
    });
  }
  const current = new Set(props.sessions.map(sessionKey));
  for (const s of history) {
    if (current.has(sessionKey(s))) continue;
    current.add(sessionKey(s));
    items.push({
      id: 'session-' + sessionKey(s), label: maskEmails(s.title || t('sidebar.untitled'), props.mask),
      detail: maskEmails(s.folder || s.provider, props.mask), terms: s.provider + ' ' + maskEmails(s.cwd, props.mask) + ' ' + s.id + ' session',
      icon: <ProviderMark provider={s.provider} />, run: () => props.onSession({ provider: s.provider, id: s.id }),
    });
  }
  return items;
}

export function CommandPalette(props: Props) {
  const { t } = useT();
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const [prs] = useState(recentPrs);
  const listId = useId();
  const list = useRef<HTMLUListElement>(null);
  const [history, setHistory] = useState<{ query: string; items: HistoryItem[] }>({ query: '', items: [] });
  useEffect(() => {
    const q = query.trim();
    if (!q) return;
    let live = true;
    const timer = setTimeout(() => {
      api.getHistory(q).then((page) => { if (live) setHistory({ query: q, items: page.items }); }, () => {});
    }, 250);
    return () => { live = false; clearTimeout(timer); };
  }, [query]);
  const items = buildPaletteItems(props, t, history.query === query.trim() ? history.items : [], prs);
  const visible = filterCommands(items, query);
  const index = Math.min(active, Math.max(0, visible.length - 1));
  useEffect(() => { list.current?.children[index]?.scrollIntoView?.({ block: 'nearest' }); }, [index, query]);
  const run = (item: PaletteItem) => { props.onClose(); item.run(); };
  const onKey = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.nativeEvent.isComposing || e.keyCode === 229) return;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      setActive(moveSelection(index, visible.length, e.key === 'ArrowDown' ? 1 : -1));
    } else if (e.key === 'Enter' && visible[index]) {
      e.preventDefault();
      run(visible[index]);
    }
  };
  return (
    <Dialog title={t('palette.title')} onClose={props.onClose}>
      <div className="palette">
        <div className="search palette-search">
          <Search size={16} aria-hidden="true" />
          <input role="combobox" aria-autocomplete="list" aria-label={t('palette.placeholder')} aria-expanded="true" aria-controls={listId}
            aria-activedescendant={visible[index] ? listId + '-' + index : undefined}
            placeholder={t('palette.placeholder')} value={query} onKeyDown={onKey}
            onChange={(e) => { setQuery(e.target.value); setActive(0); }} />
        </div>
        <ul className="palette-list" role="listbox" id={listId} ref={list}>
          {visible.map((item, i) => (
            <li key={item.id} id={listId + '-' + i} role="option" aria-selected={i === index}
              className={i === index ? 'palette-active' : ''} onMouseDown={(e) => e.preventDefault()}
              onMouseEnter={() => setActive(i)} onClick={() => run(item)}>
              {item.icon}<span className="palette-label">{item.label}</span>
              {item.detail && <span className="palette-detail">{item.detail}</span>}
            </li>
          ))}
        </ul>
        {!visible.length && <EmptyState role="status">{t('palette.empty')}</EmptyState>}
        <p className="muted small palette-hint"><kbd>↑</kbd> <kbd>↓</kbd> · <kbd>Enter</kbd> · <kbd>Esc</kbd></p>
      </div>
    </Dialog>
  );
}
