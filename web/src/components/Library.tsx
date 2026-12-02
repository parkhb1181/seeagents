import { useEffect, useMemo, useRef, useState } from 'react';
import {
  ExternalLink,
  FolderOpen,
  Pencil,
  Play,
  Plus,
  Search,
  Trash2,
  X,
} from 'lucide-react';
import { api } from '../api';
import { maskEmails } from '../lib/format';
import { useSettings } from '../state/app';
import { scheduleError, scheduleInput } from '../lib/schedule';
import { effortLabel } from './ModelCard';
import { WorktreeSetup } from './Worktrees';
import type { WorktreeCreated, WorktreeListing } from '../types';
import { PermissionPicker, usePermissionModes } from './PermissionModes';
import { withPick, type PermPicks } from '../lib/perm';
import { phoneMode } from '../lib/phone';
import { useT, type TKey } from '../i18n';
import type {
  Artifact,
  BoardProvider,
  Extension,
  ModelsResp,
  PaneRef,
  Schedule,
  ScheduleWhen,
  SearchHit,
} from '../types';
import { Dialog, ProviderMark, Skeleton, StateCard, Switch } from './ui';
import { AccountField, selectedAccount, useReadyAccounts } from './AccountProfile';
import { UsageView } from './UsageView';

import { SEARCH_SEED_EVENT, takeSearchSeed, type LibraryView } from './LibraryNav';

export type { LibraryView } from './LibraryNav';

const DAY_KEYS = [
  'library.day.mon',
  'library.day.tue',
  'library.day.wed',
  'library.day.thu',
  'library.day.fri',
  'library.day.sat',
  'library.day.sun',
] as const;

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

function folderOf(cwd: string): string {
  const parts = cwd.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? cwd;
}

