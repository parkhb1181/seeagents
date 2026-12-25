import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { expect, it, vi } from 'vitest';
import { api } from '../api';
import { buildAccounts, buildBoard, buildDashboard } from '../mock/fixtures';
import { Tray } from './Tray';

const accounts = buildAccounts().slice(0, 2);
accounts[0].label = 'Work person@example.com';
accounts[0].email = null;
accounts[1].email = 'other@example.com';
const board = buildBoard();
Object.assign(board.groups.needs[0], { title: 'Help user@example.com', project: 'folder@example.com' });
const preferences = { loaded: true, settings: { privacy: { mask: true } }, recheck: vi.fn(async () => {}) };
function stubPage() {
  const page = Object.assign(new EventTarget(), { hidden: false });
  const win = new EventTarget();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('document', page);
  vi.stubGlobal('window', win);
  return { page, win };
}
vi.mock('../state/app', () => ({
  useSettings: () => preferences,
  useData: () => ({ board: { data: board, refresh: vi.fn() }, dashboard: { data: buildDashboard(accounts, 'en') } }),
}));

it('masks embedded addresses in the recommendation, quota rows and session labels only when enabled', () => {
  const render = () => renderToStaticMarkup(createElement(Tray));
  const masked = render();
  expect(masked).toContain('<b>Work p•••@•••.com</b>');
  expect(masked).not.toContain('@example.com');
  const { privacy } = preferences.settings;
  privacy.mask = false;
  try {
    const visible = render();
    expect(visible.match(/person@example.com/g)).toHaveLength(2);
    for (const name of ['other', 'user', 'folder']) expect(visible).toContain(name + '@example.com');
    preferences.loaded = false;
    expect(render()).not.toContain('@example.com');
  } finally { privacy.mask = preferences.loaded = true; }
});

it('asks for the settings once when shown again, and shows no address before the answer', async () => {
  const { page, win } = stubPage();
  const { privacy } = preferences.settings;
  privacy.mask = false;
  let answer!: () => void;
  preferences.recheck.mockImplementation(() => new Promise<void>(resolve => { answer = resolve; }));
  let view!: ReactTestRenderer;
  const visible = () => JSON.stringify(view.toJSON()).includes('person@example.com');
  const tell = (target: EventTarget, type: string) => act(async () => { target.dispatchEvent(new Event(type)); });
  try {
    await act(async () => { view = create(createElement(Tray)); });
    await tell(win, 'focus');
    expect(preferences.recheck).not.toHaveBeenCalled();
    expect(visible()).toBe(true);
    // The popover hides as soon as it loses the focus; some systems report only one of these.
    for (const leave of [() => tell(win, 'blur'), async () => { page.hidden = true; await tell(page, 'visibilitychange'); }]) {
      preferences.recheck.mockClear();
      await leave();
      expect(visible()).toBe(false);
      page.hidden = false;
      await tell(page, 'visibilitychange');
      await tell(win, 'focus');
      expect(preferences.recheck).toHaveBeenCalledOnce();
      expect(visible()).toBe(false);
      await act(async () => answer());
      expect(visible()).toBe(true);
    }
    // Left again before the answer: that answer is no longer the latest.
    await tell(win, 'blur');
    await tell(win, 'focus');
    const early = answer;
    await tell(win, 'blur');
    await act(async () => early());
    expect(visible()).toBe(false);
  } finally {
    privacy.mask = true;
    preferences.recheck.mockReset();
    await act(async () => view.unmount());
    vi.unstubAllGlobals();
  }
});

it('masks addresses in refresh errors', async () => {
  stubPage();
  const refresh = vi.spyOn(api, 'refreshAll').mockRejectedValue(new Error('Sync person@example.com'));
  let view!: ReactTestRenderer;
  try {
    await act(async () => { view = create(createElement(Tray)); });
    await act(async () => view.root.findAllByType('button')[0].props.onClick());
    expect(view.root.findByProps({ role: 'alert' }).children.join('')).toContain('Sync p•••@•••.com');
  } finally {
    refresh.mockRestore();
    await act(async () => view.unmount());
    vi.unstubAllGlobals();
  }
});

it('leaves out what the work screen leaves out', async () => {
  stubPage();
  const before = { ...board.groups };
  const settings = preferences.settings as Record<string, unknown>;
  const row = (id: string, cwd = '/w/app') => ({ ...before.needs[0], id, provider: 'claude' as const, title: id, cwd, project: null, updated_at: '2026-12-25T10:00:00Z' });
  const failed = [row('archived'), row('in-hidden', '/w/hidden'), row('in-stored', '/w/stored'), row('earlier'), row('shown'), row('waiting')];
  Object.assign(board.groups, { needs: [], running: [], stopped: [], unknown: [], done: [], failed: failed.map(s => ({ ...s, status: 'failed' as const })) });
  Object.assign(settings, {
    sessionMeta: { 'claude:archived': { archived: true, archiveUpdatedAt: '2026-12-25T10:00:00Z' }, 'claude:shown': { archived: false } },
    sidebarFolders: { 'project:/w/hidden': 'hidden', 'project:/w/stored': 'archived', 'project:/w/app': null },
  });
  const link = (from: string, pending: boolean) => ({ from: { provider: 'claude' as const, id: from }, to: { provider: 'codex' as const, id: 'next-' + from }, title: '', marker: from, pending, started_at: 0 });
  const links = vi.spyOn(api, 'conversationLinks').mockResolvedValue([link('earlier', false), link('waiting', true)]);
  let view!: ReactTestRenderer;
  try {
    await act(async () => { view = create(createElement(Tray)); });
    const opened = view.root.findAllByType('a').map(a => decodeURIComponent(String(a.props.href))).filter(href => href.includes('open='));
    expect(opened).toEqual(['#/?open=claude:shown', '#/?open=claude:waiting']);
    expect(JSON.stringify(view.toJSON())).toContain('Failed 2');
  } finally {
    Object.assign(board.groups, before);
    delete settings.sessionMeta;
    delete settings.sidebarFolders;
    links.mockRestore();
    await act(async () => view.unmount());
    vi.unstubAllGlobals();
  }
});
