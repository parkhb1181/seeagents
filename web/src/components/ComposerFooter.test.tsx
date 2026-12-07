import { renderToStaticMarkup as render } from 'react-dom/server';
import { beforeAll, expect, it, vi } from 'vitest';
import { I18nContext, LANGS, translate } from '../i18n';
import { currentOption, optionLabel, type PermAxis, type PermCatalog, type PermPicks } from '../lib/perm';
import { mockRequest } from '../mock/server';
import type { BoardProvider, ProviderModels } from '../types';
import { ComposerFooter } from './ComposerFooter';
import { ModelCard } from './ModelCard';
import { PermissionMenu } from './PermissionModes';

const providers = ['claude', 'codex', 'antigravity'] as const;
let catalog: PermCatalog;
let models: Record<BoardProvider, ProviderModels>;

beforeAll(async () => {
  catalog = await mockRequest('GET', '/api/permission-modes', null) as PermCatalog;
  models = await mockRequest('GET', '/api/models', null) as typeof models;
});

// Exercise every option and every combination of Codex's independent axes,
// including an axis that inherits its default from the CLI configuration.
function combinations(axes: PermAxis[]): PermPicks[] {
  return axes.reduce<PermPicks[]>((picks, axis) => picks.flatMap(pick => [
    pick, ...axis.options.map(option => ({ ...pick, [axis.id]: option.id })),
  ]), [{}]);
}

it.each(LANGS)('keeps the same compact control slots for every permission combination in %s', lang => {
  const t = translate.bind(null, lang);
  for (const provider of providers) {
    const axes = catalog[provider];
    const list = models[provider];
    const chosen = { model: '', effort: '', fast: '' };
    const model = <ModelCard list={list} current={{ ...chosen, model: list.models[0].id, effort: 'high' }}
      chosen={chosen} onChange={vi.fn()} onReset={vi.fn()} />;
    for (const picks of combinations(axes)) {
      const label = axes.map(axis => {
        const option = axis.options.find(o => o.id === currentOption(axis, picks));
        return option ? optionLabel(t, provider, option) : t('perm.fromConfig');
      }).join(' · ');
      const html = render(<I18nContext.Provider value={{ lang, t }}>
        <ComposerFooter session={{ context: { used: 10, window: 100 }, tokens: { input: 10, output: 0, cache_read: 0, cache_creation: 0, total: 10, requests: 1, estimated: false } }}
          compacting={false} model={model}
          permissions={<PermissionMenu provider={provider} axes={axes} picks={picks} onPick={vi.fn()} />} />
      </I18nContext.Provider>);
      expect(html).toMatch(/class="composer-model"><div class="model-card-wrap"><button[^>]*class="foot-pick"/);
      expect(html).toMatch(/<\/div><\/div><div class="composer-permissions"><div class="perm-compact"><button[^>]*class="foot-pick[^\"]*"/);
      expect(html).toContain(`<span class="perm-summary">${render(<>{label}</>)}</span>`);
      expect(html).toContain(`aria-label="${render(<>{t('perm.title')}: {label}</>)}"`);
    }
  }
});

