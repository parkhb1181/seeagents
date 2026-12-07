import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { onNewCredentials } from './auth';
import type { DeepPartial } from '../types';

export interface DelayContext {
  hidden: boolean;
  offline: boolean;
  fails: number;
  /** Least delay while the document is hidden (default 10s): a slow heartbeat. */
  hiddenFloor?: number;
}

/** Polling delay with backoff: errors double it (cap 30s), a hidden tab or no network slows it to ≥10s. */
export function nextDelay(base: number, ctx: DelayContext): number {
  let delay = base;
  if (ctx.fails > 0) delay = Math.min(base * 2 ** Math.min(ctx.fails, 6), Math.max(base, 30_000));
  if (ctx.hidden) delay = Math.max(delay * 4, ctx.hiddenFloor ?? 10_000);
  if (ctx.offline) delay = Math.max(delay, 10_000);
  return delay;
}

/** How often a session's newest events are read: the focused pane closely, a running one often, the rest rarely. */
export function eventsInterval(fast: boolean, running: boolean, phone: boolean): number {
  // A phone goes through the relay (60 requests a minute): slower, live events fill in.
  if (phone) return running && fast ? 6000 : 20_000;
  return fast ? 1000 : running ? 1500 : 10_000;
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

/** An HTTP error proves the server answered, even if it could not refresh this view. */
export function refreshErrorStatus(error: Error) {
  const status = 'status' in error ? error.status : undefined;
  if (status === 401) return 'tx.reauth';
  if (status === 0 || error.name === 'AbortError' || error.name === 'TimeoutError') return 'state.reconnecting';
  return 'state.refreshFailed';
}

export interface PollState<T> {
  data: T | undefined;
  error: Error | null;
  loading: boolean;
  refresh: () => void;
  /** Replace the cached value (e.g. with the body of a mutation response). */
  set: (value: T) => void;
}

export interface PollOptions<T> {
  enabled?: boolean;
  /** A new key starts over (data cleared); a new interval only re-times the next poll. */
  key?: string;
  /** Combine the previous value with a new answer; returning `prev` means "no change" (no render). */
  share?: (prev: T | undefined, next: T) => T;
  /** Least delay while the document is hidden. */
  hiddenFloor?: number;
  /** Shown before the first answer for this key (a cached copy), instead of nothing. */
  initial?: () => T | undefined;
  /** Phones can suspend reads entirely while backgrounded. */
  pauseWhenHidden?: boolean;
  /** The caller has just obtained this value through another request. */
  deferFirst?: boolean;
  retryMs?: number;
}

/** Bound a poll through the last byte of its response body. */
export async function readPoll<T>(fetcher: (signal: AbortSignal) => Promise<T>, controller: AbortController): Promise<T> {
  const deadline = setTimeout(() => controller.abort(), 30_000);
  try {
    return await fetcher(controller.signal);
  } finally {
    clearTimeout(deadline);
  }
}

export function usePoll<T>(fetcher: (signal: AbortSignal) => Promise<T>, intervalMs: number, opts: PollOptions<T> = {}): PollState<T> {
  const { enabled = true, key = '', hiddenFloor, pauseWhenHidden = false, deferFirst = false, retryMs } = opts;
  const [data, setData] = useState<T | undefined>(() => opts.initial?.());
  const [error, setError] = useState<Error | null>(null);
  const [loading, setLoading] = useState(enabled);
  const fetcherRef = useRef(fetcher);
  fetcherRef.current = fetcher;
  const shareRef = useRef(opts.share);
  shareRef.current = opts.share;
  const initialRef = useRef(opts.initial);
  initialRef.current = opts.initial;
  const kick = useRef<() => void>(() => {});
  /** Key and enabled flag of the last run: only these restart from scratch. */
  const last = useRef<{ key: string; enabled: boolean } | null>(null);
  /** An answer arrived for the current key (a StrictMode re-run must still fetch at once). */
  const answered = useRef(false);
  const scope = useMemo(() => ({ revision: 0 }), [key]);
  const currentScope = useRef(scope);
  currentScope.current = scope;

  useEffect(() => {
    const prev = last.current;
    const fresh = !prev || prev.key !== key;
    const turnedOn = !prev || (enabled && !prev.enabled);
    last.current = { key, enabled };
    if (fresh) answered.current = false;
    if (fresh && prev) {
      setData(initialRef.current?.());
      setError(null);
    }
    if (fresh && !deferFirst) setLoading(enabled);
    if (!enabled) {
      setLoading(false);
      return;
    }
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let fails = 0;
    let inFlight: AbortController | undefined;
    let again = false;
    let paused: AbortController | undefined;

    const schedule = () => {
      if (stopped || (pauseWhenHidden && document.hidden)) return;
      const delay = nextDelay(fails && retryMs ? retryMs : intervalMs, {
        hidden: document.hidden,
        offline: navigator.onLine === false,
        fails,
        hiddenFloor,
      });
      timer = setTimeout(() => void tick(), delay);
    };
    const tick = async () => {
      if (stopped || (pauseWhenHidden && document.hidden)) return;
      if (inFlight) {
        again = true;
        return;
      }
      const revision = scope.revision;
      const controller = new AbortController();
      inFlight = controller;
      clearTimeout(timer);
      try {
        const value = await readPoll(fetcherRef.current, controller);
        if (stopped || (controller === paused) || scope !== currentScope.current || revision !== scope.revision) return;
        fails = 0;
        answered.current = true;
        const share = shareRef.current;
        setData((cur) => (share ? share(cur, value) : value));
        setError((e) => (e === null ? e : null));
      } catch (e) {
        if (stopped || (controller === paused) || scope !== currentScope.current || revision !== scope.revision) return;
        fails += 1;
        setError(e instanceof Error ? e : new Error(String(e)));
      } finally {
        inFlight = undefined;
        if (!stopped) {
          if (controller !== paused) setLoading(false);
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
      else if (pauseWhenHidden) {
        clearTimeout(timer);
        again = false;
        paused = inFlight;
        inFlight?.abort();
      }
    };
    kick.current = () => void tick();
    // A new key (or polling turned on) fetches now; a new interval only re-times.
    if (!deferFirst && (fresh || turnedOn || !answered.current)) void tick();
    else schedule();
    document.addEventListener('visibilitychange', wake);
    window.addEventListener('online', wake);
    const removeCredentials = onNewCredentials(wake);
    return () => {
      stopped = true;
      inFlight?.abort();
      clearTimeout(timer);
      kick.current = () => {};
      document.removeEventListener('visibilitychange', wake);
      window.removeEventListener('online', wake);
      removeCredentials();
    };
  }, [enabled, intervalMs, key, hiddenFloor, pauseWhenHidden, deferFirst, retryMs, scope]);

  const refresh = useCallback(() => kick.current(), []);
  const set = useCallback((value: T) => {
    if (currentScope.current !== scope) return;
    scope.revision++;
    setLoading(false);
    setData(value);
    setError(null);
  }, [scope]);
  return useMemo(() => ({ data, error, loading, refresh, set }), [data, error, loading, refresh, set]);
}
