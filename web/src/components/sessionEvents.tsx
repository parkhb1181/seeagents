import { requestDeadline } from '../lib/requestDeadline';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { phoneMode } from '../lib/phone';
import { cachePhoneConversation, forgetPhoneConversation, readPhoneConversation, clearPhoneSnapshots } from '../lib/phoneCache';
import { api, ApiError, forgetRemembered, isNotShared } from '../api';
import { applyNewestPage, earlierCursor, eventKey, fillEventGap, prependEarlierPage, type HistoryWindow } from '../lib/blocks';
import { eventsInterval, usePoll } from '../lib/poll';
import type { ChatEvent, PaneRef } from '../types';
import { Lru } from '../lib/share';
import { useSettings } from '../state/app';

type OlderState = 'idle' | 'loading' | 'error';

export interface SessionEventsState {
  events: ChatEvent[];
  hasOlder: boolean;
  /** Changes even when an earlier page had no visible events. */
  nextBefore?: number;
  /** Successful earlier-page commits, for scroll anchoring. */
  earlierRevision?: number;
  older: OlderState;
  loading: boolean;
  error: Error | null;
  /** The desktop said so, and has not answered with the conversation since. */
  notShared?: boolean;
  partial: boolean;
  activeRun: boolean;
  /** Step-list changes above the loaded events. */
  planMarks?: ChatEvent[];
  /** The newest page has been read at least once since this view opened (not only a cached copy). */
  synced: boolean;
  loadEarlier: () => void;
  readMore?: (key: string) => void;
  refresh: () => void;
  verifyVisit?: () => number;
  verifiedThrough?: number;
}

/** The last events of recently viewed sessions: switching back paints at once, then refreshes. */
interface CachedEvents {
  events: ChatEvent[];
  cursor?: number;
  activeRun: boolean;
  partial: boolean;
}
const eventsCache = new Lru<string, CachedEvents>(8);
/** `privacy.redactSecrets` the cached copies were read under. */
let cachedUnder: boolean | null = null;

/** Copies read under the other redaction setting must never be shown again. */
function syncRedaction(redact: boolean): void {
  if (cachedUnder === redact) return;
  if (cachedUnder !== null) {
    eventsCache.clear();
    forgetRemembered();
  }
  cachedUnder = redact;
}
const prefetching = new Set<string>();

/** Read a session's newest events ahead of opening it (sidebar hover), unless already cached. */
export function prefetchSessionEvents(ref: PaneRef): void {
  const key = `${ref.provider}:${ref.id}`;
  // A phone's relay counts requests: no speculative reads there.
  if (eventsCache.has(key) || prefetching.has(key) || phoneMode()) return;
  prefetching.add(key);
  // Read under one redaction setting: an answer that comes back after it changed is dropped.
  const under = cachedUnder;
  api
    .getSessionEvents(ref.provider, ref.id)
    .then(
      (page) => {
        if (under !== null && cachedUnder === under && !eventsCache.has(key) && (page.events.length > 0 || earlierCursor(page) !== undefined)) {
          eventsCache.set(key, { events: page.events, cursor: earlierCursor(page), activeRun: Boolean(page.active_run), partial: Boolean(page.partial) });
        }
      },
      () => {},
    )
    .finally(() => prefetching.delete(key));
}

/** Sessions the desktop refused to show this phone. */
const unshared = new Set<string>();

