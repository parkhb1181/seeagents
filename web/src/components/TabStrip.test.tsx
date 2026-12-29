import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { api } from '../api';
import { MenuItemButton } from './Menu';
import { AddMenu, TabStrip, type TabStripProps } from './TabStrip';
import { TerminalPane } from './TerminalPane';
import { I18nContext, LANGS, translate } from '../i18n';
import { discardLayoutTerminals, drawerOpen, sessionTermId, setDrawerOpen } from '../lib/terminals';

import { DEFAULT_SETTINGS } from '../state/defaults';
import { drawerMax } from './TerminalDrawer';
import type { BoardSession } from '../types';

const remote = vi.hoisted(() => ({ phone: false, codexEnabled: true, mask: false }));
vi.mock('../state/app', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../state/app')>();
  return { ...actual, useSettings: () => ({ settings: { ...DEFAULT_SETTINGS, providers: { ...DEFAULT_SETTINGS.providers, codex: remote.codexEnabled }, privacy: { ...DEFAULT_SETTINGS.privacy, mask: remote.mask } }, meta: null }) };
});
vi.mock('../lib/phone', () => ({ phoneMode: () => remote.phone }));

const term = { provider: 'terminal' as const, id: 'term-abc', cwd: '/tmp/project' };
const props: TabStripProps = {
  panes: [{ provider: 'claude', id: 'session-1' }, term],
  focus: 1, max: 4, byKey: new Map(), sessions: [], folders: ['/tmp/project'],
  onFocus: vi.fn(), onClose: vi.fn(), onMove: vi.fn(), onNewSession: vi.fn(),
  onTerminal: vi.fn(), onOpenSession: vi.fn(),
};

describe('workspace tab components', () => {
  it('renders session and terminal tabs with focused semantics and a close action', () => {
    const html = renderToStaticMarkup(<TabStrip {...props} />);
    expect(html).toContain('role="tablist"');
    expect(html.match(/role="tab"/g)).toHaveLength(2);
    // Only session tabs, not terminal tabs, advertise a session context menu.
    expect(html.match(/aria-haspopup="menu"/g)).toHaveLength(1);
    expect(html).toContain('aria-keyshortcuts="Shift+F10"');
    expect(html).toContain('aria-selected="true" tabindex="0" title="/tmp/project"');
    expect(html).toContain('aria-label="Close project"');
    expect(html).toContain('aria-label="Add tab"');
  });
  it('shows one session title line and exposes the full folder path on desktop and phone', () => {
    const session = { id: 'session-1', provider: 'claude', title: 'Fix title cache', project: 'seeagents', cwd: '/work/seeagents', status: 'running' } as BoardSession;
    for (const phone of [false, true]) {
      remote.phone = phone;
      const html = renderToStaticMarkup(<TabStrip {...props} byKey={new Map([['claude:session-1', session]])} />);
      expect(html).toContain('title="Fix title cache · /work/seeagents"');
      expect(html).toContain('aria-description="/work/seeagents"');
      expect(html).toContain('class="session-label-title tab-title">Fix title cache</span>');
      expect(html).not.toContain('session-label-project');
    }
    remote.phone = false;
  });
  it('hides an email address in every label of a tab', () => {
    remote.mask = true;
    const session = { id: 'session-1', provider: 'claude', title: 'alice@example.com', project: 'seeagents', cwd: '/work/seeagents', status: 'running' } as BoardSession;
    const html = renderToStaticMarkup(<TabStrip {...props} byKey={new Map([['claude:session-1', session]])} />);
    remote.mask = false;
    expect(html).toContain('tab-close');
    expect(html).not.toContain('alice@example.com');
  });
  it('renders all provider choices and the terminal option in all languages', () => {
    remote.phone = false;
    for (const lang of LANGS) {
      const html = renderToStaticMarkup(<I18nContext.Provider value={{ lang, t: (key, params) => translate(lang, key, params) }}>
        <AddMenu {...props} onDone={vi.fn()} />
      </I18nContext.Provider>);
      for (const agent of ['Claude', 'Codex', 'Antigravity']) {
        expect(html).toContain(translate(lang, 'tabs.newSession', { agent }));
      }
      expect(html).toContain(translate(lang, 'tabs.terminal'));
      expect(html).toContain(translate(lang, 'tabs.openSession'));
    }
  });
  it('prevents new items at the limit, and hides the terminal option remotely', () => {
    remote.phone = false;
    const full = renderToStaticMarkup(<AddMenu {...props} max={2} onDone={vi.fn()} />);
    expect(full.match(/disabled=""/g)).toHaveLength(4);
    expect(full).toContain('Close a tab to add another.');
    remote.phone = true;
    const phone = renderToStaticMarkup(<AddMenu {...props} onDone={vi.fn()} />);
    expect(phone).not.toContain('>Terminal<');
    expect(phone).toContain('Open existing session');
    const pane = renderToStaticMarkup(<TerminalPane term={term} index={0} count={1} focused onFocus={vi.fn()} onClose={vi.fn()} />);
    expect(pane).toContain('Terminals are unavailable remotely.');
    remote.phone = false;
  });
  it('uses a stable, collision-resistant drawer id', () => {
    expect(sessionTermId('claude', 'a/b')).toMatch(/^s-[0-9a-f]{64}$/);
    expect(sessionTermId('claude', 'a/b')).not.toBe(sessionTermId('claude', 'a_b'));
  });
});