function useDateFmt() {
  const { lang } = useT();
  return useMemo(
    () => new Intl.DateTimeFormat(lang, { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' }),
    [lang],
  );
}

/** Main-area page for one library view (the panes come back on close). */
export function LibraryPanel({
  view,
  folders,
  onClose,
  onOpenSession,
}: {
  view: LibraryView;
  folders: string[];
  onClose: () => void;
  onOpenSession: (ref: PaneRef) => void;
}) {
  const { t } = useT();
  const title = {
    search: t('library.search'),
    artifacts: t('library.artifacts'),
    scheduled: t('library.scheduled'),
    plugins: t('library.plugins'),
    usage: t('usage.title'),
  }[view];
  return (
    <section className="library" aria-label={title}>
      <header className="library-head">
        <h1>{title}</h1>
        <span className="grow" />
        <button type="button" className="icon-btn" aria-label={t('common.close')} title={t('common.close')} onClick={onClose}>
          <X size={16} aria-hidden="true" />
        </button>
      </header>
      <div className="library-body">
        {view === 'search' && <SearchView onOpenSession={onOpenSession} />}
        {view === 'artifacts' && <ArtifactsView onOpenSession={onOpenSession} />}
        {view === 'scheduled' && <ScheduledView folders={folders} />}
        {view === 'plugins' && <PluginsView />}
        {view === 'usage' && <UsageView />}
      </div>
    </section>
  );
}

// ── search ──────────────────────────────────────────────────────────────────

function SearchView({ onOpenSession }: { onOpenSession: (ref: PaneRef) => void }) {
  const { t } = useT();
  const fmt = useDateFmt();
  const { settings } = useSettings();
  const [q, setQ] = useState(takeSearchSeed);
  const [result, setResult] = useState<{ query: string; hits: SearchHit[] } | null>(null);
  const hits = result?.query === q.trim() ? result.hits : null;
  const [partial, setPartial] = useState(false);
  const [indexing, setIndexing] = useState(false);
  const [retry, setRetry] = useState(0);
  const [polls, setPolls] = useState(0);
  const MAX_INDEX_POLLS = 6;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    input.current?.focus();
    const reseed = () => { setPolls(0); setQ(takeSearchSeed()); setRetry(v => v + 1); input.current?.focus(); };
    window.addEventListener(SEARCH_SEED_EVENT, reseed);
    return () => window.removeEventListener(SEARCH_SEED_EVENT, reseed);
  }, []);
  useEffect(() => {
    const query = q.trim();
    if (query.length < 2) {
      setResult(null);
      setPartial(false);
      setIndexing(false);
      setBusy(false);
      setError(null);
      return;
    }
    let live = true;
    setBusy(true);
    const id = setTimeout(() => {
      api.search(query).then(
        (page) => {
          if (!live) return;
          setResult({ query, hits: page.hits });
          setPartial(page.partial);
          setIndexing(Boolean(page.indexing));
          setError(null);
        },
        (e) => { if (live) { setError(errText(e)); setIndexing(false); } },
      ).finally(() => live && setBusy(false));
    }, 300);
    return () => {
      live = false;
      clearTimeout(id);
    };
  }, [q, retry]);
  useEffect(() => {
    if (!indexing || busy || polls >= MAX_INDEX_POLLS) return;
    const id = setTimeout(() => { setPolls(v => v + 1); setRetry(v => v + 1); }, 5000);
    return () => clearTimeout(id);
  }, [indexing, busy, polls, retry]);
  return (
    <>
      <div className="search library-search">
        <Search size={14} aria-hidden="true" />
        <input
          ref={input}
          type="search"
          value={q}
          placeholder={t('library.searchPlaceholder')}
          aria-label={t('library.search')}
          onChange={(e) => { setPolls(0); setQ(e.target.value); }}
        />
      </div>
      <p className="muted small">{t('palette.filters')}</p>
      {indexing && polls < MAX_INDEX_POLLS && <p className="muted small" role="status">{t('palette.indexing')}</p>}
      {indexing && polls >= MAX_INDEX_POLLS && !busy && <p className="muted small">{t('library.indexPaused')} <button type="button" className="link-btn" onClick={() => { setPolls(0); setRetry(v => v + 1); }}>{t('common.retry')}</button></p>}
      {error && <p className="inline-error" role="alert">{t('common.failed', { msg: error })} <button type="button" className="link-btn" onClick={() => { setPolls(0); setRetry(v => v + 1); }}>{t('common.retry')}</button></p>}
      {busy && hits === null && <Skeleton lines={4} />}
      {hits && hits.length === 0 && !busy && <p className="muted small">{t('library.noResults', { q: q.trim() })}</p>}
      {hits && hits.length > 0 && (
        <ul className="library-list" aria-busy={busy}>
          {hits.map((h) => (
            <li key={`${h.provider}:${h.id}`}>
              <button type="button" className="library-row" onClick={() => onOpenSession({ provider: h.provider, id: h.id })}>
                <span className="library-row-top">
                  <ProviderMark provider={h.provider} />
                  <span className="library-title">{h.title || t('sidebar.untitled')}</span>
                  <span className="muted small">{folderOf(maskEmails(h.cwd, settings.privacy.mask))} · {fmt.format(new Date(h.updated_at))}</span>
                </span>
                {h.snippet && <span className="library-snippet">
                  <span className="muted">{h.role === 'user' ? t('library.you') : t('library.agent')}: </span>
                  {h.snippet}
                  {h.matches > 1 && <span className="muted"> {t('library.more', { n: h.matches - 1 })}</span>}
                </span>}
              </button>
            </li>
          ))}
        </ul>
      )}
      {hits && partial && <p className="muted small">{t('library.partial')}</p>}
      {hits === null && !busy && <p className="muted small">{t('library.searchHint')}</p>}
    </>
  );
}

// ── artifacts ───────────────────────────────────────────────────────────────

function FileActions({ path, exists }: { path: string; exists: boolean }) {
  const { t } = useT();
  const [error, setError] = useState<string | null>(null);
  const act = (reveal: boolean) => api.openFile(path, reveal).then(() => setError(null), (e) => setError(errText(e)));
  return (
    <span className="library-actions">
      {exists && (
        <>
          <button type="button" className="icon-btn" title={t('library.open')} aria-label={t('library.open')} onClick={() => act(false)}>
            <ExternalLink size={14} aria-hidden="true" />
          </button>
          <button type="button" className="icon-btn" title={t('library.reveal')} aria-label={t('library.reveal')} onClick={() => act(true)}>
            <FolderOpen size={14} aria-hidden="true" />
          </button>
        </>
      )}
      {error && <span className="inline-error small" role="alert">{error}</span>}
    </span>
  );
}

