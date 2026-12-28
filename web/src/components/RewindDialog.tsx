import { InlineError, LoadingMessage, IconButton, Button } from './common';
import { matchingCheckpoint, type CheckpointListing, type CheckpointPreview, type RewindResult, type RewindTarget } from '../lib/checkpoints';
import { useEffect, useRef, useState } from 'react';
import { History } from 'lucide-react';
import { api } from '../api';
import { errorText } from '../lib/apiError';
import { useT } from '../i18n';
import { allSessions, sessionKey } from '../lib/status';
import { useBoard, useSessionMeta } from '../state/app';
import type { BoardSession } from '../types';
import { startChoice } from './ModelCard';
import { Dialog } from './ui';

export function RewindAction({ onClick, disabled }: { onClick: () => void; disabled?: boolean }) {
  const { t } = useT();
  return <IconButton className="icon-sm" disabled={disabled}
    label={t('rewind.here')} title={t('rewind.hereHint')} onClick={onClick}><History size={14} aria-hidden="true" /></IconButton>;
}

/** A file restore this session can undo: the state saved before a rewind. */
export function hasUndo(listing: CheckpointListing | undefined): boolean {
  return Boolean(listing?.checkpoints.some((c) => c.kind === 'rewind'));
}

/**
 * Whether the session has a file restore to undo. Asked again when the session,
 * its folder or `revision` changes (bump it after the rewind dialog closes).
 */
export function useUndoAvailable(session: Pick<BoardSession, 'provider' | 'id' | 'cwd'>, enabled: boolean, revision: number): boolean {
  const [available, setAvailable] = useState(false);
  const { provider, id, cwd } = session;
  useEffect(() => {
    if (!enabled) { setAvailable(false); return; }
    let canceled = false;
    api.getCheckpoints(provider, id, cwd).then(
      (list) => { if (!canceled) setAvailable(hasUndo(list)); },
      () => { if (!canceled) setAvailable(false); },
    );
    return () => { canceled = true; };
  }, [provider, id, cwd, enabled, revision]);
  return available;
}

/** Windows writes one folder as `C:\\Repo`, `c:/repo` and `\\\\?\\C:\\Repo`. */
function folderKey(path: string): string {
  const plain = path.replace(/^\\\\\?\\UNC\\/i, '\\\\').replace(/^\\\\\?\\(?=[a-z]:)/i, '').replace(/[\\/]+$/, '');
  return /^([a-z]:|\\\\|\/\/)/i.test(plain) ? plain.replace(/\\/g, '/').toLowerCase() : plain;
}

/** One folder is the other or holds it, so restoring files reaches both. A worktree inside
 * a repository has files of its own. */
function sameFiles(a: string | null, b: string | null): boolean {
  if (!a || !b) return false;
  const [short, long] = [a, b].map(folderKey).sort((x, y) => x.length - y.length);
  const rest = long.slice(short.length);
  return long.startsWith(short) && (!rest || /^[\\/]/.test(rest)) && !/[\\/]\.?worktrees[\\/]/.test(rest);
}

/** The other sessions at work on the files this one would restore. */
export function workingBeside(sessions: BoardSession[], session: BoardSession): BoardSession[] {
  return sessions.filter(s => sessionKey(s) !== sessionKey(session)
    && (s.status === 'running' || s.status === 'needs') && sameFiles(s.cwd, session.cwd));
}

export function RewindPreview({ preview }: { preview: CheckpointPreview }) {
  const { t } = useT();
  return <div className="rewind-preview">
    <p>{t('rewind.fileCount', { n: preview.total })}</p>
    {preview.files.length > 0 && <ul className="rewind-files">
      {preview.files.map((f) => <li key={f.path}><span>{t(`rewind.${f.change}`)}</span><code>{f.path}</code></li>)}
    </ul>}
    {preview.total > preview.files.length && <p className="muted small">{t('rewind.more', { n: preview.total - preview.files.length })}</p>}
  </div>;
}

