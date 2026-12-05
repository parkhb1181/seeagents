import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { api, ApiError } from '../api';
import type { BoardProvider } from '../types';
import { cutAt, replyBoundary, revealStep, segmentKey, type LiveSnapshot } from './live';
import { phoneWatchReady, phoneMode, phoneRequest, renewPhoneWatch, resetPhoneWatch } from './phone';
import { onNewCredentials } from './auth';

/**
 * A session's live feed, held outside React state: every SSE frame would otherwise
 * re-render the whole pane. Components read the slice they need with `useLiveSelect`,
 * so only the one drawing the reply follows each text delta.
 */
export type Connection = 'idle' | 'connecting' | 'receiving' | 'disconnected' | 'auth';
export interface LiveReply {
  snap: LiveSnapshot;
  startedAt: number;
  boundary: ReturnType<typeof replyBoundary>;
  previous: string;
  recorded?: string;
}

export function createLiveStore(session = '') {
  let snap: LiveSnapshot | null = null;
  let connection: Connection = 'idle';
  let since = Date.now();
  let replies: LiveReply[] = [];
  let cursor = '';
  let boundary: ReturnType<typeof replyBoundary>;
  let previous = '';
  const subs = new Set<() => void>();
  const notify = () => { for (const fn of subs) fn(); };
  return {
    get: () => snap,
    replies: () => replies,
    connection: () => connection,
    connectionSince: () => since,
    cursor: () => cursor,
    setConnection(next: Connection) {
      if (next === connection) return;
      connection = next;
      since = Date.now();
      notify();
    },
    set(next: LiveSnapshot, eventId = '') {
      // A reconnect may deliver an older full snapshot. Do not rewind the
      // current segment (especially after the next prompt has started).
      if (snap && snap.generation === next.generation && next.version < snap.version) return;
      const last = replies.at(-1);
      const changed = snap && segmentKey(next) !== segmentKey(snap);
      if (!snap || changed || (!snap.text && !snap.user && next.user)) {
        boundary = replyBoundary(session, next);
        const prior = last?.snap;
        const sameTurn = prior && !prior.done && prior.generation === next.generation &&
          prior.turn_id === next.turn_id && prior.user?.at === next.user?.at;
        previous = sameTurn ? prior.text : '';
      }
      if (changed && last && !last.snap.done) {
        replies = [...replies.slice(0, -1), { ...last, snap: { ...last.snap, running: false, done: true,
          end_reason: next.generation !== last.snap.generation ? 'interrupted' : 'completed' } }];
      }
      if (changed) replies = replies.filter(r => !r.recorded);
      if (next.text) {
        if (last && segmentKey(last.snap) === segmentKey(next)) {
          replies = [...replies.slice(0, -1), { ...last, snap: next,
            recorded: last.snap.text === next.text ? last.recorded : undefined }];
        } else {
          replies = [...replies, { snap: next, startedAt: Date.now(), boundary, previous }];
        }
      }
      if (!changed && !next.text && last && segmentKey(last.snap) === segmentKey(next)) {
        replies = replies.slice(0, -1);
      }
      snap = next;
      cursor = eventId;
      notify();
    },
    confirm(reply: LiveReply, record: string | undefined) {
      const i = replies.indexOf(reply);
      if (i < 0 || reply.recorded === record) return;
      replies = [...replies];
      if (!record || snap && segmentKey(snap) === segmentKey(reply.snap)) replies[i] = { ...reply, recorded: record };
      else replies.splice(i, 1);
      // The file has a later reply, so it is past every finished one before it: one
      // that still matches no record (interrupted, rewritten) never will.
      if (record) replies = replies.filter((r, j) => j >= i || !r.snap.done || r.recorded);
      notify();
    },
    subscribe: (fn: () => void) => {
      subs.add(fn);
      return () => void subs.delete(fn);
    },
  };
}
export type LiveStore = ReturnType<typeof createLiveStore>;
export const NO_STORE = createLiveStore();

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

export function useLiveStore(session: string, redact: boolean) {
  return useMemo(() => createLiveStore(session), [session, redact]);
}

// One server-side watch per phone, including when the focused pane changes.
let phoneRenewal = Promise.resolve();
let phoneOwner = 0;

