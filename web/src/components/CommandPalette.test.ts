import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { CommandPalette, buildPaletteItems, filterCommands, isPaletteKey, moveSelection, type Props } from './CommandPalette';
import { translate } from '../i18n';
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
