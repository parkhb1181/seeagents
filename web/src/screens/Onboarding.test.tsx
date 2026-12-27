import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';

const found = vi.hoisted(() => ({ installed: [] as string[] | null | undefined }));
vi.mock('../state/app', async original => ({
  ...await original<typeof import('../state/app')>(),
  useSettings: () => ({ settings: {}, meta: { installed: found.installed } }),
  useDashboard: () => ({ refresh() {} }),
}));
import { Onboarding } from './Workspace';

beforeEach(() => vi.stubGlobal('document', { createElement: () => ({}) }));
afterEach(() => vi.unstubAllGlobals());
const page = () => renderToStaticMarkup(<Onboarding count={0} onNew={() => {}} onFind={() => {}} />);

it('asks for an agent first when none is installed', () => {
  found.installed = [];
  expect(page()).toContain('https://code.claude.com/docs/en/setup');
  found.installed = ['codex'];
  expect(page()).toContain('Codex');
  expect(page()).not.toContain('https://code.claude.com/docs/en/setup');
});

it('says nothing about it when that is not known', () => {
  found.installed = null;
  expect(page()).not.toContain('https://code.claude.com/docs/en/setup');
});