/** Newest page polled (fast for the focused pane), older pages fetched on demand and merged in. */
export function useSessionEvents(ref: PaneRef, fast: boolean, enabled: boolean, running = false, stopOnMissing = false): SessionEventsState {
  const { provider, id } = ref;
  const key = `${provider}:${id}`;
  // What the server applies, not the optimistic switch: right after turning redaction
  // on, pages read before the server has it are still raw and must not be kept as redacted.
  const { settings, redactApplied } = useSettings();
  const redact = redactApplied ?? settings.privacy.redactSecrets;
  syncRedaction(redact);
  const phone = phoneMode();
  const cached = useMemo(() => eventsCache.get(key) ?? (phone && redact ? readPhoneConversation(ref) : undefined), [key, redact, phone]);
  const reading = enabled;
  const interval = eventsInterval(fast, running, phoneMode());
  const [history, setHistory] = useState<HistoryWindow>(() => ({ events: cached?.events ?? [], cursor: cached?.cursor }));
  const { events, cursor } = history;
  const hasOlder = cursor !== undefined;
  const historyRef = useRef(history);
  const commitHistory = useCallback((next: HistoryWindow) => {
    if (historyRef.current === next) return;
    historyRef.current = next;
    setHistory(next);
  }, []);
  const paging = useRef<AbortController | null>(null);
  const [earlierRevision, setEarlierRevision] = useState(0);
  const readGeneration = useRef(0);
  const [older, setOlder] = useState<OlderState>('idle');
  /** An older page or a full text was refused as no longer shared; the next answer of the newest decides. */
  const [refusedOlder, setRefusedOlder] = useState(false);
  // Turning redaction on (or off) drops what was read under the old rule, older pages too.
  const [readUnder, setReadUnder] = useState(redact);
  if (readUnder !== redact) {
    setReadUnder(redact);
    commitHistory({ events: [] });
    readGeneration.current++;
    paging.current?.abort();
    paging.current = null;
    setOlder('idle');
  }
  useEffect(() => () => {
    paging.current?.abort();
    paging.current = null;
  }, []);
  useEffect(() => {
    if (!phone || reading) return;
    // Leaving the phone conversation also stops an in-flight older-page scan.
    paging.current?.abort();
    paging.current = null;
    setOlder('idle');
  }, [phone, reading]);
  const [missing, setMissing] = useState(false);
  const requested = useRef(0);
  const verified = useRef(0);
  const [verifiedThrough, setVerifiedThrough] = useState(0);
  const poll = usePoll(async (signal) => {
    const request = requested.current;
    const fresh = request > verified.current;
    const read = (before?: number) => api.getSessionEvents(provider, id, before, signal, fresh && before === undefined);
    const newest = await read();
    // A stale phone cache must not hold the newest page behind up to four
    // sequential relay reads. Older history remains available through the pager.
    const page = phone ? newest : await fillEventGap(newest, historyRef.current.events.at(-1)?.offset, read);
    return { page, readUnder: redact, request };
  }, interval, {
    key: `${key}|${redact}`,
    enabled: reading && !(stopOnMissing && missing),
    pauseWhenHidden: phone,
    share: (prev, next) => prev?.page === next.page && prev.readUnder === next.readUnder && prev.request === next.request ? prev : next,
    // A hidden window only keeps a slow heartbeat.
    hiddenFloor: 60_000,
  });

  useEffect(() => {
    if (!stopOnMissing) setMissing(false);
    else if (poll.error instanceof ApiError && poll.error.status === 404) setMissing(true);
  }, [poll.error, stopOnMissing]);
  const page = poll.data?.readUnder === redact ? poll.data.page : undefined;
  const newestApplied = useRef<typeof page>(undefined);
  const [appliedUnder, setAppliedUnder] = useState<boolean>();
  useEffect(() => {
    if (!page) return;
    const request = poll.data?.request ?? 0;
    if (request > verified.current) {
      verified.current = request;
      setVerifiedThrough(request);
    }
    if (newestApplied.current === page) return;
    const firstPage = newestApplied.current === undefined;
    newestApplied.current = page;
    const prior = historyRef.current;
    const next = applyNewestPage(prior, page, phone && firstPage);
    commitHistory(next);
    setAppliedUnder(redact);
    if (prior.events[0] && next.events[0] && next.events[0].offset < prior.events[0].offset) {
      setEarlierRevision(n => n + 1);
    }
  }, [page, poll.data?.request, phone, redact, commitHistory]);

  const loadEarlier = useCallback(() => {
    const before = historyRef.current.cursor;
    if (!reading || before === undefined || paging.current) return;
    const generation = readGeneration.current;
    const ctl = new AbortController();
    paging.current = ctl;
    setOlder('loading');
    const deadline = requestDeadline(ctl.signal, 30_000);
    api.getSessionEvents(provider, id, before, deadline.signal).then(
      (page) => {
        if (ctl.signal.aborted || generation !== readGeneration.current) return;
        try {
          const prior = historyRef.current;
          const next = prependEarlierPage(prior, before, page);
          if (next !== prior) {
            commitHistory(next);
            setEarlierRevision(n => n + 1);
          }
          setOlder('idle');
        } catch {
          setOlder('error');
        }
      },
      (e: unknown) => {
        if (ctl.signal.aborted || generation !== readGeneration.current) return;
        setOlder('error');
        if (isNotShared(e)) setRefusedOlder(true);
      },
    ).finally(() => {
      deadline.close();
      if (paging.current === ctl) paging.current = null;
    });
  }, [provider, id, commitHistory, reading]);

  const partial = page ? Boolean(page.partial) : Boolean(cached?.partial);
  const activeRun = page ? Boolean(page.active_run) : Boolean(cached?.activeRun);
  useEffect(() => {
    if (events.length > 0 || hasOlder) {
      // Reopening a very long chat starts with its latest pages, not thousands
      // of synchronously parsed Markdown blocks. Never split a source record.
      let start = partial ? 0 : Math.max(0, events.length - 800);
      while (start > 0 && events[start - 1].offset === events[start].offset) start--;
      const value = { events: start ? events.slice(start) : events, cursor: start ? events[start].offset : cursor, activeRun, partial };
      eventsCache.set(key, value);
      // Avoid rewriting the disk snapshot on background panes, cached reads or raw settings.
      if (phone && reading && redactApplied === true && page && !poll.error) {
        cachePhoneConversation({ ref, ...value });
      }
    } else if (page) eventsCache.delete(key);
  }, [key, events, hasOlder, cursor, activeRun, partial, page, poll.error, phone, reading, redactApplied]);
  useEffect(() => {
    if (phone && poll.error instanceof ApiError && poll.error.status === 401) clearPhoneSnapshots();
  }, [phone, poll.error]);
  useEffect(() => setRefusedOlder(false), [poll.data, key]);
  const refused = phone && (refusedOlder || isNotShared(poll.error));
  // Stays so when a later read fails for another reason, also in a pane opened again.
  const [, setRefusedOnce] = useState(0);
  const notShared = refused || (phone && unshared.has(key));
  useEffect(() => {
    if (refused || poll.error || !page || !unshared.delete(key)) return;
    setRefusedOnce(n => n + 1);
  }, [refused, poll.error, page, key]);
  useEffect(() => {
    if (!refused) return;
    unshared.add(key);
    // No longer shared with this phone: what it already read goes as well.
    readGeneration.current++;
    paging.current?.abort();
    paging.current = null;
    setOlder('idle');
    newestApplied.current = undefined;
    commitHistory({ events: [] });
    eventsCache.delete(key);
    forgetRemembered();
    forgetPhoneConversation({ provider, id });
  }, [refused, key, provider, id, commitHistory]);

  // Expanded bodies belong to one session and privacy setting. The hash
  // from the clipped record also guards against a file rewritten in place.
  const bodies = useMemo(() => ({
    complete: new Map<string, string>(), loading: new Map<string, AbortController>(),
  }), [key, redact]);
  const [revision, setRevision] = useState(0);
  useEffect(() => () => {
    for (const ctl of bodies.loading.values()) ctl.abort();
    bodies.loading.clear();
  }, [bodies]);
  const expand = useCallback((event: ChatEvent) => {
    const hash = event.body_hash;
    if (!hash || bodies.loading.has(hash) || bodies.complete.has(hash)) return;
    const ctl = new AbortController();
    bodies.loading.set(hash, ctl);
    void api.readReply(provider, id, event, ctl.signal)
      .then(text => {
        if (!ctl.signal.aborted) {
          bodies.complete.set(hash, text);
          setRevision(r => r + 1);
        }
      }).catch((e: unknown) => {
        if (!ctl.signal.aborted && isNotShared(e)) setRefusedOlder(true);
      }).finally(() => {
        if (bodies.loading.get(hash) === ctl) bodies.loading.delete(hash);
      });
  }, [bodies, provider, id]);
  const readMore = useCallback((key: string) => {
    const event = historyRef.current.events.find(e => eventKey(e) === key);
    if (event) expand(event);
  }, [expand]);
  const latest = useMemo(() => {
    for (let i = events.length - 1; i >= 0; i--) if (events[i].kind === 'assistant') return events[i];
  }, [events]);
  useEffect(() => {
    if (phone || !latest?.body_hash || !enabled || bodies.complete.has(latest.body_hash)) return;
    expand(latest);
    const timer = setInterval(() => expand(latest), 15_000);
    return () => clearInterval(timer);
  }, [latest, enabled, expand, bodies, revision, phone]);
  const displayed = useMemo(() => bodies.complete.size ? events.map(event => {
    const text = event.body_hash && bodies.complete.get(event.body_hash);
    return text ? { ...event, text, truncated: false } : event;
  }) : events, [events, bodies, revision]);

  const refresh = useCallback(() => {
    const request = ++requested.current;
    if (stopOnMissing) setMissing(false);
    poll.refresh();
    return request;
  }, [poll.refresh, stopOnMissing]);
  const synced = page !== undefined && appliedUnder === redact;
  return useMemo(
    () => ({
      events: displayed,
      readMore,
      hasOlder,
      nextBefore: cursor,
      earlierRevision,
      older,
      loading: poll.loading,
      error: poll.error,
      notShared,
      partial,
      activeRun,
      planMarks: history.marks,
      synced,
      verifiedThrough,
      verifyVisit: refresh,
      loadEarlier,
      refresh,
    }),
    [displayed, readMore, hasOlder, cursor, earlierRevision, older, poll.loading, poll.error, notShared, partial, activeRun, history.marks, synced, verifiedThrough, loadEarlier, refresh],
  );
}