export function RewindDialog({ session, target, messages, onClose, onBranch }: {
  session: BoardSession;
  target: RewindTarget | null;
  messages: RewindTarget[];
  onClose: () => void;
  onBranch: (id: string) => void;
}) {
  const { t, lang } = useT();
  const { meta, update } = useSessionMeta();
  const beside = workingBeside(allSessions(useBoard().data), session);
  const chosen = meta[sessionKey(session)] ?? {};
  // An empty one was chosen too: the default.
  const choice = { model: chosen.model ?? session.model ?? undefined, effort: chosen.effort ?? session.effort ?? undefined, fast: chosen.fast };
  const [listing, setListing] = useState<CheckpointListing>();
  const [selected, setSelected] = useState<number>();
  const [files, setFiles] = useState(false);
  const [conversation, setConversation] = useState(false);
  const [prompt, setPrompt] = useState(target?.after || target?.editOnly ? '' : target?.text ?? '');
  const [preview, setPreview] = useState<CheckpointPreview>();
  const [error, setError] = useState('');
  // The files changed after the preview: it is read again, and shown before anything is restored.
  const [stale, setStale] = useState(0);
  const [pending, setPending] = useState(false);
  const [result, setResult] = useState<RewindResult>();

  const messagesRef = useRef(messages);
  messagesRef.current = messages;
  useEffect(() => {
    let canceled = false;
    api.getCheckpoints(session.provider, session.id, session.cwd).then((list) => {
      if (canceled) return;
      setListing(list);
      const cp = target?.after ? undefined : target ? matchingCheckpoint(list.checkpoints, target, messagesRef.current) : list.checkpoints.filter((c) => c.kind === 'rewind').at(-1);
      setSelected(cp?.n);
      setFiles(Boolean(cp));
      setConversation(Boolean(target && !cp && list.conversation));
    }, (e: Error) => { if (!canceled) setError(errorText(t, e)); });
    return () => { canceled = true; };
  }, [session.provider, session.id, session.cwd, target]);

  useEffect(() => {
    setPreview(undefined);
    if (!files || selected === undefined) return;
    let canceled = false;
    setError('');
    api.previewCheckpoint(session.provider, session.id, selected, session.cwd).then(
      (data) => { if (!canceled) setPreview(data); },
      (e: Error) => { if (!canceled) setError(errorText(t, e)); },
    );
    return () => { canceled = true; };
  }, [session.provider, session.id, session.cwd, files, selected, stale]);

  const cp = listing?.checkpoints.find((c) => c.n === selected);
  const busy = session.status === 'running' || session.status === 'needs';
  const canConfirm = !pending && !busy && (files || conversation) &&
    (!files || Boolean(preview && cp)) && (!conversation || Boolean(target && prompt.trim()));
  const confirm = async () => {
    if (!canConfirm) return;
    setPending(true);
    setError('');
    try {
      const res = await api.rewindSession(session.provider, session.id, {
        cwd: session.cwd,
        ...(!target?.after && files && preview ? { checkpoint: selected, expected_tree: preview.tree } : {}),
        ...(conversation && target ? { conversation: { offset: target.offset, prompt, ...(target.after ? { after: true } : {}), ...choice } } : {}),
      });
      // The branch goes on with what it was started with.
      const kept = startChoice(choice);
      if (res.session_id && kept) update(sessionKey({ provider: session.provider, id: res.session_id }), kept);
      if (target?.after && res.session_id && !res.error) onBranch(res.session_id);
      else setResult(res);
    } catch (e) {
      const message = e instanceof Error ? e.message : String(e);
      if (message === 'preview_changed') setStale(n => n + 1);
      else setError(target?.after && message.includes('conversation_unsupported') ? t('chapter.forkUnsupported') : errorText(t, e));
    }
    finally { setPending(false); }
  };
  const date = (ms: number) => new Date(ms).toLocaleString(lang);
  const undos = listing?.checkpoints.filter((c) => c.kind === 'rewind') ?? [];
  const removalCount = files && preview ? preview.files.filter(file => file.change === 'remove').length : 0;
  let confirmLabel = t('rewind.confirm');
  if (files && conversation) confirmLabel = t('rewind.applyBoth');
  else if (conversation) confirmLabel = t('rewind.sendBranch');
  else if (files) confirmLabel = preview ? t('rewind.applyFileCount', { n: preview.total }) : t('rewind.applyFiles');
  return <Dialog title={t(target?.after ? 'chapter.fork' : target ? 'rewind.here' : 'rewind.undo')} onClose={() => { if (!pending) onClose(); }} wide>
    {result ? <>
      {result.restored && <p role="status">{t('rewind.completed', { written: result.restored.written, removed: result.restored.removed, n: result.restored.undo })}</p>}
      {result.restored?.failed.map((f, i) => <InlineError announce={false} key={i}>{f}</InlineError>)}
      {result.error && <InlineError>{t('rewind.failed')}: {errorText(t, result.error)}</InlineError>}
      <div className="dialog-actions">
        <Button onClick={onClose}>{t('common.close')}</Button>
        {result.session_id && <Button variant="primary" onClick={() => onBranch(result.session_id!)}>{t('rewind.openBranch')}</Button>}
      </div>
    </> : <>
      {target && <p className="rewind-prompt muted">{target.text}</p>}
      {!listing && !error && <LoadingMessage />}
      {listing && <>
        {!target && undos.length > 0 && <label className="rewind-choice">{t('rewind.savedState')}
          <select value={selected} disabled={pending} onChange={(e) => { setSelected(Number(e.target.value)); setPreview(undefined); }}>
            {undos.map((c) => <option value={c.n} key={c.n}>#{c.n} · {date(c.at)}</option>)}
          </select></label>}
        {!target?.after && <>
          <label className="rewind-choice"><input type="checkbox" checked={files} disabled={!cp || pending} onChange={(e) => { setFiles(e.target.checked); setPreview(undefined); }} />{t('rewind.files')}</label>
          {!cp && <p className="muted small">{t(!target ? 'rewind.noUndo' : listing.repo ? 'rewind.noCheckpoint' : 'rewind.noRepo')}</p>}
          {listing.repo && listing.unavailable && <p className="muted small">{t('rewind.notSaved', { reason: errorText(t, listing.unavailable) })}</p>}
          {cp && <p className="muted small">#{cp.n} · {date(cp.at)}</p>}
          {files && <>
            <p className="muted small">{t('rewind.fileWarning')}</p>
            {beside.length > 0 && <p className="small" role="note">{t('rewind.beside', { names: beside.map(s => s.title || t('sidebar.untitled')).join(', ') })}</p>}
            {stale > 0 && !error && !pending && <InlineError>{t('rewind.err.changed')}</InlineError>}
            {preview ? <RewindPreview preview={preview} /> : !error && <LoadingMessage />}
          </>}
        </>}
        {target && <>
          {!target.after && <label className="rewind-choice"><input type="checkbox" checked={conversation} disabled={!listing.conversation || pending} onChange={(e) => setConversation(e.target.checked)} />{t('rewind.conversation')}</label>}
          {!listing.conversation && <p className="muted small">{t('rewind.unsupported')}</p>}
          {conversation && <>
            <p className="muted small">{t(target.after ? 'chapter.forkHint' : 'rewind.branchWarning')}</p>
            <label className="rewind-choice">{t('rewind.prompt')}<textarea value={prompt} onChange={(e) => setPrompt(e.target.value)} rows={4} disabled={pending} /></label>
          </>}
        </>}
      </>}
      {removalCount > 0 && <p className="small">{t('rewind.removals', { n: removalCount })}</p>}
      {busy && <p className="muted small">{t('rewind.busy')}</p>}
      {error && <InlineError>{t('rewind.failed')}: {error}</InlineError>}
      <div className="dialog-actions">
        <Button data-dialog-initial disabled={pending} onClick={onClose}>{t('common.cancel')}</Button>
        <Button variant="primary" disabled={!canConfirm} onClick={confirm}>{pending ? t('common.loading') : confirmLabel}</Button>
      </div>
    </>}
  </Dialog>;
}
