import { useEffect, useRef, useState } from 'react';
import { api, ApiError } from '../api';
import type { BoardProvider } from '../types';
import { cutAt, revealStep, type LiveSnapshot } from './live';
import { phoneMode } from './phone';

/** The last snapshot of a session's live feed while `enabled` (reconnects with backoff). */
export function useLiveFeed(provider: BoardProvider, id: string, enabled: boolean): LiveSnapshot | null {
  const [snap, setSnap] = useState<LiveSnapshot | null>(null);
  useEffect(() => {
    setSnap(null);
    // A phone's relay allows only short requests: it keeps to the transcript.
    if (!enabled || phoneMode()) return;
    const ctl = new AbortController();
    let fails = 0;
    const wait = (ms: number) =>
      new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, ms);
        ctl.signal.addEventListener('abort', () => (clearTimeout(timer), resolve()), { once: true });
      });
    void (async () => {
      while (!ctl.signal.aborted) {
        try {
          await api.followLive(
            provider,
            id,
            (s) => {
              fails = 0;
              setSnap(s);
            },
            ctl.signal,
          );
        } catch (e) {
          if (ctl.signal.aborted) return;
          // An older backend without the route: nothing to follow.
          if (e instanceof ApiError && (e.status === 404 || e.status === 405)) return;
          fails += 1;
        }
        await wait(Math.min(1000 * 2 ** fails, 15_000));
      }
    })();
    return () => ctl.abort();
  }, [provider, id, enabled]);
  return snap;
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
