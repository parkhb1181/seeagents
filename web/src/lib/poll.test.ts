import { afterEach, describe, expect, it, vi } from 'vitest';
import { api, forgetRemembered } from '../api';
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

  it('gives the shared port read its own body deadline', async () => {
    const ctl = new AbortController();
    const timeout = vi.spyOn(AbortSignal, 'timeout').mockReturnValue(ctl.signal);
    vi.stubGlobal('fetch', async (_url: string, { signal }: RequestInit) => ({
      status: 200, ok: true,
      text: () => new Promise((_resolve, reject) => {
        signal!.addEventListener('abort', () => reject(signal!.reason), { once: true });
      }),
    }));
    try {
      const failed = expect(api.getPorts()).rejects.toHaveProperty('name', 'AbortError');
      await Promise.resolve();
      expect(timeout).toHaveBeenCalledWith(30_000);
      ctl.abort();
      await failed;
    } finally { timeout.mockRestore(); }
  });

  it('discards an older transcript read completed after a privacy change', async () => {
    let finish!: (value: Response) => void;
    vi.stubGlobal('fetch', () => new Promise<Response>(resolve => { finish = resolve; }));
    const read = api.getSessionEvents('claude', 'test', 100);
    forgetRemembered();
    finish(new Response(JSON.stringify({ events: [], has_older: false })));
    await expect(read).rejects.toHaveProperty('name', 'AbortError');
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
