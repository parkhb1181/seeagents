import { SegmentButton, SegmentedControl, IconButton, InlineError, Button } from './common';
import { useEffect, useRef, useState } from 'react';
import { Pencil, Play, Plus, Trash2 } from 'lucide-react';
import { api } from '../api';
import { CONTINUE, SCHEDULES_CHANGED, scheduleError, scheduleInput } from '../lib/schedule';
import { useT } from '../i18n';
import type { BoardProvider, Schedule, ScheduleWhen } from '../types';
import { Dialog, ProviderMark, Skeleton, StateCard, Switch, ConfirmDialog } from './ui';
import { errText, useDateFmt } from './libraryFormat';
import { ErrorMessage } from './ErrorMessage';
import { folderName } from '../lib/terminals';
import { FolderField, ModelFields, ProviderField } from './SessionFields';
import { useModelCatalog } from './useModelCatalog';
import { useSettings } from '../state/app';

const DAY_KEYS = [
  'library.day.mon',
  'library.day.tue',
  'library.day.wed',
  'library.day.thu',
  'library.day.fri',
  'library.day.sat',
  'library.day.sun',
] as const;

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

function pastOnce(when: ScheduleWhen) {
  return when.kind === 'once' && !(Date.parse(when.at) > Date.now());
}

export function ScheduledView({ folders }: { folders: string[] }) {
  const { t } = useT();
  const fmt = useDateFmt();
  const [list, setList] = useState<Schedule[] | null>(null);
  // Caught errors, shown through ErrorMessage (localized, raw detail in the tooltip).
  const [error, setError] = useState<unknown>(null);
  const [editing, setEditing] = useState<Schedule | 'new' | null>(null);
  const [deleting, setDeleting] = useState<Schedule | null>(null);
  const [listError, setListError] = useState<unknown>(null);
  const [lost, setLost] = useState<string | null>(null);
  const pending = useRef(new Set<string>());
  const [running, setRunning] = useState(new Set<string>());
  // A list asked for before a change must not undo it on screen.
  const asked = useRef(0);
  const load = () => {
    api.lostSchedules().then(r => setLost(r.lost), () => {});
    const seq = ++asked.current;
    return api.getSchedules().then(
      rows => { if (seq === asked.current) { setList(rows); setListError(null); } },
      (e: unknown) => { if (seq === asked.current) setListError(e ?? new Error('error')); },
    );
  };
  const changed = () => { asked.current++; window.dispatchEvent(new Event(SCHEDULES_CHANGED)); };
  useEffect(() => {
    load();
    const id = setInterval(load, 30_000);
    return () => clearInterval(id);
  }, []);
  const replace = (s: Schedule) => setList((l) => (l ?? []).map((x) => (x.id === s.id ? s : x)));
  const act = (p: Promise<Schedule>) => p.then(s => { changed(); replace(s); setError(null); }, (e: unknown) => setError(e ?? new Error('error')));
  const toggle = (s: Schedule, on: boolean) => {
    if (on && pastOnce(s.when)) {
      setEditing({ ...s, enabled: true });
      return;
    }
    void act(api.setScheduleEnabled(s.id, on));
  };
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
        <Button type="button" variant="primary" onClick={() => setEditing('new')}>
          <Plus size={14} aria-hidden="true" /> {t('library.newSchedule')}
        </Button>
      </div>
      {error != null && <InlineError><ErrorMessage error={error} wrap="common.failed" /></InlineError>}
      {listError != null && <InlineError><ErrorMessage error={listError} wrap="common.failed" /></InlineError>}
      {lost && <InlineError>{lost}</InlineError>}
      {!list && listError == null && <Skeleton lines={4} />}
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
                <Switch checked={s.enabled} label={`${t('library.enabled')} · ${s.name}`} onChange={(on) => toggle(s, on)} />
                <IconButton label={`${t('library.runNow')} · ${s.name}`} title={t('library.runNow')} disabled={running.has(s.id) || !!s.claimed_at} onClick={() => void run(s.id)}>
                  <Play size={14} aria-hidden="true" />
                </IconButton>
                {running.has(s.id) && <small role="status">{t('library.starting')}</small>}
                <IconButton label={`${t('library.edit')} · ${s.name}`} title={t('library.edit')} onClick={() => setEditing(s)}>
                  <Pencil size={14} aria-hidden="true" />
                </IconButton>
                <IconButton label={`${t('library.delete')} · ${s.name}`} title={t('library.delete')} onClick={() => setDeleting(s)}>
                  <Trash2 size={14} aria-hidden="true" />
                </IconButton>
              </span>
              <span className="muted small">
                {folderName(s.cwd)} · {s.claimed_at ? <span role="status">{t('library.awaitingDelivery')}</span>
                  : s.next_run ? t('library.nextRun', { at: fmt.format(new Date(s.next_run)) }) : t('library.noNextRun')}
                {s.last_run && ` · ${t('library.lastRun', { at: fmt.format(new Date(s.last_run)) })}`}
              </span>
              <span className="library-snippet">{s.prompt}</span>
              {s.last_error && <InlineError as="span" className="small" announce={false}>{scheduleError(t, s.last_error)}</InlineError>}
            </li>
          ))}
        </ul>
      )}
      {editing && (
        <ScheduleForm
          initial={editing === 'new' ? null : editing}
          folders={folders}
          onClose={() => setEditing(null)}
          onSaved={(open) => {
            setError(null);
            // Closed while saving: another form may be open by now.
            if (open) setEditing(null);
            changed();
            load();
          }}
        />
      )}
      {deleting && (
        <ConfirmDialog title={t('library.deleteTitle')} onClose={() => setDeleting(null)}
          confirmLabel={t('library.delete')}
          onConfirm={() => api.deleteSchedule(deleting.id).then(
            () => { setDeleting(null); setError(null); changed(); load(); },
            (e: unknown) => setError(e ?? new Error('error')),
          )}>
          <p>{t('library.deleteBody', { name: deleting.name })}</p>
        </ConfirmDialog>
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

/** The field shows minutes only: an untouched time keeps its seconds, so it is not a new time. */
export function onceAt(field: string, saved: ScheduleWhen | undefined): string {
  return saved?.kind === 'once' && toLocalInput(saved.at) === field ? saved.at : field;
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
  /** `open`: whether this form is still the one on screen. */
  onSaved: (open: boolean) => void;
}) {
  const { t } = useT();
  const open = useRef(false);
  useEffect(() => { open.current = true; return () => { open.current = false; }; }, []);
  const models = useModelCatalog('mount');
  const { settings } = useSettings();
  // Agents turned off in Settings are not offered (their sessions are not on the board);
  // an existing schedule keeps its own.
  const providers = initial?.resume ? [initial.provider]
    : (['claude', 'codex', 'antigravity'] as const).filter(p => settings.providers[p] || p === initial?.provider);
  const [name, setName] = useState(initial?.name ?? '');
  const [provider, setProvider] = useState<BoardProvider>(initial?.provider ?? providers[0] ?? 'claude');
  const [cwd, setCwd] = useState(initial?.cwd ?? folders[0] ?? '');
  const [prompt, setPrompt] = useState(initial?.prompt ?? '');
  const [model, setModel] = useState(initial?.model ?? '');
  const [effort, setEffort] = useState(initial?.effort ?? '');
  // Only a continuation from the limit banner has one.
  const [fast, setFast] = useState(initial?.fast ?? undefined);
  // An empty one there is the default, chosen for its session.
  const chosen = (value: string | undefined, saved: string | null | undefined) => value || (saved === '' ? '' : null);
  const w = initial?.when;
  const [kind, setKind] = useState<ScheduleWhen['kind']>(w?.kind ?? 'daily');
  // The server takes what a limit continuation leaves open from its session.
  const asSession = initial?.resume && kind === 'once' && prompt.trim() === CONTINUE
    && (chosen(model, initial.model) === null || chosen(effort, initial.effort) === null);
  const [time, setTime] = useState(w && 'time' in w ? w.time : '09:00');
  const [days, setDays] = useState<number[]>(w?.kind === 'weekly' ? w.days : [0, 1, 2, 3, 4]);
  const [hours, setHours] = useState(w?.kind === 'interval' ? w.hours : 6);
  const [at, setAt] = useState(w?.kind === 'once' ? toLocalInput(w.at) : toLocalInput(new Date(Date.now() + 3600_000).toISOString()));
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const when = (): ScheduleWhen => {
    switch (kind) {
      case 'once':
        return { kind, at: onceAt(at, w) };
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
    model: chosen(model, initial?.model),
    effort: chosen(effort, initial?.effort),
    ...(fast === undefined ? {} : { fast }),
    when: when(),
    enabled: true,
  }, initial);
  const expired = input !== null && pastOnce(input.when);
  const save = () => {
    if (!input) return;
    if (pastOnce(input.when)) {
      setError(t('library.err.future'));
      return;
    }
    setBusy(true);
    const rescheduled = initial?.when.kind === 'once' && input.when.kind === 'once'
      && Date.parse(initial.when.at) !== Date.parse(input.when.at)
      && (initial.last_run || initial.last_error)
      // Its work goes on elsewhere: it stays off, as switching it on is refused.
      && initial.last_error !== 'already_continued';
    const payload = rescheduled ? { ...input, enabled: true } : input;
    (initial ? api.updateSchedule(initial.id, payload) : api.createSchedule(payload)).then(() => onSaved(open.current), (e) => {
      setError(errText(e) === 'past_time' ? t('library.err.future') : scheduleError(t, e));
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
        <ProviderField options={providers} value={provider} onChange={(p) => { if (p !== provider) { setProvider(p); setModel(''); setEffort(''); setFast(undefined); } }} />
        {initial?.resume ? <div className="field"><span>{t('library.folder')}</span><span className="muted">{cwd}</span></div>
          : <FolderField value={cwd} onChange={setCwd} folders={folders} label={t('library.folder')} />}
        <label className="field">
          <span>{t('library.prompt')}</span>
          <textarea className="input" rows={4} value={prompt} onChange={(e) => setPrompt(e.target.value)} />
        </label>
        <ModelFields models={models} provider={provider} model={model} effort={effort} fast={fast} onChange={(n) => { if (n.model !== undefined) setModel(n.model); if (n.effort !== undefined) setEffort(n.effort); if (n.fast !== undefined && fast !== undefined) setFast(n.fast); }} />
        {asSession && <p className="muted small">{t('library.asSession')}</p>}
        <SegmentedControl label={t('library.repeat')} value={kind} onChange={setKind}
          options={(['once', 'daily', 'weekly', 'interval'] as const).map(k => ({ value: k, label: t(`library.kindOf.${k}`) }))} />
        {kind === 'once' && (
          <label className="field">
            <span>{t('library.at')}</span>
            <input className="input" type="datetime-local" required aria-invalid={!input || expired} value={at} onChange={(e) => { setAt(e.target.value); setError(null); }} />
            {!input && <InlineError as="span">{t('library.err.time')}</InlineError>}
            {expired && <InlineError as="span">{t('library.err.future')}</InlineError>}
          </label>
        )}
        {kind === 'weekly' && (
          <fieldset className="field segmented">
            <legend>{t('library.days')}</legend>
            {[0, 1, 2, 3, 4, 5, 6].map((d) => (
              <SegmentButton
                key={d}
                selected={days.includes(d)}
                onClick={() => setDays((x) => (x.includes(d) ? x.filter((y) => y !== d) : [...x, d]))}
              >
                {t(DAY_KEYS[d])}
              </SegmentButton>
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
        {error && !expired && <InlineError>{error}</InlineError>}
        <div className="btn-row">
          <Button type="button" variant="primary" disabled={busy || !input || expired || !prompt.trim() || !cwd.trim()} onClick={save}>
            {t('common.save')}
          </Button>
          <Button type="button" onClick={onClose}>
            {t('common.cancel')}
          </Button>
        </div>
      </div>
    </Dialog>
  );
}
