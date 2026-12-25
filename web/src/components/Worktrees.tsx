import { InlineError, LoadingMessage, Button, IconButton } from './common';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { GitBranch, RefreshCw, Trash2 } from 'lucide-react';
import { api, ApiError } from '../api';
import { useT, type TFn, type TKey } from '../i18n';
import { phoneMode } from '../lib/phone';
import type { BoardSession, PaneRef, WorktreeCreated, WorktreeEntry, WorktreeListing, WorktreeSetupJob } from '../types';
import { Dialog } from './ui';
import './Worktrees.css';

/** What goes wrong with a worktree, by the server's code. */
export const worktreeErrors: Record<string, TKey> = {
  not_a_repo: 'library.err.notRepo',
  bad_worktree_name: 'library.err.worktreeName',
  worktree_exists: 'library.err.worktreeExists',
  branch_exists: 'library.err.branchExists',
  bad_base: 'worktrees.badBase',
  worktree_unsafe: 'worktrees.unsafe',
  worktree_unknown_status: 'worktrees.unknown',
  setup_plan_changed: 'worktrees.planChanged',
  setup_running: 'worktrees.setupRunning',
};
const errorText = (e: unknown, t: TFn) => {
  if (e instanceof ApiError && e.message === 'worktree_unsafe' && onlySubmodules(e.details as LostWork | undefined)) return t('worktrees.submodulesUnsafe');
  const msg = e instanceof Error ? e.message : String(e);
  return worktreeErrors[msg] ? t(worktreeErrors[msg]) : msg;
};
const skipKeys: Record<string, TKey> = {
  unsafe_path: 'worktrees.skipUnsafe', pattern: 'worktrees.skipPattern', missing: 'worktrees.skipMissing',
  symlink: 'worktrees.skipSymlink', not_ignored: 'worktrees.skipTracked', exists: 'worktrees.skipExists',
  outside: 'worktrees.skipUnsafe', budget: 'worktrees.skipBudget', failed: 'worktrees.skipFailed',
  lfs_pointer: 'worktrees.skipLfs',
};
const normalizePath = (path: string) => path.replace(/\\/g, '/').replace(/\/+$/, '');

export function sessionsForWorktree(entry: WorktreeEntry, all: WorktreeEntry[], sessions: BoardSession[]) {
  const path = normalizePath(entry.path);
  return sessions.filter(s => {
    if (!s.cwd) return false;
    const cwd = normalizePath(s.cwd);
    const matches = (root: string) => cwd === root || cwd.startsWith(root + '/');
    return matches(path) && !all.some(other => {
      const root = normalizePath(other.path);
      return root.length > path.length && matches(root);
    });
  });
}

export function lastActivity(entry: WorktreeEntry, sessions: BoardSession[]) {
  return Math.max(entry.last_activity ?? 0, ...sessions.map(s => Date.parse(s.updated_at) || 0));
}
const isActive = (s: BoardSession) => s.writer === 'alive' || s.status === 'running' || s.status === 'needs';

export function cleanupCandidate(entry: WorktreeEntry, linked: BoardSession[], days: number, now = Date.now()) {
  const last = lastActivity(entry, linked);
  return !entry.main && entry.locked === null && entry.prunable === null
    && !linked.some(isActive)
    && (entry.merged || (last > 0 && last <= now - days * 86_400_000));
}

/** What a refused removal (`worktree_unsafe`) would have lost. */
interface LostWork { changed: number; unpushed: number; ignored?: string[]; submodules?: boolean }
/** Nothing was found to lose, but Git removes a worktree with submodules only by force. */
const onlySubmodules = (counts?: LostWork) => Boolean(counts?.submodules && !counts.changed && !counts.unpushed);
export function LostWorkNote({ counts }: { counts: LostWork }) {
  const { t } = useT();
  return <>
    {!onlySubmodules(counts) && <p>{t('worktrees.changed', { n: counts.changed })} · {t('worktrees.unpushed', { n: counts.unpushed })}</p>}
    {counts.submodules && <p>{t('worktrees.submodulesLost')}</p>}
    {Boolean(counts.ignored?.length) && <p className="wt-path">{t('worktrees.ignoredLost', { list: counts.ignored!.join(', ') })}</p>}
  </>;
}

