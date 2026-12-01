import { afterEach, describe, expect, it, vi } from 'vitest';
import { api } from '../api';
import { readPoll } from './poll';
import { waitForReconnect } from './useLive';

vi.mock('./auth', () => ({ currentToken: () => null }));
vi.mock('./phone', () => ({ phoneMode: () => false }));

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('poll lifetime', () => {
  it('aborts a board response that sends headers and never finishes the body', async () => {
    vi.useFakeTimers();
    vi.stubGlobal('fetch', async (_url: string, { signal }: RequestInit) => ({
      status: 200,
      ok: true,
      text: () => new Promise((_resolve, reject) => {
        signal!.addEventListener('abort', () => reject(signal!.reason), { once: true });
      }),
    }));
    const ctl = new AbortController();
    const failed = expect(readPoll(api.getBoard, ctl)).rejects.toHaveProperty('name', 'AbortError');
    await vi.advanceTimersByTimeAsync(30_000);
    await failed;
    expect(ctl.signal.aborted).toBe(true);
  });

  it('releases the live reconnect listener on timeout and on early abort', async () => {
    vi.useFakeTimers();
    const ctl = new AbortController();
    const removed = vi.spyOn(ctl.signal, 'removeEventListener');
    const first = waitForReconnect(ctl.signal, 1000);
    await vi.advanceTimersByTimeAsync(1000);
    await first;
    expect(removed).toHaveBeenCalledTimes(1);
    const second = waitForReconnect(ctl.signal, 1000);
    ctl.abort();
    await second;
    expect(removed).toHaveBeenCalledTimes(2);
    expect(vi.getTimerCount()).toBe(0);
  });
});
