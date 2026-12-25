import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { FolderHeading } from './FolderHeading';
import { Sidebar } from './Sidebar';
import { buildBoard } from '../mock/fixtures';
import { allSessions, sessionKey } from '../lib/status';
import type { SessionMeta } from '../types';
import { LANGS, I18nContext, translate } from '../i18n';
import { runningAgents } from './AgentsButton';
import { ConfirmDialog, Dialog } from './ui';
import { api } from '../api';
import { conversationMap, type ConversationLink } from '../lib/conversations';

const mock = vi.hoisted(() => ({ meta: {} as Record<string, SessionMeta> }));
vi.mock('../state/app', async importOriginal => {
  const actual = await importOriginal<typeof import('../state/app')>();
  return {
    ...actual,
    useBoard: () => ({ refresh: vi.fn() }),
    useDashboard: () => ({ data: undefined }),
    useSessionMeta: () => ({ meta: mock.meta, update: vi.fn(), updateMany: vi.fn(), baseline: undefined }),
  };
});
vi.mock('react-dom', async importOriginal => ({ ...await importOriginal<object>(), createPortal: (node: unknown) => node }));
vi.mock('../lib/phone', () => ({ phoneMode: () => false }));

describe('sidebar archive section', () => {
  it('is last, collapsed by default, counts older archived keys and omits archived cards from normal groups in every language', () => {
    const [a, b] = allSessions(buildBoard());
    mock.meta = { [sessionKey(a)]: { archived: true }, 'codex:old': { archived: true } };
    for (const lang of LANGS) {
      const html = renderToStaticMarkup(<I18nContext.Provider value={{ lang, t: (key, params) => translate(lang, key, params) }}>
        <Sidebar open narrow={false} onToggle={vi.fn()} sessions={[a, b]} loading={false}
          paneNumbers={new Map()} focusedKey={null} focusNo={1} canSplit hiddenDone={0}
          searchRef={{ current: null }} onOpen={vi.fn()} onOpenNew={vi.fn()} onOpenWindow={vi.fn()}
          onDragStart={vi.fn()} libraryView={null} onNewSession={vi.fn()} onPalette={vi.fn()} onLibrary={vi.fn()} />
      </I18nContext.Provider>);
      expect(html).toContain(`${translate(lang, 'sidebar.archived')} (2)`);
      expect(html).toMatch(/class="archive-toggle"[^>]*aria-expanded="false"/);
      expect(html.indexOf('group-history')).toBeLessThan(html.indexOf('group-archived'));
      expect(html).toContain(`data-session-key="${sessionKey(b)}"`);
      expect(html).not.toContain(`data-session-key="${sessionKey(a)}"`);
      expect(html).not.toContain('data-session-key="codex:old"');
    }
    mock.meta = {};
  });
});

