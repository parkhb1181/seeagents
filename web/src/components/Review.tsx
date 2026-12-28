import { useUnsaved } from '../lib/useUnsaved';
import { InlineError, Button, IconButton } from './common';
import React, { createContext, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type Dispatch, type SetStateAction } from 'react';
import { ChevronDown, ChevronRight, MessageSquarePlus, RefreshCw, Trash2 } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { notesPrompt, parseDiff, splitRows, type DiffFile, type DiffLine, type LineNote } from '../lib/diff';
import type { BoardSession, ChatEvent, GitAction, PaneRef, ReviewArea, ReviewResp } from '../types';
import { Skeleton, StateCard, ConfirmDialog } from './ui';
import { phoneMode } from '../lib/phone';
import type { highlightLine, langOf } from '../lib/highlight';
import { errorText } from '../lib/apiError';
import { followLine, freeKey, lineNote, noteKey, placeNotes, reviewDraft, type ReviewDraftStore, type Typing } from '../lib/reviewNotes';
import { GitBar } from './GitBar';

/** A file's part of the diff and where its changes are; `stamp` when the diff does not have all of it. */
interface Shown { diff: string; staged?: string; unstaged?: string; stamp?: string }

/** The rows of the diff in view and where they are: a reload leaves the reader there. */
function rowsInView(list: HTMLElement | null, files: DiffFile[]) {
  if (!list?.scrollTop) return null;
  const { top, bottom } = list.getBoundingClientRect();
  const seen = new Map<string, number>();
  for (const row of list.querySelectorAll<HTMLElement>('[data-at]')) {
    const box = row.getBoundingClientRect();
    if (box.top >= bottom) break;
    if (box.bottom > top) seen.set(row.dataset.at!, box.top - top);
  }
  const lines = new Map<string, LineNote>();
  for (const f of files) for (const h of f.hunks) for (const l of h.lines) {
    const at = noteKey(f.path, l);
    if (seen.has(at)) lines.set(at, lineNote(f.path, l));
  }
  // The longest line is the least likely to be found in another place.
  return [...seen].map(([at, top]) => ({ at, top, line: lines.get(at) }))
    .sort((a, b) => (b.line?.code.trim().length ?? 0) - (a.line?.code.trim().length ?? 0));
}

/**
 * "Review changes": what the session changed in its folder, file by file. Click a line to
 * leave a note; the notes go into the message box as one message for the agent.
 */
