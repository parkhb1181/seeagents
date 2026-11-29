import { useCallback, useEffect, useRef, useState } from 'react';
import type { DeepPartial } from '../types';

export interface DelayContext {
  hidden: boolean;
  offline: boolean;
  fails: number;
}

/** Polling delay with backoff: errors double it (cap 30s), a hidden tab or no network slows it to ≥10s. */
export function nextDelay(base: number, ctx: DelayContext): number {
  let delay = base;
  if (ctx.fails > 0) delay = Math.min(base * 2 ** Math.min(ctx.fails, 6), 30_000);
  if (ctx.hidden) delay = Math.max(delay * 4, 10_000);
  if (ctx.offline) delay = Math.max(delay, 10_000);
  return delay;
}

const isObject = (v: unknown): v is Record<string, unknown> =>
  typeof v === 'object' && v !== null && !Array.isArray(v);

/** Recursive merge; arrays and scalars are replaced, `undefined` is ignored. */
export function deepMerge<T>(base: T, patch: DeepPartial<NoInfer<T>> | undefined): T {
  if (!isObject(base) || !isObject(patch)) return (patch === undefined ? base : patch) as T;
  const out: Record<string, unknown> = { ...base };
  for (const [k, v] of Object.entries(patch)) {
    if (v === undefined) continue;
    out[k] = isObject(v) && isObject(out[k]) ? deepMerge(out[k], v) : v;
  }
  return out as T;
}

export interface PollState<T> {
  data: T | undefined;
  error: Error | null;
  loading: boolean;
  refresh: () => void;
  /** Replace the cached value (e.g. with the body of a mutation response). */
  set: (value: T) => void;
}

export function usePoll<T>(
  fetcher: () => Promise<T>,
  intervalMs: number,
  opts: { enabled?: boolean; key?: string } = {},
): PollState<T> {
  const { enabled = true, key = '' } = opts;
  const [data, setData] = useState<T | undefined>(undefined);
  const [error, setError] = useState<Error | null>(null);
  const [loading, setLoading] = useState(enabled);
  const fetcherRef = useRef(fetcher);
  fetcherRef.current = fetcher;
  const kick = useRef<() => void>(() => {});

  useEffect(() => {
    setData(undefined);
    setError(null);
    setLoading(enabled);
    if (!enabled) return;
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let fails = 0;
    let inFlight = false;
    let again = false;

    const schedule = () => {
      if (stopped) return;
      const delay = nextDelay(intervalMs, {
        hidden: document.hidden,
        offline: navigator.onLine === false,
        fails,
      });
      timer = setTimeout(() => void tick(), delay);
    };
    const tick = async () => {
      if (inFlight) {
        again = true;
        return;
      }
      inFlight = true;
      clearTimeout(timer);
      try {
        const value = await fetcherRef.current();
        if (stopped) return;
        fails = 0;
        setData(value);
        setError(null);
      } catch (e) {
        if (stopped) return;
        fails += 1;
        setError(e instanceof Error ? e : new Error(String(e)));
      } finally {
        inFlight = false;
        if (!stopped) {
          setLoading(false);
          if (again) {
            again = false;
            void tick();
          } else {
            schedule();
          }
        }
      }
    };
    const wake = () => {
      if (!document.hidden) void tick();
    };
    kick.current = () => void tick();
    void tick();
    document.addEventListener('visibilitychange', wake);
    window.addEventListener('online', wake);
    return () => {
      stopped = true;
      clearTimeout(timer);
      kick.current = () => {};
      document.removeEventListener('visibilitychange', wake);
      window.removeEventListener('online', wake);
    };
  }, [enabled, intervalMs, key]);

  const refresh = useCallback(() => kick.current(), []);
  const set = useCallback((value: T) => {
    setData(value);
    setError(null);
  }, []);
  return { data, error, loading, refresh, set };
}