describe('folded projects', () => {
  const store = new Map<string, string>();
  const KEY = 'seeagents.sidebar.closed';
  let view: ReactTestRenderer | undefined;
  const sessions = allSessions(buildBoard()).slice(0, 1);
  const open = (links: ConversationLink[] = []) => act(async () => {
    view = create(<Sidebar open narrow={false} onToggle={vi.fn()} sessions={sessions} loading={false}
      paneNumbers={new Map()} focusedKey={null} focusNo={1} canSplit hiddenDone={0}
      searchRef={{ current: null }} onOpen={vi.fn()} onOpenNew={vi.fn()} onOpenWindow={vi.fn()}
      onDragStart={vi.fn()} libraryView={null} onNewSession={vi.fn()} onPalette={vi.fn()} onLibrary={vi.fn()} conversations={conversationMap(links)} />);
  });
  const close = () => act(async () => { view?.unmount(); view = undefined; });
  const heading = () => view!.root.findByType(FolderHeading);
  beforeEach(() => {
    store.clear();
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
    vi.stubGlobal('window', Object.assign(new EventTarget(), { setInterval, clearInterval, setTimeout, clearTimeout }));
    vi.stubGlobal('document', Object.assign(new EventTarget(), { activeElement: null, getElementById: () => null }));
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new Error('offline')));
    vi.stubGlobal('localStorage', {
      getItem: (key: string) => store.get(key) ?? null,
      setItem: (key: string, value: string) => { store.set(key, value); },
      removeItem: (key: string) => { store.delete(key); },
    });
  });
  afterEach(async () => { await close(); vi.unstubAllGlobals(); });

  it('stay folded when the sidebar comes back, until they are unfolded', async () => {
    await open();
    expect(heading().props.open).toBe(true);
    await act(async () => heading().props.onToggle());
    expect(heading().props.open).toBe(false);
    await close();
    await open();
    expect(heading().props.open).toBe(false);
    await act(async () => heading().props.onToggle());
    await close();
    await open();
    expect(heading().props.open).toBe(true);
  });

  it('the trash question says what becomes of the earlier part, and the user hears of checkpoints that stayed', async () => {
    const [s] = sessions;
    const from = { provider: 'antigravity', id: 'before' } as const;
    const link: ConversationLink = { from, to: { provider: s.provider, id: s.id }, title: '', marker: 'm', pending: false, started_at: 1 };
    const branch: ConversationLink = { ...link, to: { provider: s.provider, id: 'branch' }, branch: true };
    const say = (key: 'sidebar.trashEarlier' | 'sidebar.trashEarlierBranch') => translate('en', key, { name: 'Antigravity' });
    const asked = async (links: ConversationLink[]) => {
      await open(links);
      await act(async () => view!.root.findAll(n => n.props.actions?.trash)[0].props.actions.trash(s));
      return view!.root.findByType(ConfirmDialog).findAllByType('p').map(p => p.children.join(''));
    };
    expect(await asked([])).toHaveLength(1);
    await close();
    expect(await asked([{ ...link, branch: true }])).toHaveLength(1);
    await close();
    expect(await asked([branch, link])).toContain(say('sidebar.trashEarlierBranch'));
    await close();
    expect(await asked([link])).toContain(say('sidebar.trashEarlier'));
    const trash = vi.spyOn(api, 'trashSession').mockResolvedValue({ ok: true, moved: 1, checkpoints_left: true });
    await act(async () => view!.root.findByType(ConfirmDialog).props.onConfirm());
    expect(trash).toHaveBeenCalledWith(s.provider, s.id);
    expect(view!.root.findAllByType(ConfirmDialog)).toHaveLength(0);
    const told = view!.root.findByType(Dialog);
    expect(told.props.title).toBe(translate('en', 'sidebar.checkpointsLeftTitle'));
    expect(told.findByType('p').children.join('')).toContain('refs/seeagents/checkpoints/' + s.provider + '/' + s.id);
    trash.mockRestore();
  });

  it('do not pile up for folders that are gone, and a damaged list folds nothing', async () => {
    store.set(KEY, JSON.stringify(Array.from({ length: 500 }, (_, i) => `project:/gone/${i}`)));
    await open();
    await act(async () => heading().props.onToggle());
    const saved = JSON.parse(store.get(KEY)!) as string[];
    expect(saved).toHaveLength(200);
    expect(saved.at(-1)).toBe(heading().props.folderKey);
    await close();
    store.set(KEY, '{broken');
    await open();
    expect(heading().props.open).toBe(true);
  });
});

describe('sidebar footer agent control', () => {
  it.each([true, false])('renders one account entry after the agent badge (open=%s)', open => {
    const sessions = allSessions(buildBoard());
    const count = runningAgents(sessions).count;
    const html = renderToStaticMarkup(<Sidebar open={open} narrow={false} onToggle={vi.fn()} sessions={sessions} loading={false}
      paneNumbers={new Map()} focusedKey={null} focusNo={1} canSplit hiddenDone={0}
      searchRef={{ current: null }} onOpen={vi.fn()} onOpenNew={vi.fn()} onOpenWindow={vi.fn()}
      onDragStart={vi.fn()} libraryView={null} onNewSession={vi.fn()} onPalette={vi.fn()} onAgent={vi.fn()} onLibrary={vi.fn()} />);
    expect(html.match(/class="icon-btn agents-button"/g)).toHaveLength(1);
    expect(html.match(/class="wordmark"/g) ?? []).toHaveLength(open ? 1 : 0);
    expect(html.match(/class="mark"/g) ?? []).toHaveLength(open ? 0 : 1);
    const foot = html.slice(html.indexOf(open ? 'class="sidebar-foot"' : 'class="rail-foot"'));
    expect(foot).toContain('class="icon-btn agents-button"');
    // One badge: the requests waiting for an answer when there are any, else the running count.
    expect(foot.match(/class="agents-count[^"]*"/g)).toHaveLength(1);
    expect(foot).toContain(`aria-label="${translate('en', 'agents.count', { n: count })}`);
    expect(foot).toMatch(/class="agents-count agents-waiting">\d+<\/b>/);
    expect(foot.match(/href="#\/accounts"/g)).toHaveLength(1);
    expect(foot.indexOf('agents-button')).toBeLessThan(foot.indexOf('href="#/accounts"'));
    expect(foot).not.toContain(`aria-label="${translate('en', 'usage.title')}"`);
    expect(foot).toContain('href="#/settings"');
    if (!open) expect(html).toMatch(/class="side-rail"[^>]*><a[^>]*class="rail-mark"[\s\S]*?<\/a><button[^>]*aria-expanded="false"/);
    if (open) {
      const actions = foot.indexOf('class="foot-row"');
      expect(foot.slice(actions)).toMatch(/class="foot-row"><div class="agents-nav/);
      const nav = html.match(/<ul class="sidebar-nav">[\s\S]*?<\/ul>/)?.[0];
      expect(nav).toBeDefined();
      expect(nav).not.toContain('agents-button');
    }
  });
});
