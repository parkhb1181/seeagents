import { useEffect, useMemo, useState } from 'react';
import { ChevronDown, ChevronRight, MessageSquarePlus, RefreshCw, Trash2 } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { notesPrompt, parseDiff, type DiffFile, type DiffLine, type LineNote } from '../lib/diff';
import type { PaneRef, ReviewResp } from '../types';
import { Skeleton, StateCard } from './ui';
import { GitBar } from './GitBar';

const noteKey = (path: string, l: DiffLine) => `${path}:${l.kind === 'del' ? `-${l.old}` : l.new}`;

/**
 * "Review changes": what the session changed in its folder, file by file. Click a line to
 * leave a note; the notes go into the message box as one message for the agent.
 */
export function ReviewPanel({ pane, title, onInsert }: { pane: PaneRef; title: string; onInsert: (text: string) => void }) {
  const { t } = useT();
  const [data, setData] = useState<ReviewResp | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [closed, setClosed] = useState<Set<string>>(() => new Set());
  const [notes, setNotes] = useState<Map<string, LineNote>>(() => new Map());
  const [editing, setEditing] = useState<string | null>(null);
  const [draft, setDraft] = useState('');

  const load = () => {
    setBusy(true);
    api.getReview(pane.provider, pane.id).then(
      (r) => {
        setData(r);
        setError(null);
      },
      (e: unknown) => setError(e instanceof Error ? e.message : String(e)),
    ).finally(() => setBusy(false));
  };
  useEffect(load, [pane.provider, pane.id]);
  const files = useMemo(() => (data ? parseDiff(data.diff) : []), [data]);

  const startNote = (file: DiffFile, l: DiffLine) => {
    const key = noteKey(file.path, l);
    setEditing(key);
    setDraft(notes.get(key)?.note ?? '');
  };
  const saveNote = (file: DiffFile, l: DiffLine) => {
    const key = noteKey(file.path, l);
    setNotes((m) => {
      const next = new Map(m);
      if (draft.trim()) {
        next.set(key, {
          path: file.path,
          line: (l.kind === 'del' ? l.old : l.new) ?? 0,
          removed: l.kind === 'del',
          code: l.text,
          note: draft.trim(),
        });
      } else next.delete(key);
      return next;
    });
    setEditing(null);
    setDraft('');
  };

  if (error) return <p className="inline-error review-pad" role="alert">{t('common.failed', { msg: error })}</p>;
  if (!data) return <div className="review-pad"><Skeleton lines={6} /></div>;
  if (!data.repo) return <div className="review-pad"><StateCard title={t('review.noRepo')} body={t('review.noRepoBody')} /></div>;

  const totals = files.reduce((a, f) => [a[0] + f.added, a[1] + f.removed], [0, 0]);
  return (
    <section className="review" aria-label={t('review.title')}>
      <header className="review-head">
        <span className="review-sum">
          {t('review.summary', { n: files.length })}
          <span className="diff-add"> +{totals[0]}</span>
          <span className="diff-del"> −{totals[1]}</span>
        </span>
        <span className="grow" />
        {notes.size > 0 && (
          <>
            <button type="button" className="icon-btn" title={t('review.clearNotes')} aria-label={t('review.clearNotes')} onClick={() => setNotes(new Map())}>
              <Trash2 size={14} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => {
                onInsert(notesPrompt([...notes.values()], t('review.promptIntro')));
                setNotes(new Map());
              }}
            >
              {t('review.sendNotes', { n: notes.size })}
            </button>
          </>
        )}
        <button type="button" className="icon-btn" title={t('review.refresh')} aria-label={t('review.refresh')} disabled={busy} onClick={load}>
          <RefreshCw size={14} aria-hidden="true" />
        </button>
      </header>
      <GitBar pane={pane} title={title} dirty={files.length > 0} onInsert={onInsert} onChanged={load} />
      {files.length === 0 && <div className="review-pad"><StateCard title={t('review.clean')} body={t('review.cleanBody')} /></div>}
      {data.truncated && <p className="muted small review-pad">{t('review.truncated')}</p>}
      <div className="review-files">
        {files.map((f) => {
          const open = !closed.has(f.path);
          return (
            <div key={f.path} className="review-file">
              <button
                type="button"
                className="review-file-head"
                aria-expanded={open}
                onClick={() =>
                  setClosed((s) => {
                    const n = new Set(s);
                    if (n.has(f.path)) n.delete(f.path);
                    else n.add(f.path);
                    return n;
                  })
                }
              >
                {open ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />}
                <span className="review-path">{f.path}</span>
                <span className={`tag tag-${f.status === 'added' ? 'created' : f.status === 'deleted' ? 'deleted' : 'edited'}`}>
                  {t(`review.status.${f.status}` as const)}
                </span>
                <span className="grow" />
                <span className="diff-add">+{f.added}</span>
                <span className="diff-del">−{f.removed}</span>
              </button>
              {open && f.binary && <p className="muted small review-pad">{t('review.binary')}</p>}
              {open &&
                f.hunks.map((h, hi) => (
                  <table key={hi} className="diff-table">
                    <tbody>
                      <tr className="diff-hunk">
                        <td colSpan={3}>{h.header}</td>
                      </tr>
                      {h.lines.map((l, li) => {
                        const key = noteKey(f.path, l);
                        const note = notes.get(key);
                        return (
                          <LineRow
                            key={li}
                            line={l}
                            note={note?.note}
                            editing={editing === key}
                            draft={draft}
                            onDraft={setDraft}
                            onStart={() => startNote(f, l)}
                            onSave={() => saveNote(f, l)}
                            onCancel={() => setEditing(null)}
                          />
                        );
                      })}
                    </tbody>
                  </table>
                ))}
            </div>
          );
        })}
      </div>
    </section>
  );
}