/** Setup jobs started by hand, by worktree: leaving the form does not stop them. */
const startedJobs = new Map<string, WorktreeSetupJob>();

/** A worktree made or removed at `path`: an earlier one's setup result is not its own. */
export const forgetSetup = (path: string) => { startedJobs.delete(path); };

export function WorktreeSetup({ cwd, created, onRunning }: {
  cwd: string; created: WorktreeCreated; onRunning?: (running: boolean) => void;
}) {
  const { t } = useT();
  const [plan, setPlan] = useState(created.setup);
  const [job, setJob] = useState<WorktreeSetupJob | null>(startedJobs.get(created.path) ?? created.setup_job ?? null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const running = busy || Boolean(job && !job.done);
  useEffect(() => { onRunning?.(running); }, [running, onRunning]);
  useEffect(() => {
    if (!job || job.done) return;
    let live = true;
    const id = job.id;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      try {
        const next = await api.getWorktreeSetup(id);
        if (!live) return;
        setJob(next); setError('');
        if (startedJobs.has(created.path)) startedJobs.set(created.path, next);
        if (next.done) return;
      } catch (e) {
        if (!live) return;
        if (e instanceof ApiError && e.status === 404) {
          try {
            const listing = await api.getWorktrees(cwd);
            if (live) { setPlan(listing.setup); setError(t('worktrees.setupLost')); }
          } catch (refreshError) {
            if (live) setError(t('worktrees.setupLost') + ' ' + errorText(refreshError, t));
          }
          startedJobs.delete(created.path);
          if (live) setJob(null);
          return;
        }
        setError(errorText(e, t));
      }
      timer = setTimeout(poll, 900);
    };
    timer = setTimeout(poll, 900);
    return () => { live = false; clearTimeout(timer); };
  }, [job?.id, job?.done, cwd, t]);
  const start = async () => {
    setBusy(true); setError('');
    try {
      const started = await api.runWorktreeSetup(cwd, created.path, true, plan.run);
      startedJobs.set(created.path, started);
      setJob(started);
    }
    catch (e) { setError(errorText(e, t)); }
    finally { setBusy(false); }
  };
  return <section className="wt-setup">
    <strong>{t('worktrees.created', { branch: created.branch })}</strong>
    <small className="muted wt-path">{created.path}</small>
    {created.folder_missing && <p role="status">{t('worktrees.folderMissing', { folder: created.folder_missing })}</p>}
    {created.copied.length > 0 && <p>{t('worktrees.copied')}: {created.copied.join(', ')}</p>}
    {created.skipped.length > 0 && <ul className="wt-skipped">{created.skipped.map(s => <li key={s.reason + ':' + s.path}>{s.path} — {skipKeys[s.reason] ? t(skipKeys[s.reason]) : s.reason}</li>)}</ul>}
    {plan.error && <InlineError>{plan.error}</InlineError>}
    {plan.run.length > 0 && <>
      <p>{t('worktrees.setupReview')}</p>
      <pre className="wt-output">{plan.run.join('\n')}</pre>
      {!job && <Button disabled={busy} onClick={start}>{t('worktrees.approveRun')}</Button>}
    </>}
    {job && <>
      <p role="status">{t(!job.done ? 'worktrees.setupRunning' : job.ok ? 'worktrees.setupDone' : 'worktrees.setupFailed')}</p>
      <pre className="wt-output" aria-label={t('worktrees.output')}>{job.output || '…'}</pre>
    </>}
    {error && <InlineError>{error}</InlineError>}
  </section>;
}

