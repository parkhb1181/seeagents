import type { ReactNode } from 'react';
import { act, create, type ReactTestInstance, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { api } from '../api';

vi.mock('react-dom', () => ({ createPortal: (children: ReactNode) => children }));
import { PrBadge, sessionPrs } from './PrBadge';

const url = (n: number) => `https://github.com/team/app/pull/${n}`;
let view: ReactTestRenderer | undefined;
const page = Object.assign(new EventTarget(), { body: {}, activeElement: null });
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('document', page);
  vi.stubGlobal('window', new EventTarget());
  vi.useFakeTimers();
});
afterEach(() => { act(() => view?.unmount()); view = undefined; vi.useRealTimers(); vi.unstubAllGlobals(); vi.restoreAllMocks(); });
const card = () => view!.root.findAllByProps({ className: 'pr-card' })[0];
const words = (node: ReactTestInstance | string): string => typeof node === 'string' ? node : node.children.map(words).join('');

it('adds the ones opened from Review, each once', () => {
  expect(sessionPrs({}, {})).toEqual([]);
  expect(sessionPrs({ prs: [url(1), url(2)] }, { prs: { [url(2)]: true, [url(3)]: true, [url(4)]: false } })).toEqual([url(1), url(2), url(3)]);
});

it('asks GitHub only when pointed at, and lists one it knows nothing about', async () => {
  const asked = vi.spyOn(api, 'pullRequests').mockResolvedValue({ pull_requests: [
    { url: url(1), title: 'First', state: 'merged', additions: 2971, deletions: 3 }, { url: url(2) },
  ] });
  act(() => { view = create(<PrBadge urls={`${url(1)}\n${url(2)}`} />); });
  const button = view!.root.findByType('button');
  expect(words(button)).toBe('2');
  expect(asked).not.toHaveBeenCalled();

  act(() => button.props.onMouseEnter());
  expect(card()).toBeUndefined(); // passing over is not enough
  await act(async () => { await vi.advanceTimersByTimeAsync(200); });
  expect(asked).toHaveBeenCalledTimes(1);
  const [first, second] = card().findAllByType('a');
  expect(words(first)).toContain('First');
  expect(words(first)).toContain(`+${(2971).toLocaleString()}`);
  expect(first.findAllByProps({ className: 'pr-state pr-merged' })).toHaveLength(1);
  expect(words(second)).toContain('team/app #2');

  // On the way from the badge to the card it stays.
  act(() => button.props.onMouseLeave());
  act(() => card().props.onMouseEnter());
  await act(async () => { await vi.advanceTimersByTimeAsync(500); });
  expect(card()).toBeDefined();
  act(() => { page.dispatchEvent(Object.assign(new Event('keydown'), { key: 'Escape' })); });
  expect(card()).toBeUndefined();
});
