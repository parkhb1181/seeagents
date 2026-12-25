import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { CommandPalette, buildPaletteItems, filterCommands, isPaletteKey, moveSelection, type Props } from './CommandPalette';
import { GitBar } from './GitBar';
import { Markdown } from './Markdown';
import { LinkButtons } from './TranscriptBlocks';
import { api } from '../api';
import { translate } from '../i18n';
import * as phone from '../lib/phone';
import { openWebLink, recentPrs } from '../lib/recentPrs';
import { prepareRecovery, savedValueKey, saveValue } from '../lib/recoveryStorage';
import { buildBoard } from '../mock/fixtures';

const props = (): Props => ({
  sessions: Object.values(buildBoard().groups).flat(),
  providers: { claude: true, codex: true, antigravity: true },
  canTogglePane: true, canToggleSidebar: true, mask: true,
  onClose: vi.fn(), onNew: vi.fn(), onSession: vi.fn(), onNextNeeds: vi.fn(), onSidebar: vi.fn(),
  onPane: vi.fn(), onLibrary: vi.fn(), onTheme: vi.fn(), onHelp: vi.fn(),
});
const t = (key: Parameters<typeof translate>[1], params?: Parameters<typeof translate>[2]) => translate('en', key, params);

describe('CommandPalette', () => {
  it('renders an accessible picker for commands and sessions', () => {
    const html = renderToStaticMarkup(createElement(CommandPalette, props()));
    expect(html).toContain('role="dialog"');
    expect(html).toContain('role="combobox"');
    expect(html).toContain('role="listbox"');
    expect(html).toContain('aria-selected="true"');
    expect(html).toContain('Claude Code');
    expect(html).toContain('Codex');
    expect(html).toContain('Antigravity');
  });

  it('filters and dispatches provider, library, pane, theme and session commands', () => {
    const p = props();
    const items = buildPaletteItems(p, t);
    const execute = (id: string) => items.find((item) => item.id === id)!.run();
    expect(filterCommands(items, 'new CODEX').map((item) => item.id)).toEqual(['new-codex']);
    execute('new-codex');
    execute('review');
    execute('terminal');
    execute('sidebar');
    execute('next-needs');
    execute('search');
    execute('usage');
    execute('theme-dark');
    execute('help');
    const s = p.sessions[0];
    execute('session-' + s.provider + ':' + s.id);
    expect(p.onNew).toHaveBeenCalledWith('codex');
    expect(p.onPane).toHaveBeenCalledWith('review');
    expect(p.onPane).toHaveBeenCalledWith('terminal');
    expect(p.onSidebar).toHaveBeenCalled();
    expect(p.onNextNeeds).toHaveBeenCalled();
    expect(p.onLibrary).toHaveBeenCalledWith('search');
    expect(p.onLibrary).toHaveBeenCalledWith('usage');
    expect(p.onTheme).toHaveBeenCalledWith('dark');
    expect(p.onHelp).toHaveBeenCalled();
    expect(p.onSession).toHaveBeenCalledWith({ provider: s.provider, id: s.id });
    expect(filterCommands(items, 'no such command xyz')).toHaveLength(0);
  });

  it('excludes unavailable actions and deduplicates historical sessions', () => {
    const p = { ...props(), canTogglePane: false, canToggleSidebar: false };
    p.providers.codex = false;
    const s = p.sessions[0];
    const items = buildPaletteItems(p, t, [
      { provider: s.provider, id: s.id, title: 'duplicate', cwd: '', folder: null, updated_at: '' },
      { provider: 'claude', id: 'older', title: 'Archived work', cwd: '/demo', folder: 'demo', updated_at: '' },
    ]);
    expect(items.filter((i) => i.id === 'session-' + s.provider + ':' + s.id)).toHaveLength(1);
    for (const id of ['new-codex', 'review', 'terminal', 'sidebar']) expect(items.some((i) => i.id === id)).toBe(false);
    filterCommands(items, 'archived work')[0].run();
    expect(p.onSession).toHaveBeenCalledWith({ provider: 'claude', id: 'older' });
  });

  it('finds a name whether its letters are composed or not', () => {
    const composed = '프로젝트';
    const names = [composed, composed.normalize('NFD')];
    expect(names[1]).not.toBe(composed);
    const items = names.map(label => ({ id: label, label, icon: null, run: vi.fn() }));
    for (const query of names) expect(filterCommands(items, query)).toHaveLength(2);
  });

  it('wraps keyboard selection at both ends and handles empty lists', () => {
    expect(moveSelection(0, 4, -1)).toBe(3);
    expect(moveSelection(3, 4, 1)).toBe(0);
    expect(moveSelection(0, 0, 1)).toBe(0);
  });

  it('uses Ctrl/Cmd+Shift+P without taking over session search', () => {
    const key = { key: 'P', ctrlKey: true, metaKey: false, shiftKey: true, altKey: false };
    expect(isPaletteKey(key)).toBe(true);
    expect(isPaletteKey({ ...key, ctrlKey: false, metaKey: true })).toBe(true);
    expect(isPaletteKey({ ...key, key: 'K' })).toBe(false);
    expect(isPaletteKey({ ...key, shiftKey: false })).toBe(false);
    expect(isPaletteKey({ ...key, altKey: true })).toBe(false);
  });
});