it('filters disabled providers out of the add menu', () => {
  remote.codexEnabled = false;
  try {
    const html = renderToStaticMarkup(<AddMenu {...props} onDone={vi.fn()} />);
    expect(html).not.toContain(translate('en', 'tabs.newSession', { agent: 'Codex' }));
    expect(html).toContain(translate('en', 'tabs.newSession', { agent: 'Claude' }));
  } finally { remote.codexEnabled = true; }
});

it('finds an existing session whether the letters of its folder are composed or not', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.spyOn(api, 'getHistory').mockResolvedValue({ items: [], total: 0 });
  const composed = '프로젝트';
  const names = [composed, composed.normalize('NFD')];
  const sessions = names.map((name, i) => ({ id: 's' + i, provider: 'claude', title: 'Work ' + i, project: name, cwd: '/w/' + name, status: 'done', updated_at: '' }) as BoardSession);
  let view!: ReactTestRenderer;
  try {
    await act(async () => { view = create(<AddMenu {...props} sessions={sessions} onDone={vi.fn()} />); });
    await act(async () => view.root.findAllByType(MenuItemButton).at(-1)!.props.onClick());
    for (const query of names) {
      await act(async () => view.root.findByProps({ type: 'search' }).props.onChange({ target: { value: query } }));
      expect(view.root.findAllByType(MenuItemButton)).toHaveLength(2);
    }
  } finally {
    await act(async () => view?.unmount());
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('limits terminal resizing to the visible drawer cap', () => {
  expect(drawerMax(800)).toBe(360);
  expect(drawerMax(300)).toBe(135);
  expect(drawerMax(200)).toBe(90);
});


it('discards terminal tabs and drawer shells with a non-restored desktop layout, never remotely', () => {
  const store = new Map<string, string>();
  vi.stubGlobal('localStorage', { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => store.set(k, v) });
  const close = vi.fn().mockResolvedValue({ closed: true });
  try {
    setDrawerOpen('claude:session-1', true);
    discardLayoutTerminals(props.panes, true, close);
    expect(close).not.toHaveBeenCalled();
    expect(drawerOpen('claude:session-1')).toBe(true);
    discardLayoutTerminals(props.panes, false, close);
    expect(close.mock.calls).toEqual([[sessionTermId('claude', 'session-1')], [term.id]]);
    expect(drawerOpen('claude:session-1')).toBe(false);
  } finally { vi.unstubAllGlobals(); }
});
