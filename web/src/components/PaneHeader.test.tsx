import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { LANGS, translate } from '../i18n';
import { Menu } from './Menu';
import { PaneHeader, paneViewItems } from './PaneHeader';

describe('pane header', () => {
  it('lists the collapsed secondary buttons in the more menu with labels and state', () => {
    for (const lang of LANGS) {
      const t = (key: Parameters<typeof translate>[1], params?: Parameters<typeof translate>[2]) => translate(lang, key, params);
      const toggleTerminal = vi.fn();
      const items = paneViewItems({
        changes: { pressed: true, disabled: false, onToggle: vi.fn() },
        review: { pressed: false, disabled: true, onToggle: vi.fn() },
        terminal: { pressed: false, disabled: false, onToggle: toggleTerminal },
        goWindow: { disabled: false, onSelect: vi.fn() },
      }, t);
      expect(items.map((i) => i.key)).toEqual(['changes', 'review', 'terminal', 'window']);
      const html = renderToStaticMarkup(<Menu label={t('pane.more')} items={items} onClose={vi.fn()} />);
      for (const key of ['pane.changes', 'review.title', 'terminal.toggle', 'pane.goWindow'] as const) expect(html).toContain(t(key));
      expect(html.match(/role="menuitem"/g)).toHaveLength(4);
      expect(html).toContain('aria-current="true"');
      items.find((i) => i.key === 'terminal')!.onSelect();
      expect(toggleTerminal).toHaveBeenCalledOnce();
    }
  });

  it('leaves terminal and window out where the header never shows them', () => {
    const t = (key: Parameters<typeof translate>[1]) => translate('en', key);
    const items = paneViewItems({
      changes: { pressed: false, disabled: false, onToggle: vi.fn() },
      review: { pressed: false, disabled: false, onToggle: vi.fn() },
    }, t);
    expect(items.map((i) => i.key)).toEqual(['changes', 'review']);
  });

  it('shows the icon buttons inline when the width is unknown or wide', () => {
    const html = renderToStaticMarkup(<PaneHeader
      paneRef={{ provider: 'claude', id: 'x' }} session={undefined} getSessions={() => []} onSwitch={vi.fn()} onRename={vi.fn()}
      title="x" n={1} hasTranscript archive={false} changesOnly={false} review={false} terminal={false}
      onToggleChanges={vi.fn()} onToggleReview={vi.fn()} onToggleTerminal={vi.fn()} />);
    expect(html).toContain('class="pane-head"');
    expect(html).toContain(`aria-label="${translate('en', 'pane.changes')}"`);
  });
});

describe('pane header running clock and ports', () => {
  it('hides the clock when the turn start is unknown and shows the turn time otherwise', async () => {
    const { RunningElapsed } = await import('./PaneHeader');
    expect(renderToStaticMarkup(<RunningElapsed startedAt={null} />)).toBe('');
    const html = renderToStaticMarkup(<RunningElapsed startedAt={Date.now() - 3 * 60_000} />);
    expect(html).toMatch(/3/);
    expect(html).not.toMatch(/19/);
  });

  it('collapses port chips before the title has to give way', async () => {
    const { portChips } = await import('./PortLinks');
    expect(portChips(0, false)).toEqual({ inline: 0, more: 0 });
    expect(portChips(1, false)).toEqual({ inline: 1, more: 0 });
    expect(portChips(3, false)).toEqual({ inline: 1, more: 2 });
    expect(portChips(1, true)).toEqual({ inline: 1, more: 0 });
    expect(portChips(2, true)).toEqual({ inline: 0, more: 2 });
  });
});
