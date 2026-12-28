import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it } from 'vitest';
import { defaultModelLabel, fromSlug, ModelCard, modelEfforts, modelLabel, sessionPick, startChoice } from './ModelCard';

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

it('inherits provider effort options only when the model has no levels of its own', () => {
  const list = { models: [{ id: 'mini', label: 'Mini', efforts: ['low'], fast: [] }],
    efforts: ['medium', 'high'], fast: [], default_model: null, default_effort: 'high' };
  expect(modelEfforts(list, 'mini')).toEqual(['low']);
  expect(modelEfforts(list, 'custom')).toEqual(['medium', 'high']);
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

it('embeds the model, effort and fast controls directly inside a delegate picker', () => {
  const pick = { model: 'test', effort: 'high', fast: 'priority' };
  const list = {
    models: [{ id: 'test', label: 'Test model', efforts: ['low', 'high'], fast: [{ id: 'priority', name: 'Fast', description: '' }] }],
    efforts: [], fast: [], default_model: null, default_effort: null,
  };
  const html = renderToStaticMarkup(createElement(ModelCard, {
    inline: true, current: pick, chosen: pick, list, onChange() {}, onReset() {},
  }));
  expect(html).toContain('role="group"');
  expect(html).toContain('class="mc-model"');
  expect(html).toMatch(/type="range"[^>]*max="1"[^>]*value="1"/);
  expect(html.match(/role="radiogroup"/g)).toHaveLength(1);
  expect(html.match(/checked=""/g)).toHaveLength(1);
  expect(html).toContain('Fast');
  expect(html).not.toContain('aria-haspopup="dialog"');
});

it('keeps the inherited effort as a distinct slider stop in new session forms', () => {
  const list = { models: [], efforts: ['low', 'high'], fast: [], default_model: null, default_effort: 'high' };
  const chosen = { model: '', effort: '', fast: '' };
  const html = renderToStaticMarkup(createElement(ModelCard, {
    inline: true, includeDefault: true, current: { ...chosen, effort: 'high' }, chosen, list, onChange() {}, onReset() {},
  }));
  expect(html).toMatch(/type="range"[^>]*max="2"[^>]*value="0"/);
});

it('lights the model chip only for a supported ultra-fast tier', () => {
  const list = { models: [], efforts: [], default_model: null, default_effort: null,
    fast: [{ id: 'priority', name: 'Fast', description: '' }, { id: 'ultrafast', name: 'Ultra fast', description: '' }] };
  const chip = (fast: string) => {
    const pick = { model: 'test', effort: '', fast };
    return renderToStaticMarkup(createElement(ModelCard, { list, current: pick, chosen: pick, onChange() {}, onReset() {} }));
  };
  expect(chip('ultrafast')).toContain('mc-ultra-bolt');
  for (const other of ['', 'priority', 'unavailable']) expect(chip(other)).not.toContain('mc-ultra-bolt');
});

it('names the inherited model even when another model is explicitly selected', () => {
  const list = { models: [{ id: 'base', label: 'Base model', efforts: [], fast: [] }],
    efforts: [], fast: [], default_model: 'base', default_effort: null };
  const chosen = { model: 'custom', effort: '', fast: '' };
  const props = { inline: true, list, current: chosen, chosen, onChange() {}, onReset() {} };
  const html = renderToStaticMarkup(createElement(ModelCard, props));
  expect(html).toContain('CLI default · Base model');
  expect(html).toMatch(/value="custom" selected="">custom/);
  const session = renderToStaticMarkup(createElement(ModelCard, {
    ...props, sessionModel: { id: 'base', label: 'base-version-2' },
    chosen: { ...chosen, model: '' }, current: { ...chosen, model: 'base' },
  }));
  expect(session).toMatch(/value="" selected="">Session model · base-version-2/);
  const unknown = renderToStaticMarkup(createElement(ModelCard, {
    ...props, list: { ...list, default_model: null }, chosen: { ...chosen, model: '' },
  }));
  expect(unknown).toMatch(/value="" selected="">Selected at runtime/);
});

it('names a reported model by its picker label, keeping the version a Claude id carries', () => {
  const claude = {
    models: [{ id: 'opus', label: 'Opus', efforts: [], fast: [] }, { id: 'haiku', label: 'Haiku', efforts: [], fast: [] }],
    efforts: ['low', 'high'], fast: [], default_model: null, default_effort: null,
  };
  expect(modelLabel(claude, 'claude', 'claude-opus-5-5')).toBe('Opus 5.5');
  expect(modelLabel(claude, 'claude', 'claude-haiku-4-5-20251001')).toBe('Haiku 4.5');
  expect(modelLabel(claude, 'claude', 'opus')).toBe('Opus');
  expect(modelLabel(claude, 'claude', 'claude-mystery-1')).toBe('Mystery 1');
  expect(modelLabel(claude, 'claude', 'us.anthropic.claude-opus-5-6-v1:0')).toBe('Opus 5.6');
  expect(modelLabel(claude, 'claude', 'opus[1m]')).toBe('Opus (1M)');
  // The list names today's version; a session of an older one keeps its own.
  const named = { ...claude, models: claude.models.map(m => m.id === 'opus' ? { ...m, label: 'Opus 5.6' } : m), default_model: 'opus' };
  expect(modelLabel(named, 'claude', 'opus')).toBe('Opus 5.6');
  expect(modelLabel(named, 'claude', 'claude-opus-4-7')).toBe('Opus 4.7');
  expect(defaultModelLabel(named)).toBe('Opus 5.6');
  expect(modelLabel(null, 'claude', 'claude-opus-5-5')).toBe('Opus 5.5');
  const codex = { models: [{ id: 'gpt-5.5', label: 'GPT-5.5', efforts: ['high'], fast: [] }], efforts: [], fast: [], default_model: null, default_effort: null };
  expect(modelLabel(codex, 'codex', 'gpt-5.5')).toBe('GPT-5.5');
  const agy = { models: [{ id: 'gemini-4-neon', label: 'Gemini 4 Neon', efforts: ['high'], fast: [] }], efforts: [], fast: [], default_model: null, default_effort: null };
  expect(modelLabel(agy, 'antigravity', 'gemini-4-neon-high')).toBe('Gemini 4 Neon');
});

it('shows the readable session model and effort on the chip, the raw id in its tooltip', () => {
  const list = { models: [{ id: 'opus', label: 'Opus', efforts: [], fast: [] }], efforts: ['low', 'high'], fast: [], default_model: null, default_effort: null };
  const html = renderToStaticMarkup(createElement(ModelCard, {
    list, current: { model: 'opus', effort: 'high', fast: '' }, chosen: { model: '', effort: '', fast: '' },
    sessionModel: { id: 'opus', label: modelLabel(list, 'claude', 'claude-opus-5-5'), raw: 'claude-opus-5-5' },
    onChange() {}, onReset() {},
  }));
  expect(html).toContain('<span class="model-label">Opus 5.5</span>');
  expect(html).toContain('model-effort-label');
  expect(html).toMatch(/title="[^"]*claude-opus-5-5"/);
});