export function ReviewPanel({ pane, title, onInsert, session, events = [], running = false, notes: keptNotes, onNotes, draft: keptDraft }: {
  pane: PaneRef; title: string; onInsert: (text: string) => void; session?: BoardSession; events?: ChatEvent[]; running?: boolean;
  /** Line notes held by the pane, so closing the review does not lose them. */
  notes?: Map<string, LineNote>; onNotes?: Dispatch<SetStateAction<Map<string, LineNote>>>;
  /** What is being written, held by the pane for the same reason. */
  draft?: ReviewDraftStore;
}) {
  const { t } = useT();
  const [data, setData] = useState<ReviewResp | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [closed, setClosed] = useState<Set<string>>(() => new Set());
  const [ownNotes, setOwnNotes] = useState<Map<string, LineNote>>(() => new Map());
  const notes = keptNotes ?? ownNotes;
  const setNotes = onNotes ?? setOwnNotes;
  const unsaved = useUnsaved(`review-notes:${pane.provider}:${pane.id}`);
  const [ownDraft] = useState(reviewDraft);
  const written = keptDraft ?? ownDraft;
  const getEditing = () => written.get().editing;
  const editing = useSyncExternalStore(written.subscribe, getEditing, getEditing);
  const getGitBusy = () => written.get().busy;
  const gitBusy = useSyncExternalStore(written.subscribe, getGitBusy, getGitBusy);
  const getDone = () => written.get().done;
  const done = useSyncExternalStore(written.subscribe, getDone, getDone);
  /** `done` when the last load began: an operation that ended since may have changed the files. */
  const [seen, setSeen] = useState(done);
  const ended = seen !== done;

  const [area, setArea] = useState<ReviewArea>('all');
  const [filter, setFilter] = useState('');
  const [split, setSplit] = useState(false);
  const [syntax, setSyntax] = useState<{ highlightLine: typeof highlightLine; langOf: typeof langOf } | null>(null);
  const [actionError, setActionError] = useState('');
  const [mutating, setMutating] = useState(false);
  /** What is asked about is what is discarded: `shown` is the file as it was then. */
  const [discard, setDiscard] = useState<{ path: string; hunk?: string; shown: Shown } | null>(null);
  const request = useRef(0);
  const open = useRef(false);
  useEffect(() => { open.current = true; return () => { open.current = false; }; }, []);
  const desktop = !phoneMode();
  useEffect(() => { let active = true; import('../lib/highlight').then((m) => { if (active) setSyntax(m); }); return () => { active = false; }; }, []);

  // A git action started in one area can finish after the view moved to another.
  const shownArea = useRef(area);
  shownArea.current = area;
  /** The files may have changed since the last load began: a turn ended, or the person was away. */
  const [stale, setStale] = useState(false);
  /** Why the last load failed while an earlier diff of this area is still shown. */
  const [late, setLate] = useState<string | null>(null);
  const loaded = useRef(false);
  const list = useRef<HTMLDivElement>(null);
  const inView = useRef<ReturnType<typeof rowsInView>>(null);
  const focused = useRef<HTMLElement | null>(null);
  const load = (background = false) => {
    // An operation can end after the review was closed.
    if (!open.current) return;
    const seq = ++request.current;
    setBusy(true);
    setStale(false);
    setSeen(written.get().done);
    if (background) focused.current = globalThis.document?.activeElement as HTMLElement | null;
    api.getReview(pane.provider, pane.id, shownArea.current).then(
      (r) => {
        if (request.current !== seq) return;
        inView.current = loaded.current ? rowsInView(list.current, filesRef.current) : null;
        loaded.current = true;
        setData((old) => (background && JSON.stringify(old) === JSON.stringify(r) ? old : r));
        setError(null);
        setLate(null);
      },
      (e: unknown) => {
        if (request.current !== seq) return;
        if (loaded.current) setLate(errorText(t, e));
        else setError(errorText(t, e));
      },
    ).finally(() => { if (request.current === seq) setBusy(false); });
  };
  useEffect(() => { setError(null); loaded.current = false; load(); return () => { request.current++; }; }, [pane.provider, pane.id, area]);
  // Set while rendering, so the buttons are not free for a moment after the turn.
  const [ran, setRan] = useState(running);
  if (ran !== running) {
    setRan(running);
    if (!running) setStale(true);
  }
  useEffect(() => {
    const back = () => setStale(true);
    window.addEventListener('focus', back);
    return () => window.removeEventListener('focus', back);
  }, []);
  const idle = !busy && !mutating && !gitBusy && !running;
  useEffect(() => { if (ended) load(); else if (stale && idle) load(true); }, [stale, idle, ended]);
  const blocked = busy || stale || ended || mutating || running || late !== null;
  // A button loses the focus while it is blocked.
  useEffect(() => {
    const el = focused.current;
    if (busy || !el) return;
    focused.current = null;
    if (document.activeElement === document.body && el.closest('.review')) el.focus({ preventScroll: true });
  }, [busy]);
  const states = useMemo(() => new Map((data?.files ?? []).map((f) => [f.path, f])), [data]);
  const files = useMemo(() => {
    if (!data) return [];
    const parsed = parseDiff(data.diff, data.truncated);
    const known = new Set(parsed.map((p) => p.path));
    for (const f of data.files ?? []) {
      if (area === 'staged' && f.staged === ' ') continue;
      if (area === 'unstaged' && f.unstaged === ' ') continue;
      if (!known.has(f.path)) parsed.push({ path: f.path, hunks: [], added: 0, removed: 0, binary: false, partial: data.truncated, status: f.untracked || f.staged === 'A' ? 'added' : f.staged === 'D' || f.unstaged === 'D' ? 'deleted' : 'modified' });
    }
    return parsed;
  }, [data, area]);
  const filesRef = useRef(files);
  filesRef.current = files;
  const shownOf = (path: string): Shown => {
    const { staged, unstaged, stamp } = states.get(path) ?? {};
    const parts = files.filter((f) => f.path === path);
    const whole = parts.every((f) => f.raw && !f.partial);
    // The view of everything does not show which version is staged, and a discard goes back to that.
    return { diff: parts.map((f) => f.raw ?? '').join(''), staged, unstaged, stamp: !whole ? stamp : area === 'all' ? stamp?.match(/\|.*/)?.[0] : undefined };
  };
  useLayoutEffect(() => {
    if (!discard) return;
    const now = shownOf(discard.path);
    const same = (['diff', 'staged', 'unstaged', 'stamp'] as const).every((k) => now[k] === discard.shown[k]);
    if (same) return;
    setDiscard(null);
    setActionError(`${discard.path}: ${t('review.err.changed')}`);
  }, [files, states]);
  useLayoutEffect(() => {
    const rows = inView.current;
    inView.current = null;
    if (!rows || !list.current) return;
    const now = new Map([...list.current.querySelectorAll<HTMLElement>('[data-at]')].map((el) => [el.dataset.at, el]));
    for (const { at, top, line } of rows) {
      const row = now.get(line ? followLine(line, files) : at);
      if (!row) continue;
      list.current.scrollTop += row.getBoundingClientRect().top - list.current.getBoundingClientRect().top - top;
      return;
    }
  }, [data]);
  const { placed, lost } = useMemo(() => placeNotes(notes, files), [notes, files]);
  // Staged / unstaged views and files that are not whole here leave lines out: a note
  // missing there is not outdated.
  const outdated = useMemo(() => {
    if (!data?.repo || area !== 'all') return [];
    const whole = new Map(files.map((f) => [f.path, !f.partial]));
    return lost.filter(({ note }) => whole.get(note.path) ?? !data.truncated);
  }, [data, area, files, lost]);
  // The note being written stays with its line; without one it is shown above the files.
  const editingAt = useMemo(() => {
    if (!editing) return undefined;
    if (notes.has(editing.from)) return [...placed].find(([, p]) => p.from === editing.from)?.[0];
    return followLine(editing.note, files);
  }, [editing, notes, placed, files]);
  const removeNote = (from: string) => setNotes((m) => { const next = new Map(m); next.delete(from); return next; });
  const operate = async (action: GitAction, path: string, hunk?: string, shown?: Shown) => {
    setMutating(true); setActionError('');
    const seen = shown && { ...(shown.diff && { area, shown: shown.diff }), ...(shown.stamp && { stamps: { [path]: shown.stamp } }) };
    try {
      const result = hunk === undefined ? await api.gitFiles(pane.provider, pane.id, action, [path], seen) : await api.gitHunk(pane.provider, pane.id, action, path, hunk);
      if (result.backups.length) setActionError(t('review.backups', { paths: result.backups.join(', ') }));
    } catch (e) { setActionError(errorText(t, e)); }
    finally { setMutating(false); load(); }
  };
  const actions = (path: string, staged: boolean, unstaged: boolean, hunk?: string) => (
    <div className="review-actions" role="group" aria-label={hunk ? hunk.split('\n')[0] : path}>
      {unstaged && <Button disabled={blocked} onClick={() => void operate('stage', path, hunk)}>{t('review.stage')}</Button>}
      {staged && <Button disabled={blocked} onClick={() => void operate('unstage', path, hunk)}>{t('review.unstage')}</Button>}
      {unstaged && <Button disabled={blocked} onClick={() => setDiscard({ path, hunk, shown: shownOf(path) })}>{t('review.discard')}</Button>}
    </div>
  );
  const code = (path: string, line: DiffLine) => syntax ? syntax.highlightLine(line.text, syntax.langOf(path)).map((token, i) => <span key={i} className={token.kind ? 'diff-syntax-' + token.kind : undefined}>{token.text}</span>) : line.text;

  const noteTrigger = useRef<HTMLButtonElement | null>(null);
  const closeNote = () => {
    written.set({ editing: null });
    noteTrigger.current?.focus({ preventScroll: true });
  };
  const startNote = (file: DiffFile, l: DiffLine, trigger: HTMLButtonElement | null) => {
    noteTrigger.current = trigger;
    const key = noteKey(file.path, l);
    if (key === editingAt) return;
    const there = placed.get(key);
    written.set({ editing: { from: there?.from ?? '', note: there?.note ?? lineNote(file.path, l), typing: {} } });
  };
  const keepNote = (key: string, line: LineNote, draft: string) => {
    const from = editing?.from ?? '';
    setNotes((m) => {
      const next = new Map(m);
      // Another note may have come to this line since: it keeps its place.
      const at = next.has(from) ? from : freeKey(next, key);
      if (draft.trim()) next.set(at, { ...line, note: draft.trim() });
      else next.delete(at);
      return next;
    });
    closeNote();
  };
  const saveNote = (file: DiffFile, l: DiffLine, draft: string) => keepNote(noteKey(file.path, l), lineNote(file.path, l), draft);
  const listed = outdated.filter(({ from }) => from !== editing?.from);

  if (error) return <div className="review-pad"><InlineError>{t('common.failed', { msg: error })}</InlineError><Button onClick={() => load()}>{t('review.refresh')}</Button></div>;
  if (!data) return <div className="review-pad"><Skeleton lines={6} /></div>;
  if (!data.repo) return <div className="review-pad"><StateCard title={t('review.noRepo')} body={t('review.noRepoBody')} /></div>;

  const totals = files.reduce((a, f) => [a[0] + f.added, a[1] + f.removed], [0, 0]);
  return (
    <TypingNote.Provider value={editing?.typing ?? null}>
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
            <IconButton label={t('review.clearNotes')} onClick={() => setNotes(new Map())}>
              <Trash2 size={14} aria-hidden="true" />
            </IconButton>
            <Button
              type="button"
              variant="primary"
              onClick={() => {
                onInsert(notesPrompt([
                  ...[...placed.values()].map((p) => p.note),
                  ...lost.map((l) => (outdated.includes(l) ? { ...l.note, outdated: true } : l.note)),
                ], t('review.promptIntro')));
                setNotes(new Map());
              }}
            >
              {t('review.sendNotes', { n: notes.size })}
            </Button>
          </>
        )}
        <IconButton label={t('review.refresh')} disabled={busy} onClick={() => load()}>
          <RefreshCw size={14} aria-hidden="true" />
        </IconButton>
      </header>
      <GitBar pane={pane} title={title} dirty={states.size > 0 || files.length > 0 || Boolean(data.hidden)} staged={[...states.values()].some((f) => f.staged !== ' ')} blocked={blocked} session={session} events={events} revision={data} onInsert={onInsert} draft={written} />
      <div className="review-tools">
        <select className="input" aria-label={t('review.area')} value={area} disabled={mutating} onChange={(e) => setArea(e.target.value as ReviewArea)}>
          <option value="all">{t('review.all')}</option><option value="unstaged">{t('review.unstaged')}</option><option value="staged">{t('review.staged')}</option>
        </select>
        <input className="input" aria-label={t('review.filter')} placeholder={t('review.filter')} value={filter} onChange={(e) => setFilter(e.target.value)} />
        <Button aria-pressed={split} onClick={() => setSplit(!split)}>{t('review.split')}</Button>
      </div>
      {unsaved && <p className="review-pad inline-error small" role="status">{t('common.unsaved')}</p>}
      {late !== null && <p className="review-pad inline-error small" role="status">{t('review.stale', { msg: late })}</p>}
      {actionError && <p className="review-pad small" role="status">{actionError}</p>}
      {Boolean(data.hidden) && <p className="muted small review-pad" role="status">{t('review.hiddenFiles', { n: data.hidden ?? 0 })}</p>}
      {files.length === 0 && !data.hidden && <div className="review-pad"><StateCard title={t('review.clean')} body={area === 'all' ? t('review.cleanBody') : t('review.cleanScope')} /></div>}
      {data.truncated && <p className="muted small review-pad">{t('review.truncated')}</p>}
      <div className="review-files" ref={list}>
        {editing && !editingAt && (
          <section className="review-outdated" aria-label={t('review.addNote')}>
            <span className="review-path">{editing.note.path}:{editing.note.line}</span>
            {editing.note.code.trim() && <code>{editing.note.code.trim()}</code>}
            <NoteEditor initial={editing.note.note} onCancel={closeNote}
              onSave={(draft) => keepNote(`${editing.note.path}:${editing.note.removed ? '-' : ''}${editing.note.line}`, editing.note, draft)} />
          </section>
        )}
        {listed.length > 0 && (
          <section className="review-outdated" aria-label={t('review.outdated', { n: listed.length })}>
            <strong className="small">{t('review.outdated', { n: listed.length })}</strong>
            <p className="muted small">{t('review.outdatedHint')}</p>
            <ul>{listed.map(({ from, note }) => (
              <li key={from}>
                <span className="grow">
                  <span className="review-path">{note.path}:{note.line}</span>
                  {note.code.trim() && <code>{note.code.trim()}</code>}
                  <span className="review-outdated-note">{note.note}</span>
                </span>
                <IconButton label={t('review.removeNote')} onClick={() => removeNote(from)}><Trash2 size={14} aria-hidden="true" /></IconButton>
              </li>
            ))}</ul>
          </section>
        )}
        {files.filter((f) => f.path.toLowerCase().includes(filter.toLowerCase())).map((f) => {
          const open = !closed.has(f.path);
          const state = states.get(f.path);
          return (
            <div key={f.path} className="review-file">
              <button
                type="button"
                className="review-file-head"
                data-at={f.path}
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
              {desktop && state && actions(f.path, area !== 'unstaged' && state.staged !== ' ', area !== 'staged' && state.unstaged !== ' ')}
              {open && f.binary && <p className="muted small review-pad">{t('review.binary')}</p>}
              {open &&
                f.hunks.map((h, hi) => (
                  <div key={hi}>
                    {desktop && state && (area === 'staged' || !state.untracked) && !(f.partial && hi === f.hunks.length - 1) && h.lines.length > 0 && area !== 'all' && (h.raw.includes('[REDACTED]')
                      ? <p className="muted small review-pad">{t('review.maskedHunk')}</p>
                      : actions(f.path, area === 'staged', area === 'unstaged', h.raw))}
                    <table className={`diff-table${split ? ' diff-split' : ''}`}>
                    {split && <colgroup><col className="diff-no" /><col /><col className="diff-no" /><col /></colgroup>}
                    <tbody>
                      <tr className="diff-hunk"><td colSpan={split ? 4 : 3}>{h.header}</td></tr>
                      {split ? splitRows(h.lines).map(({ left, right }, li) => (
                        <SplitLine key={li} left={left} right={right} at={noteKey(f.path, (right ?? left)!)} render={(l) => code(f.path, l)}
                          noteFor={(l) => placed.get(noteKey(f.path, l))?.note.note}
                          editing={(l) => editingAt === noteKey(f.path, l)}
                          onStart={(l, trigger) => startNote(f, l, trigger)} onSave={(l, draft) => saveNote(f, l, draft)}
                          onCancel={closeNote} />
                      )) : h.lines.map((l, li) => {
                        const key = noteKey(f.path, l);
                        const note = placed.get(key)?.note;
                        return (
                          <LineRow key={li} at={key} line={l} code={code(f.path, l)} note={note?.note} editing={editingAt === key}
                            onStart={trigger => startNote(f, l, trigger)} onSave={(draft) => saveNote(f, l, draft)} onCancel={closeNote} />
                        );
                      })}
                    </tbody>
                    </table>
                  </div>
                ))}
            </div>
          );
        })}
      </div>
      {discard && <ConfirmDialog title={t('review.discard')} onClose={() => setDiscard(null)}
        confirmLabel={t('review.discard')} disabled={blocked}
        onConfirm={() => { const { path, hunk, shown } = discard; setDiscard(null); void operate('discard', path, hunk, shown); }}>
        <p>{t('review.confirmDiscard', { path: discard.path })}</p>
        {discard.hunk && <p className="muted small">{discard.hunk.split('\n')[0]}</p>}
      </ConfirmDialog>}
    </section>
    </TypingNote.Provider>
  );
}