export function WorktreeRows({ listing, sessions, readOnly, days, selected, onSelect, onRemove, onOpen, busy }: {
  listing: WorktreeListing; sessions: BoardSession[]; readOnly: boolean; days: number;
  selected: Set<string>; onSelect: (path: string) => void; onRemove: (entry: WorktreeEntry, trigger: HTMLButtonElement) => void;
  onOpen: (ref: PaneRef) => void; busy: boolean;
}) {
  const { t, lang } = useT();
  const missing = '—';
  return <ul className="wt-list">
    {listing.worktrees.map(entry => {
      const linked = sessionsForWorktree(entry, listing.worktrees, sessions);
      const last = lastActivity(entry, linked);
      const candidate = cleanupCandidate(entry, linked, days);
      const active = linked.some(isActive);
      return <li className="wt-row" key={entry.path}>
        <div className="wt-row-head">
          {!readOnly && candidate && <label className="wt-select"><input type="checkbox" aria-label={t('worktrees.select', { branch: entry.branch ?? entry.path })} checked={selected.has(entry.path)} disabled={busy} onChange={() => onSelect(entry.path)} /></label>}
          <GitBranch size={15} aria-hidden="true" />
          <strong>{entry.branch ?? entry.head.slice(0, 8) ?? missing}</strong>
          {entry.main && <span className="muted">{t('worktrees.main')}</span>}
          {!readOnly && !entry.main && !entry.prunable && entry.locked === null && <IconButton className="wt-remove" label={`${t('worktrees.remove')} · ${entry.branch ?? entry.path}`} title={t('worktrees.remove')} disabled={busy || active} onClick={event => onRemove(entry, event.currentTarget)}><Trash2 size={15} /></IconButton>}
        </div>
        <small className="muted wt-path">{entry.path}</small>
        <div className="wt-meta">
          <span title={t('worktrees.ahead')}>↑ {entry.ahead ?? missing}</span>
          <span title={t('worktrees.behind')}>↓ {entry.behind ?? missing}</span>
          <span>{t('worktrees.changed', { n: entry.changed ?? missing })}</span>
          {!entry.main && <span>{t('worktrees.unpushed', { n: entry.unpushed ?? missing })}</span>}
        </div>
        <small className="muted">{t('worktrees.activity')}: {last ? new Date(last).toLocaleString(lang) : missing}</small>
        <div className="wt-meta">
          {entry.merged && <span>{t('worktrees.merged')}</span>}
          {entry.locked !== null && <span>{t('worktrees.locked')}</span>}
          {entry.prunable !== null && <span>{t('worktrees.missing')}</span>}
          {active && <span>{t('worktrees.active')}</span>}
        </div>
        <div className="wt-linked">
          <small className="muted">{t('worktrees.sessions', { n: linked.length })}</small>
          {linked.map(s => <button type="button" className="wt-session" key={s.provider + ':' + s.id} onClick={() => onOpen({ provider: s.provider, id: s.id })}>{s.title || t('sidebar.untitled')}</button>)}
        </div>
      </li>;
    })}
  </ul>;
}

