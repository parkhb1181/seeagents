import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { Sidebar } from './Sidebar';
import { buildBoard } from '../mock/fixtures';
import { allSessions, sessionKey } from '../lib/status';
import type { SessionMeta } from '../types';
import { LANGS, I18nContext, translate } from '../i18n';

const mock = vi.hoisted(() => ({ meta: {} as Record<string, SessionMeta> }));
vi.mock('../state/app', async importOriginal => {
  const actual = await importOriginal<typeof import('../state/app')>();
  return {
    ...actual,
    useBoard: () => ({ refresh: vi.fn() }),
    useSessionMeta: () => ({ meta: mock.meta, update: vi.fn(), updateMany: vi.fn(), baseline: undefined }),
  };
});
vi.mock('./SidebarFoot', () => ({ SidebarFoot: () => null }));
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