describe('recent pull requests', () => {
  const url = (n: number) => 'https://github.com/team/editor/pull/' + n;
  const entries = () => buildPaletteItems(props(), t).filter(item => item.id.startsWith('pr-'));

  beforeEach(async () => {
    const rows = new Map([['seeagents.apiToken', 'fixture-login']]);
    vi.stubGlobal('window', {});
    vi.stubGlobal('localStorage', {
      getItem: (k: string) => rows.get(k) ?? null, setItem: (k: string, v: string) => rows.set(k, v),
    });
    vi.stubGlobal('fetch', vi.fn(async () => Response.json({ key: btoa('X'.repeat(32)) })));
    await prepareRecovery();
    vi.spyOn(api, 'openUrl').mockResolvedValue({ ok: true });
  });
  afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

  it('records GitBar and chat clicks, searches by number, repo and title, and reopens the exact URL', async () => {
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
    const pr = { url: url(123), number: 123, title: 'Fix scrolling', state: 'OPEN', checks: [] };
    vi.spyOn(api, 'getGit').mockResolvedValue({ branch: 'feature', gh: true, ahead: 0, behind: 0, pr });
    let view!: ReactTestRenderer;
    await act(async () => {
      view = create(createElement(GitBar, { pane: { provider: 'codex', id: 'test' }, title: 'Session', dirty: false, revision: { branch: 'feature', commit: '', repo: true, cwd: '', diff: '', truncated: false }, onInsert: vi.fn(), onChanged: vi.fn() }));
    });
    expect(entries()).toEqual([]);
    await act(async () => view.root.findByProps({ className: 'git-pr' }).props.onClick({ preventDefault: vi.fn() }));
    await act(async () => view.update(createElement(Markdown, { text: '[review](' + url(42) + ')' })));
    await act(async () => view.root.findByType('a').props.onClick({ preventDefault: vi.fn() }));
    expect(entries().map(i => i.label)).toEqual(['PR #42 team/editor', 'PR #123 Fix scrolling']);
    await act(async () => view.update(createElement(LinkButtons, { text: url(7) })));
    await act(async () => view.root.findByType('button').props.onClick());
    await act(async () => view.unmount());
    expect(entries()[0].label).toBe('PR #7 team/editor');
    const [item] = filterCommands(entries(), '#123 EDITOR scrolling');
    await item.run();
    expect(api.openUrl).toHaveBeenLastCalledWith(pr.url);
    expect(entries()[0].label).toBe('PR #123 Fix scrolling');
    vi.spyOn(phone, 'phoneMode').mockReturnValue(true);
    expect(entries()).toEqual([]);
  });

  it('keeps ten distinct URLs in recency order and retains a known title on a chat visit', async () => {
    for (let n = 1; n <= 11; n++) await openWebLink(url(n), 'Title ' + n);
    await openWebLink(url(4));
    expect(recentPrs().map(p => p.number)).toEqual([4, 11, 10, 9, 8, 7, 6, 5, 3, 2]);
    expect(recentPrs()[0].title).toBe('Title 4');
    await openWebLink(url(4) + '#discussion');
    expect(recentPrs().map(p => p.number)).toEqual([4, 11, 10, 9, 8, 7, 6, 5, 3, 2]);
    expect(recentPrs()[0]).toMatchObject({ url: url(4) + '#discussion', title: 'Title 4' });
    await openWebLink('https://git.example.org/team/other/pull/4#discussion');
    expect(recentPrs().slice(0, 2).map(p => p.repo)).toEqual(['team/other', 'team/editor']);
  });

  it('keeps the latest PR URL and known title across changes in repository casing', async () => {
    await openWebLink(url(42), 'Fix scrolling');
    const latest = 'https://github.com/Team/Editor/pull/42/checks';
    await openWebLink(latest);
    expect(recentPrs()).toEqual([{ url: latest, repo: 'Team/Editor', number: 42, title: 'Fix scrolling' }]);
  });

  it('ignores corrupt storage, duplicates, invalid destinations and failed opens', async () => {
    localStorage.setItem(savedValueKey('recent-prs')!, 'broken');
    expect(entries()).toEqual([]);
    saveValue('recent-prs', { url: url(1) });
    expect(entries()).toEqual([]);
    const http = url(2).replace('https:', 'http:');
    await openWebLink(http);
    await openWebLink('https://github.com/team/editor/issues/3');
    vi.mocked(api.openUrl).mockRejectedValueOnce(new Error('failed'));
    await expect(openWebLink(url(4))).rejects.toThrow();
    expect(entries()).toEqual([]);
    saveValue('recent-prs', [null, 1, { url: {} }, { url: http }, { url: 'javascript:alert(1)' },
      { url: 'https://:80/o/r/pull/1' }, { url: url(2) + '#' + '한'.repeat(700) },
      { url: url(5), title: {} }, { url: url(5) }]);
    expect(entries().map(i => i.label)).toEqual(['PR #5 team/editor']);
  });
});
