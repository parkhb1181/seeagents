import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it } from 'vitest';
import { ModelCard } from './ModelCard';

it('displays an unfamiliar effort returned by the provider', () => {
  const pick = { model: 'm', effort: 'custom-effort', fast: '' };
  const html = renderToStaticMarkup(createElement(ModelCard, {
    current: pick, chosen: pick, list: { models: [], efforts: [], fast: [], default_model: null, default_effort: null },
    onChange() {}, onReset() {},
  }));
  expect(html).toContain('custom-effort');
  expect(html).not.toContain('composer.effortLevels');
});
