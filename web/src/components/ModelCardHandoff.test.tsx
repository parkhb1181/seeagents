import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { ModelCard } from './ModelCard';
import { ConfirmDialog } from './ui';
import type { BoardProvider, ProviderModels } from '../types';
import { handoffTargets } from '../lib/conversations';

const list = { models: [{ id: 'gpt', label: 'GPT', efforts: [], fast: [] }], efforts: [], fast: [], default_model: 'gpt', default_effort: '' } as unknown as ProviderModels;
const pick = { model: '', effort: '', fast: '' };
const all = { codex: true, claude: true, antigravity: true };
const card = (current: BoardProvider, blocked?: string, enabled: Partial<Record<BoardProvider, boolean>> = all) => renderToStaticMarkup(
  <ModelCard list={list} current={pick} chosen={pick} onChange={vi.fn()} onReset={vi.fn()} inline
    handoff={{ current, targets: handoffTargets(current, enabled), blocked, onPick: vi.fn() }} />,
);
const mark = (html: string, name: string) => html.match(new RegExp(`<button[^>]*class="mc-agent[^"]*"[^>]*>(?:(?!</button>).)*${name}</span></button>`))?.[0] ?? '';

it('offers the three agents and keeps the current one off', () => {
  const html = card('codex');
  expect(mark(html, 'Codex')).toContain('disabled=""');
  expect(mark(html, 'Claude')).not.toContain('disabled=""');
  expect(mark(html, 'Antigravity')).not.toContain('disabled=""');
});

it('turns every mark off while the session is busy', () => {
  const html = card('claude', 'busy');
  for (const name of ['Codex', 'Claude', 'Antigravity']) expect(mark(html, name)).toContain('disabled=""');
});

it('confirms a handoff with a primary button, not a destructive one', () => {
  const html = renderToStaticMarkup(
    <ConfirmDialog title="Go?" onClose={vi.fn()} confirmLabel="Confirm" confirmVariant="primary" onConfirm={vi.fn()}><p>b</p></ConfirmDialog>,
  );
  expect(html).toContain('btn-primary');
  expect(html).not.toContain('btn-danger');
});

it('offers no agent that is turned off in Settings', () => {
  expect(handoffTargets('codex', { codex: true, claude: true, antigravity: false })).toEqual(['claude']);
  const html = card('codex', undefined, { codex: true, claude: true, antigravity: false });
  expect(mark(html, 'Claude')).not.toBe('');
  expect(mark(html, 'Antigravity')).toBe('');
});
