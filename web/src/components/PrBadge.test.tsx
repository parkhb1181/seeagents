// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { api } from '../api';
import { PrBadge, sessionPrs } from './PrBadge';

const url = (n: number) => `https://github.com/team/app/pull/${n}`;
let root: Root;
let host: HTMLElement;
beforeEach(() => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  vi.useFakeTimers();
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
});
afterEach(() => { act(() => root.unmount()); host.remove(); vi.useRealTimers(); vi.restoreAllMocks(); });
const card = () => document.querySelector('.pr-card');
const over = (el: Element, type: string) => act(() => { el.dispatchEvent(new MouseEvent(type, { bubbles: true })); });

it('adds the ones opened from Review, each once', () => {
  expect(sessionPrs({}, {})).toEqual([]);
  expect(sessionPrs({ prs: [url(1), url(2)] }, { prs: { [url(2)]: true, [url(3)]: true, [url(4)]: false } })).toEqual([url(1), url(2), url(3)]);
});

it('asks GitHub only when pointed at, and lists one it knows nothing about', async () => {
  const asked = vi.spyOn(api, 'pullRequests').mockResolvedValue({ pull_requests: [
    { url: url(1), title: 'First', state: 'merged', additions: 2971, deletions: 3 }, { url: url(2) },
  ] });
  act(() => root.render(<PrBadge urls={`${url(1)}\n${url(2)}`} />));
  const button = host.querySelector('button')!;
  expect(button.textContent).toBe('2');
  expect(asked).not.toHaveBeenCalled();

  over(button, 'mouseover');
  expect(card()).toBeNull(); // passing over is not enough
  await act(async () => { await vi.advanceTimersByTimeAsync(200); });
  expect(asked).toHaveBeenCalledTimes(1);
  const [first, second] = card()!.querySelectorAll('a');
  expect(first.textContent).toContain('First');
  expect(first.textContent).toContain(`+${(2971).toLocaleString()}`);
  expect(first.querySelector('.pr-merged')).not.toBeNull();
  expect(second.textContent).toContain('team/app #2');

  // On the way from the badge to the card it stays.
  over(button, 'mouseout');
  over(card()!, 'mouseover');
  await act(async () => { await vi.advanceTimersByTimeAsync(500); });
  expect(card()).not.toBeNull();
  act(() => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
  expect(card()).toBeNull();
});
