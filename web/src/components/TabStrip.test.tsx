import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { AddMenu, TabStrip, type TabStripProps } from './TabStrip';
import { TerminalPane } from './TerminalPane';
import { I18nContext, LANGS, translate } from '../i18n';
import { sessionTermId } from '../lib/terminals';

const remote = vi.hoisted(() => ({ phone: false }));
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
    expect(html).toContain('aria-selected="true" tabindex="0" title="/tmp/project"');
    expect(html).toContain('aria-label="Close project"');
    expect(html).toContain('aria-label="Add tab"');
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
    const pane = renderToStaticMarkup(<TerminalPane term={term} index={0} count={1} focused drag={null} onFocus={vi.fn()} onClose={vi.fn()} />);
    expect(pane).toContain('Terminals are unavailable remotely.');
    remote.phone = false;
  });
  it('uses a stable, collision-resistant drawer id', () => {
    expect(sessionTermId('claude', 'a/b')).toMatch(/^s-[0-9a-f]{64}$/);
    expect(sessionTermId('claude', 'a/b')).not.toBe(sessionTermId('claude', 'a_b'));
  });
});
