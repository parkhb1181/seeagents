import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it } from 'vitest';
import { fromSlug, ModelCard } from './ModelCard';

it('displays an unfamiliar effort returned by the provider', () => {
  const pick = { model: 'm', effort: 'custom-effort', fast: '' };
  const html = renderToStaticMarkup(createElement(ModelCard, {
    current: pick, chosen: pick, list: { models: [], efforts: [], fast: [], default_model: null, default_effort: null },
    onChange() {}, onReset() {},
  }));
  expect(html).toContain('custom-effort');
  expect(html).not.toContain('composer.effortLevels');
});

it('reads an Antigravity slug as the listed model and its level', () => {
  const list = {
    models: [
      { id: 'gemini-4-neon', label: 'Gemini 4 Neon', efforts: ['low', 'high'], fast: [] },
      { id: 'gemini-pro-orchestrator', label: 'Orchestrator', efforts: [], fast: [] },
    ],
    efforts: [], fast: [], default_model: null, default_effort: null,
  };
  expect(fromSlug(list, 'gemini-4-neon-high')).toEqual({ model: 'gemini-4-neon', effort: 'high' });
  expect(fromSlug(list, 'gemini-pro-orchestrator')).toEqual({ model: 'gemini-pro-orchestrator', effort: '' });
  // A level the model is not listed with, or another model: not ours to split.
  expect(fromSlug(list, 'gemini-4-neon-max')).toBeNull();
  expect(fromSlug(list, 'claude-opus')).toBeNull();
  expect(fromSlug(list, null)).toBeNull();
});
