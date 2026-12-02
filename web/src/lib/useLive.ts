import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { api, ApiError } from '../api';
import type { BoardProvider } from '../types';
import { cutAt, revealStep, type LiveSnapshot } from './live';
import { phoneMode, phoneRequest } from './phone';

/**
 * A session's live feed, held outside React state: every SSE frame would otherwise
 * re-render the whole pane. Components read the slice they need with `useLiveSelect`,
 * so only the one drawing the reply follows each text delta.
 */
export interface LiveStore {
  get: () => LiveSnapshot | null;
  subscribe: (onChange: () => void) => () => void;
}

export function createLiveStore(): LiveStore & { set: (s: LiveSnapshot | null) => void } {
  let snap: LiveSnapshot | null = null;
  const subs = new Set<() => void>();
  return {
    get: () => snap,
    set: (next) => {
      if (next === snap) return;
      snap = next;
      for (const fn of [...subs]) fn();
    },
    subscribe: (fn) => {
      subs.add(fn);
      return () => void subs.delete(fn);
    },
  };
}

const NO_STORE: LiveStore = { get: () => null, subscribe: () => () => {} };

/** Wait for the next reconnect, releasing the abort listener even when the timer wins. */
export function waitForReconnect(signal: AbortSignal, ms: number): Promise<void> {
  if (signal.aborted) return Promise.resolve();
  return new Promise((resolve) => {
    function finish() {
      clearTimeout(timer);
      signal.removeEventListener('abort', finish);
      resolve();
    }
    const timer = setTimeout(finish, ms);
    signal.addEventListener('abort', finish);
  });
}

/** Deep equality for the small JSON parts of a snapshot (approvals, last summary). */
export const jsonEqual = (a: unknown, b: unknown) => a === b || JSON.stringify(a) === JSON.stringify(b);

/**
 * A part of the live snapshot; the component re-renders only when `select`'s result
 * changes (by `equal`). `select` must depend on the snapshot alone.
 */
export function useLiveSelect<T>(
  store: LiveStore | null | undefined,
  select: (s: LiveSnapshot | null) => T,
  equal: (a: T, b: T) => boolean = Object.is,
): T {
  const src = store ?? NO_STORE;
  const fns = useRef({ select, equal });
  fns.current = { select, equal };
  const last = useRef<{ src: LiveStore; snap: LiveSnapshot | null; value: T } | null>(null);
  const read = useCallback(() => {
    const snap = src.get();
    const c = last.current;
    if (c && c.src === src && c.snap === snap) return c.value;
    const value = fns.current.select(snap);
    if (c && c.src === src && fns.current.equal(c.value, value)) {
      c.snap = snap;
      return c.value;
    }
    last.current = { src, snap, value };
    return value;
  }, [src]);
  return useSyncExternalStore(src.subscribe, read, read);
}

/** Whether the document is shown (not a hidden tab or a minimised window). */
export function useDocumentVisible(): boolean {
  const [visible, setVisible] = useState(() => typeof document === 'undefined' || document.visibilityState !== 'hidden');
  useEffect(() => {
    const on = () => setVisible(document.visibilityState !== 'hidden');
    document.addEventListener('visibilitychange', on);
    return () => document.removeEventListener('visibilitychange', on);
  }, []);
  return visible;
}

/** `flag`, kept true for `ms` after it turns false (a reply's last frames, the transcript catching up). */
export function useLinger(flag: boolean, ms: number): boolean {
  const [held, setHeld] = useState(flag);
  useEffect(() => {
    if (flag) {
      setHeld(true);
      return;
    }
    const timer = setTimeout(() => setHeld(false), ms);
    return () => clearTimeout(timer);
  }, [flag, ms]);
  return flag || held;
}

/** Follows a session's live feed while `enabled` (reconnects with backoff); the snapshots land in the returned store. */
export function useLiveFeed(provider: BoardProvider, id: string, enabled: boolean): LiveStore {
  const store = useLiveStore();
  useFollowLive(store, provider, id, enabled);
  return store;
}

/** A store for one live feed, kept for the component's life. */
export function useLiveStore(): LiveStore & { set: (s: LiveSnapshot | null) => void } {
  return useMemo(createLiveStore, []);
}

// The desktop keeps a single watch for this phone. Finish the previous request
// before starting one for the newly focused pane.
let phoneRenewal = Promise.resolve();

/** Fill `store` from the session's live feed while `enabled`; empty otherwise. */
export function useFollowLive(
  store: LiveStore & { set: (s: LiveSnapshot | null) => void },
  provider: BoardProvider,
  id: string,
  enabled: boolean,
): void {
  useEffect(() => {
    store.set(null);
    if (!enabled) return;
    if (phoneMode()) {
      let stopped = false;
      let queued = false;
      const path = `/api/sessions/${provider}/${encodeURIComponent(id)}/live`;
      const receive = (event: Event) => {
        const data = (event as CustomEvent<{ provider: string; id: string; snap: LiveSnapshot }>).detail;
        if (data?.provider === provider && data.id === id && data.snap) store.set(data.snap);
      };
      window.addEventListener('seeagents:phone-live', receive);
      const renew = () => {
        if (queued) return;
        queued = true;
        phoneRenewal = phoneRenewal.then(async () => {
          if (!stopped) await phoneRequest('GET', path, undefined, AbortSignal.timeout(10_000));
        }).catch(() => {}).finally(() => { queued = false; });
      };
      window.addEventListener('seeagents:phone-live-ready', renew);
      renew();
      const timer = setInterval(renew, 15_000);
      return () => {
        stopped = true;
        clearInterval(timer);
        window.removeEventListener('seeagents:phone-live', receive);
        window.removeEventListener('seeagents:phone-live-ready', renew);
        // The server expires the old watch; an out-of-order stop must not cancel
        // another pane's newly started watch.
        store.set(null);
      };
    }
    const ctl = new AbortController();
    let fails = 0;
    void (async () => {
      while (!ctl.signal.aborted) {
        try {
          await api.followLive(
            provider,
            id,
            (s) => {
              fails = 0;
              if (!ctl.signal.aborted) store.set(s);
            },
            ctl.signal,
          );
        } catch (e) {
          if (ctl.signal.aborted) return;
          // An older backend without the route: nothing to follow.
          if (e instanceof ApiError && (e.status === 404 || e.status === 405)) return;
          fails += 1;
        }
        await waitForReconnect(ctl.signal, Math.min(1000 * 2 ** fails, 15_000));
      }
    })();
    return () => {
      ctl.abort();
      store.set(null);
    };
  }, [provider, id, enabled, store]);
}