/** Own one connection attempt and its retries until the pane sleeps or switches. */
export function startLiveFollow(store: LiveStore, provider: BoardProvider, id: string, refresh: () => void) {
  const life = new AbortController();
  const phone = phoneMode();
  const owner = phone ? ++phoneOwner : 0;
  const path = `/api/sessions/${provider}/${encodeURIComponent(id)}/live`;
  let attempt = new AbortController();
  let fails = 0;
  let lastTick = Date.now();
  let first = true;
  let waitingForWatch = false;
  store.setConnection('connecting');
  const receive = (snap: LiveSnapshot, eventId?: string) => {
    if (life.signal.aborted) return;
    const prev = store.get();
    const reconcile = first || !prev || segmentKey(prev) !== segmentKey(snap) || (!prev.done && snap.done) ||
      (!prev.awaiting_record && snap.awaiting_record);
    first = false;
    fails = 0;
    store.set(snap, eventId);
    store.setConnection(!phone || phoneWatchReady() ? 'receiving' : 'disconnected');
    if (reconcile) refresh();
  };
  const onFrame = (event: Event) => {
    const data = (event as CustomEvent).detail;
    if (data?.provider === provider && data.id === id && data.snap) {
      waitingForWatch = false;
      receive({ ...data.snap, cut: data.cut === true });
    }
  };
  const wake = () => {
    first = true;
    attempt.abort();
    if (!phone) refresh();
  };
  const reconnect = () => {
    if (phone) window.dispatchEvent(new Event('seeagents:phone-reconnect'));
    wake();
  };
  const lost = () => {
    first = true;
    store.setConnection('disconnected');
  };
  const listen = (event: string, fn: EventListener) => window.addEventListener(event, fn, { signal: life.signal });
  listen('online', reconnect);
  listen('pageshow', reconnect);
  listen('offline', lost);
  const removeAuth = phone ? () => {} : onNewCredentials(wake);
  if (phone) {
    resetPhoneWatch();
    listen('seeagents:phone-live', onFrame);
    listen('seeagents:phone-live-ready', wake);
    listen('seeagents:phone-live-lost', lost);
  }
  // Timers and sockets can both be frozen across system sleep.
  const clock = setInterval(() => {
    const now = Date.now();
    if (now - lastTick > 20_000) reconnect();
    lastTick = now;
  }, 5000);
  void (async () => {
    while (!life.signal.aborted) {
      attempt = new AbortController();
      const signal = attempt.signal;
      if (!phone) first = true;
      let delay = 0;
      try {
        if (phone) {
          if (waitingForWatch) lost();
          waitingForWatch = true;
          const run = phoneRenewal.then(async () => {
            if (!signal.aborted) {
              // Let a dispatched RPC settle before another pane replaces its
              // server watch. The old pane already stopped listening locally.
              await renewPhoneWatch(path, AbortSignal.timeout(10_000));
            }
          });
          phoneRenewal = run.catch(() => {});
          await run;
          delay = phoneWatchReady() ? 25_000 : 5000;
        } else {
          await api.followLive(provider, id, (s, cursor) => {
            if (!signal.aborted) receive(s, cursor);
          }, signal, store.cursor());
          if (!signal.aborted) lost();
        }
      } catch (e) {
        if (!signal.aborted) {
          first = true;
          const status = e instanceof Error && 'status' in e ? e.status : 0;
          store.setConnection(status === 401 ? 'auth' : 'disconnected');
          if (status === 401 || !phone && e instanceof ApiError && (status === 404 || status === 405)) {
            if (status !== 401) store.setConnection('idle');
            // Wake on a new ticket, foreground, or explicit reconnect.
            await new Promise<void>(resolve => signal.addEventListener('abort', () => resolve(), { once: true }));
          }
        }
      }
      if (!delay) delay = Math.min(15_000, 1000 * 2 ** Math.min(fails++, 4)) * (0.8 + Math.random() * 0.2);
      await waitForReconnect(signal, delay);
    }
  })();
  return { reconnect, stop() {
    life.abort();
    attempt.abort();
    removeAuth();
    clearInterval(clock);
    if (phone && typeof document !== 'undefined' && !document.hidden) {
      const stop = phoneRenewal.then(async () => {
        // A new visible pane can replace the watch itself. Do not let a late
        // stop from the previous pane cancel the next pane's subscription.
        if (phoneOwner !== owner) return;
        resetPhoneWatch();
        await phoneRequest('GET', path + '?stop=1', undefined, AbortSignal.timeout(5000));
      });
      phoneRenewal = stop.then(() => {}, () => {});
    }
    store.setConnection('idle');
  } };
}

export function useFollowLive(store: LiveStore, provider: BoardProvider, id: string, enabled: boolean, refresh: () => void) {
  const follow = useRef<ReturnType<typeof startLiveFollow> | null>(null);
  useEffect(() => {
    if (!enabled) return;
    follow.current = startLiveFollow(store, provider, id, refresh);
    return () => { follow.current?.stop(); follow.current = null; };
  }, [store, provider, id, enabled, refresh]);
  return useCallback(() => {
    if (follow.current) follow.current.reconnect();
    else refresh();
  }, [refresh]);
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
  const reduce = useReducedMotion() || phoneMode();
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
  return reduce ? target : shown;
}