export function WorktreesDialog({ cwd, sessions, onOpen, onClose }: {
  cwd: string; sessions: BoardSession[]; onOpen: (ref: PaneRef) => void; onClose: () => void;
}) {
  const { t } = useT();
  const readOnly = phoneMode();
  const [listing, setListing] = useState<WorktreeListing | null>(null);
  const rootRef = useRef(cwd);
  const latestSessions = useRef(sessions);
  useLayoutEffect(() => { latestSessions.current = sessions; }, [sessions]);
  const [base, setBase] = useState('');
  const [name, setName] = useState('');
  const [days, setDays] = useState(30);
  const [selected, setSelected] = useState(new Set<string>());
  const [busy, setBusy] = useState(false);
  // A large checkout can take minutes: say that it is still being worked on.
  const [slow, setSlow] = useState(false);
  useEffect(() => {
    if (!busy) return;
    const timer = setTimeout(() => setSlow(true), 3000);
    return () => { clearTimeout(timer); setSlow(false); };
  }, [busy]);
  const [setupRunning, setSetupRunning] = useState(false);
  const [error, setError] = useState('');
  const [notice, setNotice] = useState('');
  const [created, setCreated] = useState<WorktreeCreated | null>(null);
  const setupRef = useRef<HTMLDivElement>(null);
  useEffect(() => { if (created) setupRef.current?.scrollIntoView({ block: 'nearest' }); }, [created]);
  const [confirm, setConfirm] = useState<{ paths: string[]; force: boolean; prune?: boolean; batch?: boolean; counts?: LostWork } | null>(null);
  const confirmationRef = useRef<HTMLElement>(null);
  const removalTrigger = useRef<HTMLButtonElement | null>(null);
  const cancelRemoval = useRef<HTMLButtonElement>(null);
  const askRemoval = (trigger: HTMLButtonElement, next: NonNullable<typeof confirm>) => {
    removalTrigger.current = trigger;
    setConfirm(next);
  };
  useEffect(() => {
    if (confirm) {
      cancelRemoval.current?.focus({ preventScroll: true });
      confirmationRef.current?.scrollIntoView({ block: 'nearest' });
    }
  }, [confirm]);
  const refresh = async (requested = base) => {
    const l = await api.getWorktrees(readOnly ? cwd : rootRef.current, requested || undefined);
    rootRef.current = l.root;
    setListing(l);
    setSelected(new Set());
  };
  useEffect(() => {
    let live = true;
    setListing(null); setError('');
    api.getWorktrees(readOnly ? cwd : rootRef.current, base || undefined).then(l => { if (live) { rootRef.current = l.root; setListing(l); setSelected(new Set()); } }, e => { if (live) setError(errorText(e, t)); });
    return () => { live = false; };
  }, [cwd, base]);
  const action = async (fn: () => Promise<void>) => {
    setBusy(true); setError(''); setNotice('');
    try { await fn(); } catch (e) { setError(errorText(e, t)); }
    finally { setBusy(false); }
  };
  const create = () => action(async () => {
    const result = await api.createWorktree(rootRef.current, name.trim(), base || listing?.base || 'HEAD');
    forgetSetup(result.path);
    setCreated(result); setName('');
    await refresh();
  });
  const remove = () => {
    if (!confirm || !listing) return;
    const request = confirm;
    setConfirm(null);
    void action(async () => {
      if (request.prune) {
        const r = await api.pruneWorktrees(listing.root);
        setNotice(t('worktrees.pruned', { n: r.pruned.length }));
      } else {
        const failures: string[] = [];
        let removed = 0;
        for (const path of request.paths) {
          try {
            const entry = listing.worktrees.find(e => e.path === path);
            if (!entry) continue;
            const board = await api.getBoard();
            if (sessionsForWorktree(entry, listing.worktrees, [...latestSessions.current, ...Object.values(board.groups).flat()]).some(isActive)) {
              failures.push(path + ': ' + t('worktrees.active'));
              continue;
            }
            await api.removeWorktree(listing.root, path, request.force, false);
            forgetSetup(path);
            setCreated(shown => (shown?.path === path ? null : shown));
            removed += 1;
          }
          catch (e) {
            if (e instanceof ApiError && e.message === 'worktree_unsafe' && !request.batch && request.paths.length === 1 && !request.force) {
              setConfirm({ paths: [path], force: true, counts: e.details as LostWork | undefined });
            } else failures.push(path + ': ' + errorText(e, t));
          }
        }
        if (removed) setNotice(t('worktrees.removed', { n: removed }));
        if (failures.length) setError(failures.join('\n'));
      }
      await refresh();
    });
  };
  const candidates = listing?.worktrees.filter(e => cleanupCandidate(e, sessionsForWorktree(e, listing.worktrees, sessions), days) && selected.has(e.path)) ?? [];
  return <Dialog title={t('worktrees.title')} onClose={onClose} wide>
    <div className="wt-manager">
      {!listing && !error && <LoadingMessage />}
      {listing && <>
        <p className="muted wt-path">{listing.root}</p>
        <div className="wt-toolbar">
          <label className="field grow"><span>{t('worktrees.base')}</span>
            <select className="input" value={base || listing.base || ''} disabled={busy || setupRunning} onChange={e => { setConfirm(null); setBase(e.target.value); }}>
              {[...new Set([...(listing.base ? [listing.base] : []), ...listing.branches, 'HEAD'])].map(b => <option key={b}>{b}</option>)}
            </select>
          </label>
          <button className="icon-btn" aria-label={t('worktrees.refresh')} title={t('worktrees.refresh')} disabled={busy} onClick={() => void action(() => refresh())}><RefreshCw size={16} /></button>
        </div>
        {!readOnly && <>
          <div className="wt-toolbar">
            <label className="field grow"><span>{t('library.branch')}</span><input className="input" value={name} placeholder="feature/x" onChange={e => setName(e.target.value)} /></label>
            <Button variant="primary" disabled={busy || setupRunning || !name.trim()} onClick={create}>{t('worktrees.create')}</Button>
          </div>
          <div className="wt-toolbar">
            <label className="field grow"><span>{t('worktrees.cleanupDays')}</span><input className="input" type="number" min={1} max={3650} value={days} onChange={e => { setDays(Math.min(3650, Math.max(1, Number(e.target.value) || 1))); setSelected(new Set()); }} /></label>
            <Button disabled={busy || setupRunning || !candidates.length} onClick={event => askRemoval(event.currentTarget, { paths: candidates.map(e => e.path), force: false, batch: true })}>{t('worktrees.cleanup', { n: candidates.length })}</Button>
            <Button disabled={busy || setupRunning} onClick={event => askRemoval(event.currentTarget, { paths: [], force: false, prune: true })}>{t('worktrees.prune')}</Button>
          </div>
          <small className="muted">{t('worktrees.cleanupHint')}</small>
        </>}
        <WorktreeRows listing={listing} sessions={sessions} readOnly={readOnly} days={days} selected={selected} onSelect={path => setSelected(prev => { const next = new Set(prev); if (next.has(path)) next.delete(path); else next.add(path); return next; })} onRemove={(e, trigger) => askRemoval(trigger, { paths: [e.path], force: false })} onOpen={ref => { onOpen(ref); onClose(); }} busy={busy || setupRunning} />
      </>}
      {created && !readOnly && <div ref={setupRef}><WorktreeSetup key={created.path} cwd={created.path} created={created} onRunning={setSetupRunning} /></div>}
      {confirm && !readOnly && <section className="wt-confirm" role="alert" ref={confirmationRef}>
        <strong>{t(confirm.prune ? 'worktrees.pruneConfirm' : confirm.force ? (onlySubmodules(confirm.counts) ? 'worktrees.submodulesConfirm' : 'worktrees.forceConfirm') : 'worktrees.removeConfirm', { n: confirm.paths.length })}</strong>
        {confirm.counts && <LostWorkNote counts={confirm.counts} />}
        {confirm.paths.map(path => <small className="wt-path" key={path}>{path}</small>)}
        <div className="btn-row"><Button variant="danger" disabled={busy} onClick={remove}>{t(confirm.force ? 'worktrees.force' : confirm.prune ? 'worktrees.prune' : 'worktrees.remove')}</Button><Button ref={cancelRemoval} onClick={() => { setConfirm(null); removalTrigger.current?.focus(); }}>{t('common.cancel')}</Button></div>
      </section>}
      {slow && <p role="status">{t('worktrees.slow')}</p>}
      {notice && <p role="status">{notice}</p>}
      {error && <InlineError className="wt-path">{t('common.failed', { msg: error })}</InlineError>}
      {!listing && error && <Button onClick={() => void action(() => refresh())}>{t('common.retry')}</Button>}
    </div>
  </Dialog>;
}