function ArtifactsView({ onOpenSession }: { onOpenSession: (ref: PaneRef) => void }) {
  const { t } = useT();
  const fmt = useDateFmt();
  const [list, setList] = useState<Artifact[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState('');
  useEffect(() => {
    api.getArtifacts(14).then(setList, (e) => setError(errText(e)));
  }, []);
  const shown = (list ?? []).filter((a) => {
    const f = filter.trim().toLowerCase();
    return !f || a.path.toLowerCase().includes(f) || a.session_title.toLowerCase().includes(f);
  });
  if (error) return <p className="inline-error" role="alert">{t('library.artifactsError', { msg: error })}</p>;
  if (!list) return <Skeleton lines={6} />;
  if (list.length === 0) return <StateCard title={t('library.noArtifacts')} body={t('library.noArtifactsBody')} />;
  return (
    <>
      <p className="muted small">{t('library.artifactsHint')}</p>
      <div className="search library-search">
        <Search size={14} aria-hidden="true" />
        <input type="search" value={filter} placeholder={t('library.filter')} aria-label={t('library.filter')} onChange={(e) => setFilter(e.target.value)} />
      </div>
      {shown.length === 0 && <p className="muted small" role="status">{t('library.artifactsNoMatch', { q: filter.trim() })}</p>}
      <ul className="library-list">
        {shown.map((a) => (
          <li key={a.path} className={`library-item${a.exists ? '' : ' gone'}`}>
            <span className="library-row-top">
              <ProviderMark provider={a.provider} />
              <span className="library-title" title={a.path}>{a.name}</span>
              <span className={`tag tag-${a.action}`}>{t(`library.action.${a.action}` as const)}</span>
              {!a.exists && <span className="tag">{t('library.missing')}</span>}
              <span className="grow" />
              <FileActions path={a.path} exists={a.exists} />
            </span>
            <span className="muted small library-path">{a.path}</span>
            <button type="button" className="link-btn small" onClick={() => onOpenSession({ provider: a.provider, id: a.session_id })}>
              {a.session_title || t('sidebar.untitled')} · {fmt.format(new Date(a.at))}
            </button>
          </li>
        ))}
      </ul>
    </>
  );
}

// ── skills and plugins ──────────────────────────────────────────────────────

function PluginsView() {
  const { t } = useT();
  const [list, setList] = useState<Extension[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    api.getExtensions().then(setList, (e) => setError(errText(e)));
  }, []);
  if (error) return <p className="inline-error" role="alert">{t('common.failed', { msg: error })}</p>;
  if (!list) return <Skeleton lines={6} />;
  if (list.length === 0) return <StateCard title={t('library.noPlugins')} body={t('library.noPluginsBody')} />;
  const agents: Extension['agent'][] = ['claude', 'codex', 'antigravity'];
  const names = { claude: 'Claude Code', codex: 'Codex', antigravity: 'Antigravity' };
  return (
    <>
      <p className="muted small">{t('library.pluginsHint')}</p>
      {agents.map((agent) => {
        const rows = list.filter((e) => e.agent === agent);
        if (rows.length === 0) return null;
        return (
          <section key={agent} className="library-group">
            <h2>
              <ProviderMark provider={agent} /> {names[agent]} <span className="count">{rows.length}</span>
            </h2>
            <ul className="library-list">
              {rows.map((e) => (
                <li key={`${e.kind}:${e.name}`} className="library-item">
                  <span className="library-row-top">
                    <span className="library-title">{e.name}</span>
                    <span className="tag">{t(`library.kind.${e.kind}` as const)}</span>
                    {e.ours && <span className="tag tag-ours">SeeAgents</span>}
                    {e.kind === 'plugin' && <span className={`tag${e.enabled ? ' tag-on' : ''}`}>{e.enabled ? t('library.on') : t('library.off')}</span>}
                    <span className="grow" />
                    <FileActions path={e.path} exists />
                  </span>
                  {e.description && <span className="muted small">{e.description}</span>}
                </li>
              ))}
            </ul>
          </section>
        );
      })}
    </>
  );
}

// ── scheduled sessions ──────────────────────────────────────────────────────

function useModels() {
  const [models, setModels] = useState<ModelsResp | null>(null);
  useEffect(() => {
    api.getModels().then(setModels, () => setModels(null));
  }, []);
  return models;
}

function whenText(w: ScheduleWhen, t: ReturnType<typeof useT>['t'], fmt: Intl.DateTimeFormat): string {
  const dayNames = DAY_KEYS.map((k) => t(k));
  switch (w.kind) {
    case 'once':
      return t('library.when.onceAt', { at: fmt.format(new Date(w.at)) });
    case 'daily':
      return t('library.when.dailyAt', { time: w.time });
    case 'weekly':
      return t('library.when.weeklyAt', { days: w.days.map((d) => dayNames[d]).join(', '), time: w.time });
    case 'interval':
      return t('library.when.everyHours', { n: w.hours });
  }
}

