import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { Sidebar } from './Sidebar';
import { buildBoard } from '../mock/fixtures';
import { allSessions, sessionKey } from '../lib/status';
import type { SessionMeta } from '../types';
import { LANGS, I18nContext, translate } from '../i18n';
import { runningAgents } from './AgentsButton';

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
