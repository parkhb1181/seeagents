import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import { ApiError, api, MOCK } from '../api';
import { isPhoneOrigin, phoneMode, phoneStorageKey, workerLanguage, pairingFromHash } from '../lib/phone';
import { cachePhoneBoard, clearPhoneSnapshots, readPhoneBoard } from '../lib/phoneCache';
import { parseHash } from '../lib/route';
import { I18nContext, resolveLang, translate, type I18n } from '../i18n';
import { deepMerge, usePoll, type PollState } from '../lib/poll';
import { archiveActivity } from '../lib/archive';
import { allSessions } from '../lib/status';
import { shareBoard, shareSnapshot, structuralShare } from '../lib/share';
import type { Approval, BoardSnapshot, DashboardResponse, DeepPartial, Meta, SessionMeta, Settings } from '../types';
import { DEFAULT_SETTINGS } from './defaults';

import { NOT_APPLIED, legacyPhonePreferences, observedThemeUpdate, recordUnconfirmed, replayUnconfirmed, withoutInvalidField } from './settings';

const LOCAL_KEY = 'seeagents.settings';
const PHONE_OVERRIDES_KEY = 'seeagents.phone.settings-overrides';
const REDACTION_NOTICE = 'seeagents.settings.redaction';
const SEND_KEY_NOTICE = 'seeagents.settings.sendKey';
const THEME_NOTICE = 'seeagents.settings.theme';
const SAVE_DEBOUNCE_MS = 400;

interface SettingsCtx {
  settings: Settings;
  meta: Meta | null;
  /** True after restoring the persisted settings or accepting local storage on an older server. */
  loaded: boolean;
  /** Set when the last save failed; cleared by the next successful one. */
  saveError: string | null;
  /** Optimistic deep-merge; network writes are debounced and coalesced. */
  patch: (partial: DeepPartial<Settings>) => void;
  /** One explicit membership change. Returns the saved local session mode. */
  setPhoneShared: (key: string, shared: boolean) => Promise<boolean>;
  /**
   * `privacy.redactSecrets` as the server applies it (it redacts what it sends);
   * null without a settings server. Lags `settings` until a change is saved.
   */
  redactApplied: boolean | null;
  pricesApplied: Settings['prices'];
}

const SettingsContext = createContext<SettingsCtx>({
  settings: DEFAULT_SETTINGS,
  meta: null,
  loaded: false,
  saveError: null,
  patch: () => {},
  setPhoneShared: async () => false,
  redactApplied: null,
  pricesApplied: DEFAULT_SETTINGS.prices,
});

export const useSettings = () => useContext(SettingsContext);

interface DataCtx {
  board: PollState<BoardSnapshot>;
  dashboard: PollState<DashboardResponse>;
}

const BoardContext = createContext<PollState<BoardSnapshot> | null>(null);
const DashboardContext = createContext<PollState<DashboardResponse> | null>(null);
const PhoneApprovalsContext = createContext<{ approvals: Approval[]; verified: boolean }>({ approvals: [], verified: false });
export const usePhoneApprovals = () => useContext(PhoneApprovalsContext);
const ClockContext = createContext(DEFAULT_SETTINGS.clock);

export function useBoard() {
  const ctx = useContext(BoardContext);
  if (!ctx) throw new Error('useBoard outside AppProviders');
  return ctx;
}

export function useDashboard() {
  const ctx = useContext(DashboardContext);
  if (!ctx) throw new Error('useDashboard outside AppProviders');
  return ctx;
}

export const useClock = () => useContext(ClockContext);
export function useData(): DataCtx {
  return { board: useBoard(), dashboard: useDashboard() };
}

function readLocal(key: string): DeepPartial<Settings> | undefined {
  try {
    const raw = localStorage.getItem(key);
    return raw ? (JSON.parse(raw) as DeepPartial<Settings>) : undefined;
  } catch {
    return undefined;
  }
}

function phonePreferences(patch: DeepPartial<Settings>) {
  if (patch.privacy?.localSessionsOnly === undefined) return patch;
  const { localSessionsOnly: _mode, ...privacy } = patch.privacy;
  return { ...patch, privacy };
}

