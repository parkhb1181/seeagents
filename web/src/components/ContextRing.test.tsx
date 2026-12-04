import { renderToStaticMarkup as render } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { allSessions } from '../lib/status';
import { createLiveStore } from '../lib/useLive';
import { buildBoard } from '../mock/fixtures';
import { SessionComposer } from './SessionComposer';
import { I18nContext, LANGS, translate } from '../i18n';
import { ComposerFooter } from './ComposerFooter';
import { ContextRing, UsageSummary } from './ContextRing';

const tokens = { input: 1_200_000, output: 85_000, cache_read: 12_500, cache_creation: 1200, requests: 30, total: 1_298_700, estimated: false };
const context = { used: 84_000, window: 200_000 };

it.each(LANGS)('renders one context ring and three localized usage lines in %s', lang => {
  const t = translate.bind(null, lang);
  const label = t('ctx.ring', { pct: 42, used: '84K', size: '200K' });
  const html = render(<I18nContext.Provider value={{ lang, t }}>
    <ContextRing context={context} tokens={tokens} compacting={false} />
  </I18nContext.Provider>);
  expect(html.match(/<svg /g)).toHaveLength(1);
  expect(html).toContain(`aria-label="${label}"`);
  expect(render(<I18nContext.Provider value={{ lang, t }}>
    <UsageSummary label={label} tokens={tokens} />
  </I18nContext.Provider>)).toBe(`<strong>${label}</strong><span>${t('ctx.io', { input: '1.2M', output: '85K' })}</span><span>${t('ctx.cache', { read: '13K', write: '1.2K' })}</span>`);
});

it('keeps unavailable permission and context slots aligned and preserves access to tokens', () => {
  for (const missing of [null, undefined, { used: 100, window: 0 }]) {
    const html = render(<ComposerFooter session={{ tokens, context: missing }} compacting={false}
      model={<button>Model</button>} permissions={null} />);
    expect(html).toContain('<div class="composer-model"><button>Model</button></div><div class="composer-permissions"></div><div class="ctx-wrap">');
    expect(html).toContain('aria-label="Context unavailable"');
    expect(html).not.toContain('0%');
  }
});

it('clamps the ring to its window and distinguishes estimates from measured values', () => {
  expect(render(<ContextRing context={{ used: 350_000, window: 200_000 }} tokens={tokens} compacting={false} />))
    .toContain('Context 100% · 350K / 200K');
  expect(render(<UsageSummary label="Context unavailable" tokens={{ ...tokens, estimated: true }} />))
    .toContain('Input ≈1.2M · Output ≈85K');
});

it.each(['claude', 'antigravity', 'codex'] as const)('uses the shared input and ordered control slots for %s', provider => {
  const session = { ...allSessions(buildBoard()).find(s => s.provider === provider)!, context };
  const html = render(<SessionComposer session={session} activeRun={false} title={session.title}
    outbox={{ add: vi.fn(), sent: vi.fn(), failed: vi.fn(), discard: vi.fn() }} onSwitch={vi.fn()}
    getHistory={() => []} feed={createLiveStore()} refreshBoard={vi.fn()} />);
  const slots = ['composer-box', '<textarea', 'composer-foot', 'composer-model', 'composer-permissions', 'ctx-wrap'];
  let at = -1;
  for (const slot of slots) {
    expect(html.indexOf(slot)).toBeGreaterThan(at);
    at = html.indexOf(slot);
  }
  expect(html).not.toContain('dock-bar');
});
