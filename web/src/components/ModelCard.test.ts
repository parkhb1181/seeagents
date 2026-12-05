import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it } from 'vitest';
import { effortSliderState, fromSlug, ModelCard, modelEfforts, sessionPick, startChoice } from './ModelCard';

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

it.each([1, 2, 3, 4, 5, 6])('aligns the native thumb, rail fill and all %i label centers', (count) => {
  const efforts = Array.from({ length: count }, (_, i) => `level-${i}`);
  for (const width of [160, 215, 286]) {
    for (let i = 0; i < count; i++) {
      const { index, value, inset, fill } = effortSliderState(efforts, efforts[i], null);
      const thumbWidth = 13;
      const labelCenter = (i + 0.5) * width / count;
      const edge = width * inset / 100;
      const inputWidth = width - 2 * edge + thumbWidth;
      const travel = inputWidth - thumbWidth;
      const thumbCenter = (width - inputWidth) / 2 + thumbWidth / 2 + travel * fill / 100;
      expect(index).toBe(i);
      expect(value).toBe(i);
      expect(thumbCenter).toBeCloseTo(labelCenter);
      expect(edge + (width - 2 * edge) * fill / 100).toBeCloseTo(labelCenter);
      expect(fill).toBeGreaterThanOrEqual(0);
      expect(fill).toBeLessThanOrEqual(100);
    }
  }
});

it('recomputes the level and position for the selected model, inheriting provider levels when needed', () => {
  const list = {
    models: [
      { id: 'five', label: 'Five', efforts: ['low', 'medium', 'high', 'xhigh', 'max'], fast: [] },
      { id: 'two', label: 'Two', efforts: ['low', 'high'], fast: [] },
      { id: 'inherit', label: 'Inherit', efforts: [], fast: [] },
    ],
    efforts: ['medium', 'high', 'max'], fast: [], default_model: null, default_effort: 'high',
  };
  const state = (model: string) => effortSliderState(modelEfforts(list, model), 'high', list.default_effort);
  expect(state('five')).toEqual({ index: 2, value: 2, inset: 10, fill: 50 });
  expect(state('two')).toEqual({ index: 1, value: 1, inset: 25, fill: 100 });
  expect(state('inherit')).toEqual({ index: 1, value: 1, inset: 50 / 3, fill: 50 });
  expect(modelEfforts(list, 'unknown')).toEqual(list.efforts);
});

it('uses a supported default rather than mistaking an unknown effort for the first stop', () => {
  const efforts = ['low', 'medium', 'high'];
  expect(effortSliderState(efforts, 'max', 'medium')).toMatchObject({ index: 1, value: 1, fill: 50 });
  expect(effortSliderState(efforts, '', 'high')).toMatchObject({ index: 2, value: 2, fill: 100 });
  expect(effortSliderState(efforts, 'low', 'high')).toMatchObject({ index: 0, value: 0, fill: 0 });
  expect(effortSliderState(efforts, 'max', 'ultra')).toMatchObject({ index: -1, value: 0, fill: 0 });
  expect(effortSliderState(efforts, '', null)).toMatchObject({ index: -1, value: 0, fill: 0 });
  expect(effortSliderState([], 'high', 'high')).toEqual({ index: -1, value: 0, inset: 0, fill: 0 });
});

it('reads the model a Claude session reports as the alias the picker lists', () => {
  const list = {
    models: [{ id: 'opus', label: 'Opus', efforts: [], fast: [] }, { id: 'haiku', label: 'Haiku', efforts: [], fast: [] }],
    efforts: ['low', 'high'], fast: [], default_model: null, default_effort: null,
  };
  expect(sessionPick(list, 'claude', 'claude-haiku-4-5-20251001', null)).toEqual({ model: 'haiku', effort: '' });
  expect(sessionPick(list, 'claude', 'opus', 'low')).toEqual({ model: 'opus', effort: 'low' });
  // Unknown to the picker: shown as reported, never as the default.
  expect(sessionPick(list, 'claude', 'claude-mystery-1', null)).toEqual({ model: 'claude-mystery-1', effort: '' });
  expect(sessionPick(list, 'claude', null, null)).toEqual({ model: '', effort: '' });
  expect(sessionPick(null, 'codex', 'gpt-6', 'high')).toEqual({ model: 'gpt-6', effort: 'high' });
});

it('keeps only the model and effort actually chosen when a session starts', () => {
  expect(startChoice({ model: 'haiku', effort: 'low' })).toEqual({ model: 'haiku', effort: 'low' });
  expect(startChoice({ model: 'haiku', effort: '', fast: undefined })).toEqual({ model: 'haiku' });
  expect(startChoice({ model: '', effort: '' })).toBeNull();
  expect(startChoice({})).toBeNull();
});

it('shows the chosen model and effort instead of Default on the chip', () => {
  const list = {
    models: [{ id: 'haiku', label: 'Haiku', efforts: [], fast: [] }],
    efforts: ['low', 'high'], fast: [], default_model: null, default_effort: null,
  };
  const pick = { model: 'haiku', effort: 'low', fast: '' };
  const html = renderToStaticMarkup(createElement(ModelCard, { current: pick, chosen: pick, list, onChange() {}, onReset() {} }));
  expect(html).toContain('Haiku');
  expect(html).not.toContain('Default');
});