function LineRow({
  line,
  note,
  editing,
  draft,
  onDraft,
  onStart,
  onSave,
  onCancel,
}: {
  line: DiffLine;
  note?: string;
  editing: boolean;
  draft: string;
  onDraft: (v: string) => void;
  onStart: () => void;
  onSave: () => void;
  onCancel: () => void;
}) {
  const { t } = useT();
  const sign = line.kind === 'add' ? '+' : line.kind === 'del' ? '−' : ' ';
  return (
    <>
      <tr className={`diff-line diff-${line.kind}${note ? ' has-note' : ''}`}>
        <td className="diff-no">{line.kind === 'add' ? '' : line.old}</td>
        <td className="diff-no">{line.kind === 'del' ? '' : line.new}</td>
        <td className="diff-code">
          <button type="button" className="diff-note-btn" title={t('review.addNote')} aria-label={t('review.addNote')} onClick={onStart}>
            <MessageSquarePlus size={12} aria-hidden="true" />
          </button>
          <span className="diff-sign" aria-hidden="true">{sign}</span>
          {line.text || ' '}
        </td>
      </tr>
      {(editing || note) && (
        <tr className="diff-note-row">
          <td colSpan={3}>
            {editing ? (
              <div className="diff-note-edit">
                <textarea
                  className="input"
                  rows={2}
                  autoFocus
                  value={draft}
                  placeholder={t('review.notePlaceholder')}
                  onChange={(e) => onDraft(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) onSave();
                    if (e.key === 'Escape') onCancel();
                  }}
                />
                <div className="btn-row">
                  <button type="button" className="btn btn-primary" onClick={onSave}>
                    {t('common.save')}
                  </button>
                  <button type="button" className="btn" onClick={onCancel}>
                    {t('common.cancel')}
                  </button>
                </div>
              </div>
            ) : (
              <button type="button" className="diff-note-show" onClick={onStart}>
                {note}
              </button>
            )}
          </td>
        </tr>
      )}
    </>
  );
}