function LineRow({
  at,
  line,
  code,
  note,
  editing,
  onStart,
  onSave,
  onCancel,
}: {
  at: string;
  line: DiffLine;
  code: React.ReactNode;
  note?: string;
  editing: boolean;
  onStart: (trigger: HTMLButtonElement | null) => void;
  onSave: (draft: string) => void;
  onCancel: () => void;
}) {
  const { t } = useT();
  const trigger = useRef<HTMLButtonElement>(null);
  const start = () => onStart(trigger.current);
  const sign = line.kind === 'add' ? '+' : line.kind === 'del' ? '−' : ' ';
  return (
    <>
      <tr className={`diff-line diff-${line.kind}${note ? ' has-note' : ''}`} data-at={at}>
        <td className="diff-no">{line.kind === 'add' ? '' : line.old}</td>
        <td className="diff-no">{line.kind === 'del' ? '' : line.new}</td>
        <td className="diff-code">
          <button ref={trigger} type="button" className="diff-note-btn" title={t('review.addNote')} aria-label={t(line.kind === 'del' ? 'a11y.noteOld' : 'a11y.noteNew', { n: line.new ?? line.old! })} onClick={start}>
            <MessageSquarePlus size={12} aria-hidden="true" />
          </button>
          <span className="diff-sign" aria-hidden="true">{sign}</span>
          {code || ' '}
        </td>
      </tr>
      {(editing || note) && (
        <tr className="diff-note-row">
          <td colSpan={3}>
            {editing ? (
              <NoteEditor initial={note ?? ''} onSave={onSave} onCancel={onCancel} />
            ) : (
              <button type="button" className="diff-note-show" onClick={start}>
                {note}
              </button>
            )}
          </td>
        </tr>
      )}
    </>
  );
}

