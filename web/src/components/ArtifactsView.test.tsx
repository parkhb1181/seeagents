import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { api } from '../api';
import { translate } from '../i18n';
import type { Artifact } from '../types';
import { ArtifactsView } from './ArtifactsView';

vi.mock('./FileActions', () => ({ FileActions: () => null }));

let view: ReactTestRenderer;
beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('window', globalThis);
});
afterEach(async () => {
  await act(async () => view?.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const file = (name: string): Artifact => ({
  path: `/work/${name}`, name, action: 'edited', exists: true, provider: 'claude',
  session_id: 's', session_title: 'Session', cwd: '/work', at: '2026-01-01T00:00:00Z',
});
const page = (names: string[], total = names.length, partial = false) => ({ items: names.map(file), total, partial });
const names = () => view.root.findAllByProps({ className: 'library-title' }).map((n) => n.children[0]);
const text = () => JSON.stringify(view.toJSON());
const type = (value: string) => act(async () => { view.root.findByType('input').props.onChange({ target: { value } }); });
const tick = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const show = () => act(async () => { view = create(<ArtifactsView onOpenSession={vi.fn()} />); });

it('says when the list is cut and looks for a name in all files', async () => {
  const get = vi.spyOn(api, 'getArtifacts').mockResolvedValueOnce(page(['new.ts'], 512));
  await show();
  expect(names()).toEqual(['new.ts']);
  expect(text()).toContain(translate('en', 'library.artifactsCut', { n: 1, total: 512 }));

  let answer!: (value: ReturnType<typeof page>) => void;
  get.mockReturnValueOnce(new Promise((resolve) => { answer = resolve; }));
  await type('old');
  await tick(300);
  expect(get).toHaveBeenLastCalledWith(14, 'old');
  // Not "no match" before the whole period was searched.
  expect(text()).not.toContain(translate('en', 'library.artifactsNoMatch', { q: 'old' }));
  await act(async () => answer(page(['old.ts'])));
  expect(names()).toEqual(['old.ts']);
  expect(text()).not.toContain(translate('en', 'library.artifactsCut', { n: 1, total: 512 }));

  // An answer to an earlier text does not replace the list.
  await type('');
  expect(names()).toEqual(['new.ts']);

  get.mockRejectedValueOnce(new Error('offline'));
  await type('new');
  await tick(300);
  expect(names()).toEqual(['new.ts']);
  expect(text()).toContain('inline-error');
});

it('filters a complete list without asking again and names sessions left out', async () => {
  const get = vi.spyOn(api, 'getArtifacts').mockResolvedValue(page(['a.ts', 'b.ts'], 2, true));
  await show();
  expect(text()).toContain(translate('en', 'library.artifactsPartial'));
  await type('b.');
  await tick(1000);
  expect(names()).toEqual(['b.ts']);
  await type('zzz');
  await tick(1000);
  expect(text()).toContain(translate('en', 'library.artifactsNoMatch', { q: 'zzz' }));
  expect(get).toHaveBeenCalledTimes(1);
});
