import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, expect, it, vi } from 'vitest';
import { api } from '../api';
import { translate } from '../i18n';
import { seedSearch } from './LibraryNav';
import { SearchView } from './SearchView';

vi.mock('../state/app', async () => {
  const { DEFAULT_SETTINGS } = await import('../state/defaults');
  return { useSettings: () => ({ settings: DEFAULT_SETTINGS }) };
});

let view: ReactTestRenderer;
afterEach(async () => {
  await act(async () => view?.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const hit = (id: string) => ({
  provider: 'codex' as const, id, title: id, cwd: '/work', updated_at: '2026-01-01',
  role: 'user' as const, snippet: 'almond', matches: 1, message: `${id}:0`,
});
const tick = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

it('replaces surviving hits in place by provider and id when indexing finishes', async () => {
  vi.useFakeTimers();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('window', new EventTarget());
  seedSearch('almond');
  const other = { ...hit('same'), provider: 'claude' as const, title: 'Claude' };
  vi.spyOn(api, 'search')
    .mockResolvedValueOnce({ hits: [hit('same'), hit('gone'), other], partial: true, indexing: true })
    .mockResolvedValueOnce({ hits: [hit('new'), other, { ...hit('same'), snippet: 'fresh almond', matches: 5 }], partial: false, indexing: false });
  await act(async () => { view = create(<SearchView onOpenSession={vi.fn()} />); });
  await tick(300);
  await tick(5300);
  await tick(300);
  expect(view.root.findAllByProps({ className: 'library-title' }).map(n => n.children[0])).toEqual(['same', 'Claude', 'new']);
  const snippet = view.root.findAllByProps({ className: 'library-snippet' })[0];
  expect(snippet.findByProps({ className: 'library-snippet-text' }).children).toContain('fresh almond');
  expect(snippet.findAllByProps({ className: 'muted' })[1].children.join('')).toContain(translate('en', 'library.more', { n: 4 }));
});

it.each([false, true])('refreshes once without moving existing results (has hits: %s)', async hasHits => {
  vi.useFakeTimers();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('window', new EventTarget());
  seedSearch('almond');
  const initial = hasHits ? [hit('old')] : [];
  const search = vi.spyOn(api, 'search')
    .mockResolvedValueOnce({ hits: initial, partial: false, indexing: true })
    .mockResolvedValueOnce({ hits: [hit('intermediate')], partial: false, indexing: true })
    .mockResolvedValue({ hits: [hit('new'), ...initial], partial: false, indexing: false });
  const open = vi.fn();
  await act(async () => { view = create(<SearchView onOpenSession={open} />); });
  const titles = () => view.root.findAllByProps({ className: 'library-title' }).map(n => n.children[0]);
  await tick(300);
  expect(JSON.stringify(view.toJSON())).not.toContain(translate('en', 'library.noResults', { q: 'almond' }));
  await tick(5000);
  await tick(300);
  expect(titles()).toEqual(hasHits ? ['old'] : []);
  // A large first pass can outlast the old six-poll cutoff.
  for (let i = 0; i < 6; i++) {
    search.mockResolvedValueOnce({ hits: [], partial: true, indexing: true });
    await tick(5000);
    await tick(300);
  }
  await tick(5000);
  await tick(300);
  await tick(10000);
  expect(titles()).toEqual(hasHits ? ['old', 'new'] : ['new']);
  expect(search).toHaveBeenCalledTimes(9);
  expect(search).toHaveBeenLastCalledWith('almond', undefined, false);
  view.root.findAllByProps({ className: 'library-row' })[0].props.onClick();
  // At the message that matched.
  expect(open).toHaveBeenCalledWith({ provider: 'codex', id: hasHits ? 'old' : 'new' }, hasHits ? 'old:0' : 'new:0');
});

it.each([true, false])('says when only the newest matches are listed (%s)', async more => {
  vi.useFakeTimers();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('window', new EventTarget());
  seedSearch('almond');
  vi.spyOn(api, 'search').mockResolvedValue({ hits: [hit('one'), hit('two')], partial: false, more });
  await act(async () => { view = create(<SearchView onOpenSession={vi.fn()} />); });
  await tick(300);
  const page = JSON.stringify(view.toJSON());
  for (const lang of ['en', 'ko', 'ja', 'zh-CN'] as const) expect(translate(lang, 'library.moreSessions', { n: 2 })).toMatch(/2/);
  expect(page.includes(translate('en', 'library.moreSessions', { n: 2 }))).toBe(more);
});