const TypingNote = createContext<Typing | null>(null);

function NoteEditor({ initial, onSave, onCancel }: { initial: string; onSave: (draft: string) => void; onCancel: () => void }) {
  const { t } = useT();
  const typing = useContext(TypingNote);
  const [draft, setDraft] = useState(typing?.text ?? initial);
  const field = useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(() => {
    const el = field.current;
    if (!el) return;
    // Kept with this note: the next one may be open by the time this editor goes.
    const own = typing ?? {};
    const left = own.left;
    if (!left) el.focus();
    else if (left.focused) {
      el.focus({ preventScroll: true });
      el.setSelectionRange(left.start, left.end);
    }
    return () => {
      own.left = { focused: document.activeElement === el, start: el.selectionStart, end: el.selectionEnd };
    };
  }, []);
  return (
    <div className="diff-note-edit">
      <textarea
        ref={field}
        className="input"
        rows={2}
        value={draft}
        aria-label={t('review.addNote')}
        placeholder={t('review.notePlaceholder')}
        onChange={(e) => { setDraft(e.target.value); if (typing) typing.text = e.target.value; }}
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
          if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) onSave(draft);
          if (e.key === 'Escape') onCancel();
        }}
      />
      <div className="btn-row">
        <Button type="button" variant="primary" onClick={() => onSave(draft)}>
          {t('common.save')}
        </Button>
        <Button type="button" onClick={onCancel}>
          {t('common.cancel')}
        </Button>
      </div>
    </div>
  );
}

