import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { DelegateModelPicker, delegateTargets } from './DelegateModelPicker';

const state = vi.hoisted(() => ({ delegateModel: 'claude/sonnet', session: {} as Record<string, unknown> }));

vi.mock('../state/app', async () => {
  const { DEFAULT_SETTINGS } = await import('../state/defaults');
  return { useSettings: () => ({ settings: { ...DEFAULT_SETTINGS, providers: { codex: true, claude: false, antigravity: true },
    delegateModel: state.delegateModel, sessionMeta: state.session }, patch: vi.fn() }) };
});
vi.mock('./useModelCatalog', () => ({ useModelCatalog: () => null }));

it('offers only the agents turned on in Settings as delegation targets', () => {
  expect(delegateTargets({ codex: true, claude: false, antigravity: true })).toEqual(['codex', 'antigravity']);
  const html = renderToStaticMarkup(<DelegateModelPicker />);
  expect(html).toContain('prov-codex');
  expect(html).toContain('prov-antigravity');
  expect(html).not.toContain('prov-claude');
  // A saved default pointing at the turned-off Claude shows as automatic, as the server uses it.
  expect(html).toMatch(/<label class="seg on"><input[^>]*checked=""\/>Automatic/);
});

it('does not inherit a turned-off agent as the session default label', () => {
  state.session = { 'codex:one': { delegateModel: '' } };
  const html = renderToStaticMarkup(<DelegateModelPicker session="codex:one" />);
  expect(html).not.toContain('Claude');
  expect(html).not.toContain('prov-claude');
});