function ScheduledView({ folders }: { folders: string[] }) {
  const { t } = useT();
  const fmt = useDateFmt();
  const [list, setList] = useState<Schedule[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [editing, setEditing] = useState<Schedule | 'new' | null>(null);
  const [deleting, setDeleting] = useState<Schedule | null>(null);
  const [listError, setListError] = useState('');
  const pending = useRef(new Set<string>());
  const [running, setRunning] = useState(new Set<string>());
  const load = () => api.getSchedules().then(
    rows => { setList(rows); setListError(''); },
    e => setListError(errText(e)),
  );
  useEffect(() => {
    load();
    const id = setInterval(load, 30_000);
    return () => clearInterval(id);
  }, []);
  const replace = (s: Schedule) => setList((l) => (l ?? []).map((x) => (x.id === s.id ? s : x)));
  const act = (p: Promise<Schedule>) => p.then(s => { replace(s); setError(null); }, e => setError(errText(e)));
  const run = async (id: string) => {
    if (pending.current.has(id)) return;
    pending.current.add(id);
    setRunning(new Set(pending.current));
    try { await act(api.runSchedule(id)); }
    finally {
      pending.current.delete(id);
      setRunning(new Set(pending.current));
    }
  };
  return (
    <>
      <div className="library-toolbar">
        <p className="muted small">{t('library.scheduledHint')}</p>
        <span className="grow" />
        <button type="button" className="btn btn-primary" onClick={() => setEditing('new')}>
          <Plus size={14} aria-hidden="true" /> {t('library.newSchedule')}
        </button>
      </div>
      {error && <p className="inline-error" role="alert">{t('common.failed', { msg: error })}</p>}
      {listError && <p className="inline-error" role="alert">{t('common.failed', { msg: listError })}</p>}
      {!list && !listError && <Skeleton lines={4} />}
      {list && list.length === 0 && <StateCard title={t('library.noSchedules')} body={t('library.noSchedulesBody')} />}
      {list && list.length > 0 && (
        <ul className="library-list">
          {list.map((s) => (
            <li key={s.id} className={`library-item${s.enabled ? '' : ' gone'}`}>
              <span className="library-row-top">
                <ProviderMark provider={s.provider} />
                <span className="library-title">{s.name}</span>
                <span className="muted small">{whenText(s.when, t, fmt)}</span>
                <span className="grow" />
                <Switch checked={s.enabled} label={t('library.enabled')} onChange={(on) => act(api.setScheduleEnabled(s.id, on))} />
                <button type="button" className="icon-btn" title={t('library.runNow')} aria-label={t('library.runNow')} disabled={running.has(s.id)} onClick={() => void run(s.id)}>
                  <Play size={14} aria-hidden="true" />
                </button>
                {running.has(s.id) && <small role="status">{t('library.starting')}</small>}
                <button type="button" className="icon-btn" title={t('library.edit')} aria-label={t('library.edit')} onClick={() => setEditing(s)}>
                  <Pencil size={14} aria-hidden="true" />
                </button>
                <button type="button" className="icon-btn" title={t('library.delete')} aria-label={t('library.delete')} onClick={() => setDeleting(s)}>
                  <Trash2 size={14} aria-hidden="true" />
                </button>
              </span>
              <span className="muted small">
                {folderOf(s.cwd)} · {s.next_run ? t('library.nextRun', { at: fmt.format(new Date(s.next_run)) }) : t('library.noNextRun')}
                {s.last_run && ` · ${t('library.lastRun', { at: fmt.format(new Date(s.last_run)) })}`}
              </span>
              <span className="library-snippet">{s.prompt}</span>
              {s.last_error && <span className="inline-error small">{t('common.failed', { msg: s.last_error })}</span>}
            </li>
          ))}
        </ul>
      )}
      {editing && (
        <ScheduleForm
          initial={editing === 'new' ? null : editing}
          folders={folders}
          onClose={() => setEditing(null)}
          onSaved={() => {
            setEditing(null);
            load();
          }}
        />
      )}
      {deleting && (
        <Dialog title={t('library.deleteTitle')} onClose={() => setDeleting(null)}>
          <p>{t('library.deleteBody', { name: deleting.name })}</p>
          <div className="btn-row">
            <button
              type="button"
              className="btn btn-danger"
              onClick={() =>
                api.deleteSchedule(deleting.id).then(
                  () => {
                    setDeleting(null);
                    setError(null);
                    load();
                  },
                  (e) => setError(errText(e)),
                )
              }
            >
              {t('library.delete')}
            </button>
            <button type="button" className="btn" onClick={() => setDeleting(null)}>
              {t('common.cancel')}
            </button>
          </div>
        </Dialog>
      )}
    </>
  );
}

/** `datetime-local` value (local time) ↔ ISO string. */
function toLocalInput(iso: string): string {
  const d = new Date(iso);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function FolderField({ value, onChange, folders, label }: { value: string; onChange: (v: string) => void; folders: string[]; label: string }) {
  const { t } = useT();
  const id = useMemo(() => `folders-${Math.random().toString(36).slice(2)}`, []);
  const { meta } = useSettings();
  const [picking, setPicking] = useState(false);
  const [pickError, setPickError] = useState<string | null>(null);
  const pick = () => {
    setPicking(true);
    setPickError(null);
    api
      .pickFolder()
      .then((r) => {
        if (r.path) onChange(r.path);
      })
      .catch((e) => setPickError(errText(e)))
      .finally(() => setPicking(false));
  };
  return (
    <label className="field">
      <span>{label}</span>
      <span className="folder-row">
        {phoneMode() ? (
          <select className="input" value={value} onChange={e => onChange(e.target.value)}>
            {folders.length === 0 && <option value="">{t('tabs.noFolders')}</option>}
            {folders.map(folder => <option key={folder} value={folder}>{folder}</option>)}
          </select>
        ) : <input className="input" list={id} value={value} placeholder="~/project" onChange={(e) => onChange(e.target.value)} />}
        {!phoneMode() && meta?.platform === 'macos' && (
          <button type="button" className="btn btn-small" disabled={picking} onClick={pick}>
            {t('library.browse')}
          </button>
        )}
      </span>
      {!phoneMode() && meta && meta.platform !== 'macos' && <span className="muted small">{t('library.folderManual')}</span>}
      {pickError && <span className="inline-error" role="alert">{pickError}</span>}
      <datalist id={id}>
        {folders.map((f) => (
          <option key={f} value={f} />
        ))}
      </datalist>
    </label>
  );
}

function ModelFields({
  models,
  provider,
  model,
  effort,
  onChange,
}: {
  models: ModelsResp | null;
  provider: BoardProvider;
  model: string;
  effort: string;
  onChange: (next: { model?: string; effort?: string }) => void;
}) {
  const { t } = useT();
  const list = models?.[provider];
  if (!list) return null;
  // A model's own levels (Antigravity, Codex), else the provider's.
  const picked = list.models.find((m) => m.id === model);
  const efforts = picked?.efforts.length ? picked.efforts : list.efforts;
  return (
    <div className="field-row">
      <label className="field">
        <span>{t('library.model')}</span>
        <select
          className="input"
          value={model}
          onChange={(e) => {
            // A level the new model does not have goes back to the default.
            const next = list.models.find((m) => m.id === e.target.value);
            const keep = !effort || !next?.efforts.length || next.efforts.includes(effort);
            onChange({ model: e.target.value, ...(keep ? {} : { effort: '' }) });
          }}
        >
          <option value="">{t('library.defaultModel')}</option>
          {list.models.map((m) => (
            <option key={m.id} value={m.id}>
              {m.label}
            </option>
          ))}
        </select>
      </label>
      {efforts.length > 0 && (
        <label className="field">
          <span>{t('library.effort')}</span>
          <select className="input" value={effort} onChange={(e) => onChange({ effort: e.target.value })}>
            <option value="">{t('library.defaultModel')}</option>
            {efforts.map((x) => (
              <option key={x} value={x}>
                {effortLabel(t, x)}
              </option>
            ))}
          </select>
        </label>
      )}
    </div>
  );
}

const AGENT_NAMES: Record<BoardProvider, string> = { claude: 'Claude Code', codex: 'Codex', antigravity: 'Antigravity' };

function ProviderField<P extends BoardProvider>({ value, onChange, options }: { value: P; onChange: (p: P) => void; options: readonly P[] }) {
  const { t } = useT();
  return (
    <fieldset className="field segmented">
      <legend>{t('library.agentLabel')}</legend>
      {options.map((p) => (
        <button key={p} type="button" className={`seg${value === p ? ' on' : ''}`} aria-pressed={value === p} onClick={() => onChange(p)}>
          <ProviderMark provider={p} /> {AGENT_NAMES[p]}
        </button>
      ))}
    </fieldset>
  );
}

export function ScheduleForm({
  initial,
  folders,
  onClose,
  onSaved,
}: {
  initial: Schedule | null;
  folders: string[];
  onClose: () => void;
  onSaved: () => void;
}) {
  const { t } = useT();
  const models = useModels();
  const [name, setName] = useState(initial?.name ?? '');
  const [provider, setProvider] = useState<BoardProvider>(initial?.provider ?? 'claude');
  const [cwd, setCwd] = useState(initial?.cwd ?? folders[0] ?? '');
  const [prompt, setPrompt] = useState(initial?.prompt ?? '');
  const [model, setModel] = useState(initial?.model ?? '');
  const [effort, setEffort] = useState(initial?.effort ?? '');
  const w = initial?.when;
  const [kind, setKind] = useState<ScheduleWhen['kind']>(w?.kind ?? 'daily');
  const [time, setTime] = useState(w && 'time' in w ? w.time : '09:00');
  const [days, setDays] = useState<number[]>(w?.kind === 'weekly' ? w.days : [0, 1, 2, 3, 4]);
  const [hours, setHours] = useState(w?.kind === 'interval' ? w.hours : 6);
  const [at, setAt] = useState(w?.kind === 'once' ? toLocalInput(w.at) : toLocalInput(new Date(Date.now() + 3600_000).toISOString()));
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const when = (): ScheduleWhen => {
    switch (kind) {
      case 'once':
        return { kind, at };
      case 'daily':
        return { kind, time };
      case 'weekly':
        return { kind, days: [...days].sort(), time };
      case 'interval':
        return { kind, hours };
    }
  };
  const input = scheduleInput({
    name: name.trim() || prompt.trim().slice(0, 40),
    provider,
    cwd,
    prompt,
    model: model || null,
    effort: effort || null,
    when: when(),
    enabled: true,
  }, initial);
  const save = () => {
    if (!input) return;
    setBusy(true);
    (initial ? api.updateSchedule(initial.id, input) : api.createSchedule(input)).then(onSaved, (e) => {
      setError(scheduleError(t, e));
      setBusy(false);
    });
  };
  return (
    <Dialog title={initial ? t('library.editSchedule') : t('library.newSchedule')} onClose={onClose} wide>
      <div className="form-stack">
        <label className="field">
          <span>{t('library.name')}</span>
          <input className="input" value={name} placeholder={t('library.namePlaceholder')} onChange={(e) => setName(e.target.value)} />
        </label>
        <ProviderField options={initial?.resume ? [initial.provider] : ['claude', 'codex', 'antigravity'] as const} value={provider} onChange={(p) => { setProvider(p); setModel(''); setEffort(''); }} />
        <FolderField value={cwd} onChange={setCwd} folders={folders} label={t('library.folder')} />
        <label className="field">
          <span>{t('library.prompt')}</span>
          <textarea className="input" rows={4} value={prompt} onChange={(e) => setPrompt(e.target.value)} />
        </label>
        <ModelFields models={models} provider={provider} model={model} effort={effort} onChange={(n) => { if (n.model !== undefined) setModel(n.model); if (n.effort !== undefined) setEffort(n.effort); }} />
        <fieldset className="field segmented">
          <legend>{t('library.repeat')}</legend>
          {(['once', 'daily', 'weekly', 'interval'] as const).map((k) => (
            <button key={k} type="button" className={`seg${kind === k ? ' on' : ''}`} aria-pressed={kind === k} onClick={() => setKind(k)}>
              {t(`library.kindOf.${k}` as const)}
            </button>
          ))}
        </fieldset>
        {kind === 'once' && (
          <label className="field">
            <span>{t('library.at')}</span>
            <input className="input" type="datetime-local" required aria-invalid={!input} value={at} onChange={(e) => setAt(e.target.value)} />
            {!input && <span className="inline-error" role="alert">{t('library.err.time')}</span>}
          </label>
        )}
        {kind === 'weekly' && (
          <fieldset className="field segmented">
            <legend>{t('library.days')}</legend>
            {[0, 1, 2, 3, 4, 5, 6].map((d) => (
              <button
                key={d}
                type="button"
                className={`seg${days.includes(d) ? ' on' : ''}`}
                aria-pressed={days.includes(d)}
                onClick={() => setDays((x) => (x.includes(d) ? x.filter((y) => y !== d) : [...x, d]))}
              >
                {t(DAY_KEYS[d])}
              </button>
            ))}
          </fieldset>
        )}
        {(kind === 'daily' || kind === 'weekly') && (
          <label className="field">
            <span>{t('library.time')}</span>
            <input className="input" type="time" value={time} onChange={(e) => setTime(e.target.value)} />
          </label>
        )}
        {kind === 'interval' && (
          <label className="field">
            <span>{t('library.hours')}</span>
            <input className="input" type="number" min={1} max={168} value={hours} onChange={(e) => setHours(Number(e.target.value) || 1)} />
          </label>
        )}
        {error && <p className="inline-error" role="alert">{error}</p>}
        <div className="btn-row">
          <button type="button" className="btn btn-primary" disabled={busy || !input || !prompt.trim() || !cwd.trim()} onClick={save}>
            {t('common.save')}
          </button>
          <button type="button" className="btn" onClick={onClose}>
            {t('common.cancel')}
          </button>
        </div>
      </div>
    </Dialog>
  );
}

// ── new session ─────────────────────────────────────────────────────────────

/** "새로 만들기": start a new Claude Code / Codex session in a folder with a first message. */
export function NewSessionDialog({
  folders,
  onClose,
  onOpen,
  initialProvider = 'claude',
}: {
  folders: string[];
  onClose: () => void;
  /** Open the new session in a pane right away (when its id is known at once). */
  onOpen?: (ref: PaneRef) => void;
  /** Agent picked when the dialog opens (the tab bar's + menu names one). */
  initialProvider?: BoardProvider;
}) {
  const { t } = useT();
  const models = useModels();
  const [provider, setProvider] = useState<BoardProvider>(initialProvider);
  const [cwd, setCwd] = useState(folders[0] ?? '');
  // The board may still be loading when the dialog opens.
  useEffect(() => {
    if (!cwd && folders[0]) setCwd(folders[0]);
  }, [cwd, folders]);
  const [prompt, setPrompt] = useState('');
  const [model, setModel] = useState('');
  const [effort, setEffort] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [started, setStarted] = useState(false);
  const [useWorktree, setUseWorktree] = useState(false);
  const [branch, setBranch] = useState('');
  const [base, setBase] = useState('');
  const [repo, setRepo] = useState<WorktreeListing | null>(null);
  const [baseError, setBaseError] = useState('');
  const [created, setCreated] = useState<WorktreeCreated | null>(null);
  const [setupRunning, setSetupRunning] = useState(false);
  useEffect(() => {
    setRepo(null); setBase(''); setBaseError('');
    if (!useWorktree || !cwd || created) return;
    let live = true;
    api.getWorktrees(cwd).then(r => { if (live) setRepo(r); }, e => { if (live) setBaseError(errText(e)); });
    return () => { live = false; };
  }, [cwd, useWorktree, created]);
  // Nothing picked: the agent runs as it does today (Claude asks here, Codex on-request).
  const permCatalog = usePermissionModes();
  const [perm, setPerm] = useState<PermPicks>({});
  // A ready account profile (the best one by default); empty = the CLI's default login.
  const [pickedAccount, setAccount] = useState<string | null>(null);
  const readyList = useReadyAccounts(provider);
  const readyAccounts = readyList ?? [];
  const account = selectedAccount(readyAccounts, pickedAccount);
  // A branch name from the first words of the message until the user types one.
  const suggested = useMemo(() => slugBranch(prompt), [prompt]);
  const startLock = useRef(false);
  const start = async () => {
    if (startLock.current || busy || readyList === undefined || !prompt.trim() || (phoneMode() && !folders.includes(cwd)) || setupRunning || (useWorktree && !created && !repo)) return;
    startLock.current = true;
    setBusy(true);
    setError(null);
    try {
      let target = created?.path || cwd;
      if (useWorktree && !created) {
        const worktree = branch.trim() || suggested;
        const result = await api.createWorktree(cwd, worktree, base || 'HEAD');
        setCreated(result);
        setSetupRunning(Boolean(result.setup_job && !result.setup_job.done));
        // Keep the dialog open for copy results, command approval and output.
        target = result.path;
        if (result.setup.run.length || result.copied.length || result.skipped.length || result.setup.error) return;
      }
      const r = await api.newSession({
        provider, cwd: target || null, prompt,
        ...(model ? { model } : {}),
        ...(effort ? { effort } : {}),
        ...(Object.keys(perm).length > 0 ? { permission: perm } : {}),
        ...(account ? { account } : {}),
      });
      if (r.session_id && onOpen) {
        onOpen({ provider, id: r.session_id });
        onClose();
      } else setStarted(true);
    } catch (e) { setError(errText(e)); }
    finally { startLock.current = false; setBusy(false); }
  };
  return (
    <Dialog title={t('library.newSession')} onClose={onClose} wide>
      {started ? (
        <>
          <p>{t('library.started')}</p>
          <div className="btn-row">
            <button type="button" className="btn btn-primary" onClick={onClose}>
              {t('common.close')}
            </button>
          </div>
        </>
      ) : (
        <div className="form-stack">
          <ProviderField options={['claude', 'codex', 'antigravity'] as const} value={provider} onChange={(p) => { setProvider(p); setAccount(null); setModel(''); setEffort(''); setPerm({}); }} />
          {readyList === undefined && <p className="muted small">{t('common.loading')}</p>}
          {!phoneMode() && provider === 'claude' && readyList?.length === 0 && <p className="muted small">{t('profile.newSessionHint')}</p>}
          {!phoneMode() && <AccountField ready={readyAccounts} value={account} onChange={setAccount} />}
          {!created && <FolderField value={cwd} onChange={setCwd} folders={folders} label={t('library.folder')} />}
          <label className="field">
            <span>{t('library.firstMessage')}</span>
            <textarea
              className="input"
              rows={5}
              value={prompt}
              autoFocus
              placeholder={t('library.firstMessagePlaceholder')}
              onChange={(e) => setPrompt(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && (e.metaKey || e.ctrlKey) && prompt.trim() && !busy) start();
              }}
            />
          </label>
          <ModelFields models={models} provider={provider} model={model} effort={effort} onChange={(n) => { if (n.model !== undefined) setModel(n.model); if (n.effort !== undefined) setEffort(n.effort); }} />
          {permCatalog && permCatalog[provider].length > 0 && (
            <div className="field">
              <span>{t('perm.title')}</span>
              <div className="perm-bar perm-bar-form">
                <PermissionPicker
                  provider={provider}
                  axes={permCatalog[provider]}
                  picks={perm}
                  onPick={(axis, option) => setPerm((p) => withPick(p, axis, option))}
                />
              </div>
            </div>
          )}
          {!phoneMode() && !created && <label className="check-row">
            <input type="checkbox" checked={useWorktree} onChange={(e) => setUseWorktree(e.target.checked)} />
            <span>
              {t('library.worktree')}
              <span className="muted small"> — {t('library.worktreeHint')}</span>
            </span>
          </label>}
          {useWorktree && !created && (
            <label className="field">
              <span>{t('library.branch')}</span>
              <input className="input" value={branch} placeholder={suggested || 'feature/x'} onChange={(e) => setBranch(e.target.value)} />
            </label>
          )}
          {useWorktree && !created && <>
            <label className="field">
              <span>{t('worktrees.base')}</span>
              <select className="input" value={base} disabled={!repo || busy} onChange={e => setBase(e.target.value)}>
                <option value="">HEAD</option>
                {repo?.branches.map(b => <option key={b}>{b}</option>)}
              </select>
            </label>
            {baseError && <p role="alert" className="inline-error">{baseError}</p>}
          </>}
          {created && <WorktreeSetup cwd={created.path} created={created} onRunning={setSetupRunning} />}
          {error && <p className="inline-error" role="alert">{t('common.failed', { msg: WT_ERR[error] ? t(WT_ERR[error]) : error })}</p>}
          <div className="btn-row">
            <button type="button" className="btn btn-primary" disabled={busy || readyList === undefined || (phoneMode() && !folders.includes(cwd)) || setupRunning || !prompt.trim() || (useWorktree && !created && !repo)} onClick={start}>
              {t(useWorktree && !created && repo?.setup.sources.length ? 'worktrees.create' : 'library.start')}
            </button>
            <button type="button" className="btn" onClick={onClose}>
              {t('common.cancel')}
            </button>
          </div>
        </div>
      )}
    </Dialog>
  );
}

const WT_ERR: Record<string, TKey> = {
  bad_worktree_name: 'library.err.worktreeName',
  worktree_exists: 'library.err.worktreeExists',
  not_a_repo: 'library.err.notRepo',
};

/** `fix the login page` → `seeagents/fix-the-login-page` (empty when nothing usable). */
export function slugBranch(text: string): string {
  const words = text
    .toLowerCase()
    .replace(/[^a-z0-9\s-]/g, ' ')
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 5)
    .join('-')
    .slice(0, 40)
    .replace(/-+$/, '');
  return words ? `seeagents/${words}` : `seeagents/task-${Date.now().toString(36)}`;
}