export function useReducedMotion(): boolean {
  const query = '(prefers-reduced-motion: reduce)';
  const [reduce, setReduce] = useState(() => typeof matchMedia !== 'undefined' && matchMedia(query).matches);
  useEffect(() => {
    if (typeof matchMedia === 'undefined') return;
    const mq = matchMedia(query);
    const on = () => setReduce(mq.matches);
    mq.addEventListener('change', on);
    return () => mq.removeEventListener('change', on);
  }, []);
  return reduce;
}

/** Once the turn ends, the rest of the text is out within this long. */
const FINISH_MS = 300;
const FRAME_MS = 1000 / 60;

/**
 * `target` revealed a little each animation frame instead of in the bursts it arrives
 * in. A new `reset` value starts from empty; a reply already finished when the
 * component mounts is shown at once. Reduced motion: no animation.
 */
export function useTypewriter(target: string, finished: boolean, reset: unknown): string {
  const reduce = useReducedMotion();
  const initial = finished ? target : '';
  const [shown, setShown] = useState(initial);
  const st = useRef({ text: initial, target, reset, deadline: 0, raf: 0 });
  st.current.target = target;

  useEffect(() => {
    const s = st.current;
    if (s.reset !== reset) {
      s.reset = reset;
      s.text = '';
    }
    // Rewritten rather than extended (an Antigravity step): keep what still matches.
    if (!target.startsWith(s.text)) {
      let i = 0;
      while (i < s.text.length && s.text[i] === target[i]) i++;
      s.text = target.slice(0, cutAt(target, i));
    }
    if (reduce) {
      s.text = target;
      setShown(target);
      return;
    }
    setShown(s.text);
    s.deadline = finished ? s.deadline || performance.now() + FINISH_MS : 0;
    if (s.raf) return;
    let last = performance.now();
    const tick = (now: number) => {
      s.raf = 0;
      const full = s.target;
      const backlog = full.length - s.text.length;
      if (backlog <= 0) return;
      // Frames that passed (more than one when the window is throttled).
      const elapsed = Math.max(1, Math.round((now - last) / FRAME_MS));
      last = now;
      const left = s.deadline ? Math.max(1, Math.round((s.deadline - now) / FRAME_MS)) : undefined;
      s.text = full.slice(0, cutAt(full, s.text.length + revealStep(backlog, left, elapsed)));
      setShown(s.text);
      if (s.text.length < full.length) s.raf = requestAnimationFrame(tick);
    };
    s.raf = requestAnimationFrame(tick);
  }, [target, finished, reset, reduce]);

  useEffect(() => {
    const s = st.current;
    return () => {
      cancelAnimationFrame(s.raf);
      // A remount (StrictMode, say) must be able to start the loop again.
      s.raf = 0;
    };
  }, []);
  return shown;
}

/** A sent turn's reply stays on screen at most this long after it ended, if the transcript never shows it. */
const STALE_MS = 15_000;

export interface LiveReply {
  text: string;
  finished: boolean;
  segment: number;
  /** When this reply message began (client clock): later messages go below it. */
  startedAt: number;
}

/**
 * The reply to show from a live snapshot, and `onTurnEvent` called when a message or
 * a turn ends, so the transcript can be re-read right away.
 */
export function useLiveReply(snap: LiveSnapshot | null, onTurnEvent: () => void): LiveReply | null {
  const [stale, setStale] = useState(false);
  const seg = useRef<{ segment: number; startedAt: number; done: boolean } | null>(null);
  const cb = useRef(onTurnEvent);
  cb.current = onTurnEvent;

  const segment = snap?.segment ?? -1;
  const done = Boolean(snap?.done);
  if (snap && (!seg.current || seg.current.segment !== segment)) {
    seg.current = { segment, startedAt: Date.now(), done };
  }

  useEffect(() => {
    if (segment < 0) return;
    setStale(false);
    // The message before this one is complete: the transcript likely has it.
    cb.current();
  }, [segment]);

  useEffect(() => {
    if (!done) return;
    cb.current();
    // One more read once the file is surely written.
    const again = setTimeout(() => cb.current(), 1200);
    const drop = setTimeout(() => setStale(true), STALE_MS);
    return () => {
      clearTimeout(again);
      clearTimeout(drop);
    };
  }, [done, segment]);

  if (!snap || !snap.text || stale || !seg.current) return null;
  return { text: snap.text, finished: !snap.running || snap.done, segment, startedAt: seg.current.startedAt };
}