function preferences(saved: DeepPartial<Settings>) {
  return {
    phoneSessions: saved.phoneSessions ?? [],
    localSessionsOnly: saved.privacy?.localSessionsOnly ?? DEFAULT_SETTINGS.privacy.localSessionsOnly,
    sendKey: saved.sendKey ?? DEFAULT_SETTINGS.sendKey,
    theme: saved.theme ?? DEFAULT_SETTINGS.theme,
    redactSecrets: saved.privacy?.redactSecrets ?? DEFAULT_SETTINGS.privacy.redactSecrets,
  };
}

function applyTheme(theme: Settings['theme']) {
  const dark =
    theme === 'dark' || (theme === 'system' && window.matchMedia('(prefers-color-scheme: dark)').matches);
  document.documentElement.dataset.theme = dark ? 'dark' : 'light';
}

export function AppProviders({ children }: { children: ReactNode }) {
  const phone = phoneMode();
  // A gate that is waiting for pairing must not issue desktop API requests.
  const canRead = !isPhoneOrigin() || (phone && !pairingFromHash(location.hash));
  const [route, setRoute] = useState(() => parseHash(typeof location === 'undefined' ? '' : location.hash).name);
  useEffect(() => {
    const change = () => setRoute(parseHash(location.hash).name);
    window.addEventListener('hashchange', change);
    return () => window.removeEventListener('hashchange', change);
  }, []);
  const [initialOverrides] = useState<DeepPartial<Settings>>(() =>
    phone ? phonePreferences(readLocal(phoneStorageKey(PHONE_OVERRIDES_KEY)) ?? {}) : {});
  const [settings, setSettings] = useState<Settings>(() => phone
    ? deepMerge(DEFAULT_SETTINGS, initialOverrides) : DEFAULT_SETTINGS);
  const [meta, setMeta] = useState<Meta | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [redactApplied, setRedactApplied] = useState<boolean | null>(null);
  const [pricesApplied, setPricesApplied] = useState(DEFAULT_SETTINGS.prices);
  /** 'remote' once /api/settings answered; 'local' when the route does not exist (older backend). */
  const store = useRef<'remote' | 'local' | 'phone' | 'pending'>(phone ? 'phone' : 'pending');
  const pending = useRef<DeepPartial<Settings> | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const confirmed = useRef(settings);
  const saving = useRef<DeepPartial<Settings> | null>(null);
  /** Saves that failed in a row (network or server down): spaces out the retries. */
  const failures = useRef(0);
  const journal = useRef<string | null>(null);
  const persist = (patch: DeepPartial<Settings> | null) => {
    try { journal.current = recordUnconfirmed(journal.current, patch); }
    catch (e) { setSaveError(e instanceof Error ? e.message : String(e)); }
  };
  const phoneOverrides = useRef<DeepPartial<Settings>>(initialOverrides);

  useEffect(() => {
    if (!canRead) return;
    let cancelled = false;
    let retry: ReturnType<typeof setTimeout> | undefined;
    let inFlight = false;
    let controller: AbortController | undefined;
    let resolved = false;
    const load = async () => {
      if (cancelled || inFlight || resolved || phone && document.hidden) return;
      inFlight = true;
      controller = new AbortController();
      const deadline = phone ? setTimeout(() => controller?.abort(), 15_000) : undefined;
      try {
        if (!phoneMode() && !MOCK) await replayUnconfirmed(api.patchSettings);
        if (cancelled) return;
        const remote = await api.getSettings(phone ? controller.signal : undefined);
        if (cancelled) return;
        // A phone reads the desktop's settings but keeps its own changes to itself.
        store.current = phoneMode() ? 'phone' : 'remote';
        confirmed.current = deepMerge(DEFAULT_SETTINGS, remote);
        setRedactApplied(confirmed.current.privacy.redactSecrets);
        setPricesApplied(p => structuralShare(p, confirmed.current.prices));
        if (store.current === 'phone') {
          const overrides = readLocal(phoneStorageKey(PHONE_OVERRIDES_KEY));
          const legacy = !overrides && readLocal(LOCAL_KEY);
          phoneOverrides.current = overrides ? phonePreferences(overrides) : legacyPhonePreferences(legacy || undefined, confirmed.current);
          if (legacy) {
            try {
              localStorage.setItem(phoneStorageKey(PHONE_OVERRIDES_KEY), JSON.stringify(phoneOverrides.current));
              localStorage.removeItem(LOCAL_KEY);
            } catch { /* Storage may be unavailable; the in-memory overrides still apply. */ }
          }
          confirmed.current = deepMerge(confirmed.current, phoneOverrides.current);
        }
        // Keep anything the user changed while the request was in flight.
        setSettings(deepMerge(confirmed.current, pending.current ?? undefined));
        setLoaded(true);
        resolved = true;
      } catch (e) {
        if (cancelled) return;
        if (e instanceof ApiError && (e.status === 404 || e.status === 405)) {
          store.current = phone ? 'phone' : 'local';
          confirmed.current = deepMerge(DEFAULT_SETTINGS, phone ? phoneOverrides.current : readLocal(LOCAL_KEY));
          setSettings(deepMerge(confirmed.current, pending.current ?? undefined));
          setLoaded(true);
          resolved = true;
        } else {
          // Backend not reachable yet: stay usable with defaults and try again.
          if (!phone || !document.hidden) retry = setTimeout(() => void load(), 5000);
        }
      } finally {
        inFlight = false;
        clearTimeout(deadline);
      }
      if (!phone) api.getMeta().then(
        (m) => !cancelled && setMeta(m),
        () => {},
      );
    };
    const wake = () => {
      clearTimeout(retry);
      if (!document.hidden) void load();
      else controller?.abort();
    };
    void load();
    if (phone) document.addEventListener('visibilitychange', wake);
    return () => {
      cancelled = true;
      clearTimeout(retry);
      controller?.abort();
      document.removeEventListener('visibilitychange', wake);
    };
  }, [canRead, phone]);

  // Phone UI language follows the phone, not the desktop OS. Metadata is only
  // necessary on the other screens; do not make it a workspace startup RPC.
  useEffect(() => {
    if (!canRead || !phone || route === 'workspace' || meta) return;
    let active = true;
    api.getMeta().then(m => { if (active) setMeta(m); }, () => {});
    return () => { active = false; };
  }, [canRead, phone, route, meta]);

  // Desktop windows follow saved preferences while keeping their own unsaved edits.
  const { data: observedPreferences, set: confirmPreferences, refresh: refreshPreferences } = usePoll(
    async signal => preferences(await api.getSettings(signal)),
    15_000,
    { enabled: loaded && store.current !== 'local', pauseWhenHidden: phone, deferFirst: phone, share: (prev, next) => structuralShare(prev ?? next, next) },
  );
  useEffect(() => {
    if (!observedPreferences) return;
    const { redactSecrets: observedRedaction, theme, sendKey, localSessionsOnly } = observedPreferences;
    if (store.current === 'phone') {
      confirmed.current = deepMerge(confirmed.current, { privacy: { localSessionsOnly } });
      setSettings(s => s.privacy.localSessionsOnly === localSessionsOnly ? s : deepMerge(s, { privacy: { localSessionsOnly } }));
    } else if (store.current === 'remote') {
      const { phoneSessions } = observedPreferences;
      confirmed.current = deepMerge(confirmed.current, { phoneSessions, privacy: { localSessionsOnly } });
      const followMode = pending.current?.privacy?.localSessionsOnly === undefined &&
        saving.current?.privacy?.localSessionsOnly === undefined;
      setSettings(s => followMode && s.privacy.localSessionsOnly !== localSessionsOnly
        ? deepMerge(s, { phoneSessions, privacy: { localSessionsOnly } })
        : s.phoneSessions === phoneSessions ? s : { ...s, phoneSessions });
    }
    setRedactApplied(observedRedaction);
    if (store.current === 'remote' && pending.current?.privacy?.redactSecrets === undefined &&
        saving.current?.privacy?.redactSecrets === undefined) {
      setSettings(s => s.privacy.redactSecrets === observedRedaction ? s :
        deepMerge(s, { privacy: { redactSecrets: observedRedaction } }));
    }
    if (store.current === 'remote' && pending.current?.sendKey === undefined && saving.current?.sendKey === undefined) {
      confirmed.current = { ...confirmed.current, sendKey };
      setSettings(s => s.sendKey === sendKey ? s : { ...s, sendKey });
    }
    const sharedTheme = store.current === 'remote' ? observedThemeUpdate(theme, pending.current, saving.current) : undefined;
    if (sharedTheme !== undefined) {
      confirmed.current = { ...confirmed.current, theme: sharedTheme };
      setSettings(s => s.theme === sharedTheme ? s : { ...s, theme: sharedTheme });
    }
  }, [observedPreferences]);
  useEffect(() => {
    const notice = (event: StorageEvent) => {
      if (store.current !== 'remote') return;
      if (event.key === REDACTION_NOTICE) {
        const applied = event.newValue?.split('@')[0];
        if (applied === 'true' || applied === 'false') {
          confirmPreferences({ ...preferences(confirmed.current), redactSecrets: applied === 'true' });
        }
      } else if (event.key !== THEME_NOTICE && event.key !== SEND_KEY_NOTICE) return;
      refreshPreferences();
    };
    window.addEventListener('storage', notice);
    return () => window.removeEventListener('storage', notice);
  }, [confirmPreferences, refreshPreferences]);

  const flush = useCallback((keepalive = false) => {
    clearTimeout(timer.current);
    const body = pending.current;
    if (keepalive && !MOCK && store.current === 'remote' && (saving.current || body)) {
      persist(deepMerge(saving.current ?? {}, body ?? undefined));
    }
    if (!body || saving.current) return;
    if (store.current === 'local' || store.current === 'phone') {
      const phone = store.current === 'phone';
      const next = deepMerge(phone ? phoneOverrides.current : confirmed.current, body);
      try {
        localStorage.setItem(phone ? phoneStorageKey(PHONE_OVERRIDES_KEY) : LOCAL_KEY, JSON.stringify(next));
        if (phone) phoneOverrides.current = next;
        confirmed.current = deepMerge(confirmed.current, body);
        pending.current = null;
        setSaveError(null);
      } catch (e) {
        setSaveError(e instanceof Error ? e.message : String(e));
      }
      return;
    }
    if (store.current !== 'remote') {
      timer.current = setTimeout(flush, 1000);
      return;
    }
    pending.current = null;
    saving.current = body;
    let flushRemaining = true;
    let retryIn = 0;
    // The backend merges session metadata by key. Send only this window's patch,
    // including on pagehide (no preliminary non-keepalive request).
    const send = api.patchSettings(body, keepalive);
    send.then(
      ({ notApplied, ...saved }) => {
        failures.current = 0;
        confirmed.current = deepMerge(DEFAULT_SETTINGS, saved);
        setSettings(deepMerge(confirmed.current, pending.current ?? undefined));
        confirmPreferences(preferences(confirmed.current));
        if (body.privacy?.redactSecrets !== undefined) {
          try { localStorage.setItem(REDACTION_NOTICE, `${confirmed.current.privacy.redactSecrets}@${Date.now()}`); }
          catch { /* Other clients still poll the server. */ }
        }
        if (body.sendKey !== undefined) {
          try { localStorage.setItem(SEND_KEY_NOTICE, `${confirmed.current.sendKey}@${Date.now()}`); }
          catch { /* Other clients still poll the server. */ }
        }
        if (body.theme !== undefined) {
          try { localStorage.setItem(THEME_NOTICE, `${confirmed.current.theme}@${Date.now()}`); }
          catch { /* Other clients still poll the server. */ }
        }
        setRedactApplied(confirmed.current.privacy.redactSecrets);
        setPricesApplied(p => structuralShare(p, confirmed.current.prices));
        setSaveError(notApplied?.length ? NOT_APPLIED : null);
      },
      (e: unknown) => {
        if (e instanceof ApiError && e.status === 400) {
          const keep = deepMerge(withoutInvalidField(body, e.field), pending.current ?? undefined);
          pending.current = Object.keys(keep).length ? keep : null;
          setSettings(deepMerge(confirmed.current, keep));
        } else {
          // A transient failure keeps the unsent patch and tries it again later,
          // even when nothing else changes in the meantime.
          pending.current = deepMerge(body, pending.current ?? undefined);
          retryIn = Math.min(60_000, 2000 * 2 ** failures.current++);
        }
        setSaveError(e instanceof Error ? e.message : String(e));
      },
    ).finally(() => {
      saving.current = null;
      if (journal.current) persist(pending.current);
      if (flushRemaining && pending.current) {
        timer.current = setTimeout(flush, retryIn || (pending.current.theme === undefined ? SAVE_DEBOUNCE_MS : 0));
      }
    });
  }, [confirmPreferences]);

  const patch = useCallback(
    ({ phoneSessions: _list, ...partial }: DeepPartial<Settings>) => {
      if (store.current === 'phone') partial = phonePreferences(partial);
      setSettings((s) => deepMerge(s, partial));
      pending.current = deepMerge(pending.current ?? {}, partial);
      clearTimeout(timer.current);
      // The shell follows the saved theme, so do not delay appearance changes.
      if (partial.theme !== undefined && store.current === 'remote') flush();
      else timer.current = setTimeout(flush, SAVE_DEBOUNCE_MS);
    },
    [flush],
  );
  // Never debounce, journal or retry sharing. A delayed retry could undo a later unshare.
  const setPhoneShared = useCallback(async (key: string, shared: boolean) => {
    if (store.current !== 'remote') throw new ApiError(503, 'settings_unavailable');
    const saved = await api.patchSettings({ phoneSessions: { [key]: shared } });
    confirmPreferences(preferences(saved));
    return saved.privacy.localSessionsOnly;
  }, [confirmPreferences]);

  useEffect(() => {
    const onHide = () => flush(true);
    window.addEventListener('pagehide', onHide);
    return () => window.removeEventListener('pagehide', onHide);
  }, [flush]);

  // Theme: explicit choice, or follow the OS and its changes.
  useEffect(() => {
    applyTheme(settings.theme);
    if (settings.theme !== 'system') return;
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const onChange = () => applyTheme('system');
    mq.addEventListener('change', onChange);
    return () => mq.removeEventListener('change', onChange);
  }, [settings.theme]);

  const lang = resolveLang(settings.language, phone ? undefined : meta?.locale);
  useEffect(() => {
    document.documentElement.lang = lang;
    if (loaded && phoneMode()) void workerLanguage(lang).catch(() => {});
  }, [lang, loaded]);
  useEffect(() => {
    document.documentElement.classList.toggle('mask', settings.privacy.mask);
  }, [settings.privacy.mask]);

  const i18n = useMemo<I18n>(() => ({ lang, t: (key, params) => translate(lang, key, params) }), [lang]);

  const quota = settings.refresh.quota;
  const dashboardMs = quota === 'adaptive' ? 30_000 : Math.max(30, quota) * 1000;
  // A phone is told about changes (live events), so it polls slowly.
  // Polls keep unchanged parts (and the whole snapshot when only its timestamp moved),
  // so the workspace re-renders only what changed.
  const [phoneApprovals, setPhoneApprovals] = useState<Approval[]>([]);
  const [phoneBoardVerified, setPhoneBoardVerified] = useState(false);
  const board = usePoll(async signal => {
    if (!phone) return api.getBoard(signal);
    const result = await api.getPhoneBoard(signal);
    if (!signal.aborted) {
      if (result.approvals !== null) setPhoneApprovals(prev => structuralShare(prev, result.approvals!));
      if (result.board) setPhoneBoardVerified(true);
    }
    if (result.error) throw result.error;
    if (!result.board) throw new ApiError(503, 'board_unavailable');
    return result.board;
  }, phone ? 30_000 : 1500, {
    enabled: canRead && route !== 'temporary', share: shareBoard, initial: phone && canRead ? readPhoneBoard : undefined, pauseWhenHidden: phone, retryMs: phone ? 2000 : undefined,
  });
  const cachePrivacy = useRef<{ previous: boolean | null; blocked?: BoardSnapshot }>({ previous: null });
  useEffect(() => {
    if (!phone || !canRead) return;
    const guard = cachePrivacy.current;
    if (guard.previous === false && redactApplied === true) {
      // Do not persist the old raw board under the newly enabled redaction policy.
      guard.blocked = board.data;
      board.refresh();
    }
    guard.previous = redactApplied;
    if ((board.error instanceof ApiError && [401, 404].includes(board.error.status)) || redactApplied === false) clearPhoneSnapshots();
    else if (redactApplied === true && phoneBoardVerified && board.data && !board.error && board.data !== guard.blocked) {
      guard.blocked = undefined;
      cachePhoneBoard(board.data);
    }
  }, [phone, canRead, board.data, board.error, board.refresh, redactApplied, phoneBoardVerified]);
  const dashboard = usePoll((signal) => api.getDashboard(lang, signal), dashboardMs, {
    key: lang, share: shareSnapshot, pauseWhenHidden: phone,
    enabled: canRead && route !== 'temporary' && (!phone || (loaded && (!board.loading || route !== 'workspace'))),
  });
  // Run once for the application, not once per row or pane. This also migrates
  // existing hidden sessions when their first board snapshot arrives.
  useEffect(() => {
    if (!loaded || !board.data || phone && (!phoneBoardVerified || board.error)) return;
    const changes = archiveActivity(allSessions(board.data), settings.sessionMeta ?? {});
    if (Object.keys(changes).length) patch({ sessionMeta: changes });
  }, [loaded, board.data, board.error, phone, phoneBoardVerified, settings.sessionMeta, patch]);

  const phoneState = useMemo(() => ({ approvals: phoneApprovals, verified: phoneBoardVerified }), [phoneApprovals, phoneBoardVerified]);
  const settingsValue = useMemo(
    () => ({ settings, meta, loaded, saveError, patch, setPhoneShared, redactApplied, pricesApplied }),
    [settings, meta, loaded, saveError, patch, setPhoneShared, redactApplied, pricesApplied],
  );

  return (
    <SettingsContext.Provider value={settingsValue}>
      <I18nContext.Provider value={i18n}>
        <ClockContext.Provider value={settings.clock}>
          <BoardContext.Provider value={board}>
            <DashboardContext.Provider value={dashboard}><PhoneApprovalsContext.Provider value={phoneState}>{children}</PhoneApprovalsContext.Provider></DashboardContext.Provider>
          </BoardContext.Provider>
        </ClockContext.Provider>
      </I18nContext.Provider>
    </SettingsContext.Provider>
  );
}

/**
 * Per-session choices (name, pin, unread, archive) kept in the settings store.
 * Only changed session fields are sent; the backend merges them by key.
 */
export function useSessionMeta() {
  const { settings, patch, loaded } = useSettings();
  const meta = settings.sessionMeta ?? {};
  const baseline = settings.seenBaseline;
  // First run: everything that already finished counts as seen.
  useEffect(() => {
    if (loaded && !baseline) patch({ seenBaseline: new Date().toISOString() });
  }, [loaded, baseline, patch]);
  // Only the change is queued; the save merges it into the stored map (see `flush`),
  // so another window's choices are not overwritten with this window's old copy.
  const update = useCallback((key: string, change: SessionMeta) => patch({ sessionMeta: { [key]: change } }), [patch]);
  const updateMany = useCallback((changes: Record<string, SessionMeta>) => {
    if (Object.keys(changes).length) patch({ sessionMeta: changes });
  }, [patch]);
  return { meta, update, updateMany, baseline };
}
