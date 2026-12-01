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
import { ApiError, api } from '../api';
import { phoneMode } from '../lib/phone';
import { I18nContext, resolveLang, translate, type I18n } from '../i18n';
import { deepMerge, usePoll, type PollState } from '../lib/poll';
import { shareSnapshot } from '../lib/share';
import type { BoardSnapshot, DashboardResponse, DeepPartial, Meta, SessionMeta, Settings } from '../types';
import { DEFAULT_SETTINGS } from './defaults';

const LOCAL_KEY = 'seeagents.settings';
const SAVE_DEBOUNCE_MS = 400;

interface SettingsCtx {
  settings: Settings;
  meta: Meta | null;
  /** False until the first load attempt finished (successfully or not). */
  loaded: boolean;
  /** Set when the last save failed; cleared by the next successful one. */
  saveError: string | null;
  /** Optimistic deep-merge; network writes are debounced and coalesced. */
  patch: (partial: DeepPartial<Settings>) => void;
}

const SettingsContext = createContext<SettingsCtx>({
  settings: DEFAULT_SETTINGS,
  meta: null,
  loaded: false,
  saveError: null,
  patch: () => {},
});

export const useSettings = () => useContext(SettingsContext);

interface DataCtx {
  board: PollState<BoardSnapshot>;
  dashboard: PollState<DashboardResponse>;
}

const DataContext = createContext<DataCtx | null>(null);

export function useData(): DataCtx {
  const ctx = useContext(DataContext);
  if (!ctx) throw new Error('useData outside AppProviders');
  return ctx;
}

function readLocal(): DeepPartial<Settings> | undefined {
  try {
    const raw = localStorage.getItem(LOCAL_KEY);
    return raw ? (JSON.parse(raw) as DeepPartial<Settings>) : undefined;
  } catch {
    return undefined;
  }
}

function applyTheme(theme: Settings['theme']) {
  const dark =
    theme === 'dark' || (theme === 'system' && window.matchMedia('(prefers-color-scheme: dark)').matches);
  document.documentElement.dataset.theme = dark ? 'dark' : 'light';
}

const shareBoard = (prev: BoardSnapshot | undefined, next: BoardSnapshot) => shareSnapshot(prev, next, ['generated_at']);

export function AppProviders({ children }: { children: ReactNode }) {
  const [settings, setSettings] = useState<Settings>(DEFAULT_SETTINGS);
  const [meta, setMeta] = useState<Meta | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  /** 'remote' once /api/settings answered; 'local' when the route does not exist (older backend). */
  const store = useRef<'remote' | 'local' | 'pending'>('pending');
  const pending = useRef<DeepPartial<Settings> | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const latest = useRef(settings);
  latest.current = settings;

  useEffect(() => {
    let cancelled = false;
    let retry: ReturnType<typeof setTimeout> | undefined;
    const load = async () => {
      try {
        const remote = await api.getSettings();
        if (cancelled) return;
        // A phone reads the desktop's settings but keeps its own changes to itself.
        store.current = phoneMode() ? 'local' : 'remote';
        // Keep anything the user changed while the request was in flight.
        setSettings(deepMerge(deepMerge(DEFAULT_SETTINGS, remote as DeepPartial<Settings>), pending.current ?? undefined));
        setLoaded(true);
      } catch (e) {
        if (cancelled) return;
        if (e instanceof ApiError && (e.status === 404 || e.status === 405)) {
          store.current = 'local';
          setSettings((s) => deepMerge(deepMerge(s, readLocal()), pending.current ?? undefined));
          setLoaded(true);
        } else {
          // Backend not reachable yet: stay usable with defaults and try again.
          setLoaded(true);
          retry = setTimeout(() => void load(), 5000);
        }
      }
      api.getMeta().then(
        (m) => !cancelled && setMeta(m),
        () => {},
      );
    };
    void load();
    return () => {
      cancelled = true;
      clearTimeout(retry);
    };
  }, []);

  const flush = useCallback(() => {
    clearTimeout(timer.current);
    const body = pending.current;
    if (!body) return;
    if (store.current === 'local') {
      pending.current = null;
      try {
        localStorage.setItem(LOCAL_KEY, JSON.stringify(latest.current));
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
    api.patchSettings(body).then(
      () => setSaveError(null),
      (e: unknown) => {
        // Put the unsent changes back so the next save carries them too.
        pending.current = deepMerge(body, pending.current ?? undefined);
        setSaveError(e instanceof Error ? e.message : String(e));
      },
    );
  }, []);

  const patch = useCallback(
    (partial: DeepPartial<Settings>) => {
      setSettings((s) => deepMerge(s, partial));
      pending.current = deepMerge(pending.current ?? {}, partial);
      clearTimeout(timer.current);
      timer.current = setTimeout(flush, SAVE_DEBOUNCE_MS);
    },
    [flush],
  );

  useEffect(() => {
    window.addEventListener('pagehide', flush);
    return () => window.removeEventListener('pagehide', flush);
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

  const lang = resolveLang(settings.language, meta?.locale);
  useEffect(() => {
    document.documentElement.lang = lang;
  }, [lang]);
  useEffect(() => {
    document.documentElement.classList.toggle('mask', settings.privacy.mask);
  }, [settings.privacy.mask]);

  const i18n = useMemo<I18n>(() => ({ lang, t: (key, params) => translate(lang, key, params) }), [lang]);

  const quota = settings.refresh.quota;
  const dashboardMs = quota === 'adaptive' ? 30_000 : Math.max(30, quota) * 1000;
  // A phone is told about changes (live events), so it polls slowly.
  // Polls keep unchanged parts (and the whole snapshot when only its timestamp moved),
  // so the workspace re-renders only what changed.
  const board = usePoll(api.getBoard, phoneMode() ? 15_000 : 1500, { share: shareBoard });
  const dashboard = usePoll(() => api.getDashboard(lang), dashboardMs, { key: lang, share: shareSnapshot });

  const settingsValue = useMemo(
    () => ({ settings, meta, loaded, saveError, patch }),
    [settings, meta, loaded, saveError, patch],
  );
  const dataValue = useMemo(() => ({ board, dashboard }), [board, dashboard]);

  return (
    <SettingsContext.Provider value={settingsValue}>
      <I18nContext.Provider value={i18n}>
        <DataContext.Provider value={dataValue}>{children}</DataContext.Provider>
      </I18nContext.Provider>
    </SettingsContext.Provider>
  );
}

/**
 * Per-session choices (name, pin, unread, archive) kept in the settings store.
 * The whole map is always sent: the backend keeps unknown top-level keys as given.
 */
export function useSessionMeta() {
  const { settings, patch, loaded } = useSettings();
  const meta = settings.sessionMeta ?? {};
  const baseline = settings.seenBaseline;
  // First run: everything that already finished counts as seen.
  useEffect(() => {
    if (loaded && !baseline) patch({ seenBaseline: new Date().toISOString() });
  }, [loaded, baseline, patch]);
  const update = useCallback(
    (key: string, change: SessionMeta) => {
      const current = settings.sessionMeta ?? {};
      patch({ sessionMeta: { ...current, [key]: { ...current[key], ...change } } });
    },
    [settings.sessionMeta, patch],
  );
  return { meta, update, baseline };
}