export function SplitLine({ left, right, at, render, noteFor, editing, onStart, onSave, onCancel }: {
  left: DiffLine | null; right: DiffLine | null; at?: string; render: (line: DiffLine) => React.ReactNode;
  noteFor?: (line: DiffLine) => string | undefined; editing?: (line: DiffLine) => boolean;
  onStart?: (line: DiffLine, trigger: HTMLButtonElement | null) => void; onSave?: (line: DiffLine, draft: string) => void; onCancel?: () => void;
}) {
  const { t } = useT();
  const triggers = useRef<(HTMLButtonElement | null)[]>([null, null]);
  const start = (line: DiffLine) => onStart?.(line, triggers.current[line === right ? 1 : 0]);
  const lines = left === right ? [right] : [left, right];
  return <>
    <tr className="diff-line" data-at={at}>{([left, right] as const).map((l, side) => (
      <React.Fragment key={side}>
        <td className="diff-no">{side === 0 ? l?.old : l?.new}</td>
        <td className={`diff-code diff-side-${l?.kind ?? 'empty'}`}>
          {l && onStart && (side === 1 || left !== right) && <button type="button" ref={button => { triggers.current[side] = button; }} className="diff-note-btn" title={t('review.addNote')} aria-label={t(side === 0 ? 'a11y.noteOld' : 'a11y.noteNew', { n: (side === 0 ? l.old : l.new)! })} onClick={() => start(l)}><MessageSquarePlus size={12} /></button>}
          {l && <><span className="diff-sign">{l.kind === 'add' ? '+' : l.kind === 'del' ? '−' : ' '}</span>{render(l)}</>}
        </td>
      </React.Fragment>
    ))}</tr>
    {lines.map((l, i) => l && (editing?.(l) || noteFor?.(l)) && <tr key={i} className="diff-note-row"><td colSpan={4}>
      {editing?.(l) ? <NoteEditor initial={noteFor?.(l) ?? ''} onSave={(draft) => onSave?.(l, draft)} onCancel={() => onCancel?.()} /> : <button className="diff-note-show" onClick={() => start(l)}>{noteFor?.(l)}</button>}
    </td></tr>)}
  </>;
}
