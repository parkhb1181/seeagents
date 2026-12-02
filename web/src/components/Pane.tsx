import { MaskedContent } from './MaskedContent';
import { PALETTE_KEY, type PaneCommand } from './CommandPalette';
import { RewindDialog } from './RewindDialog';
import type { RewindTarget } from '../lib/checkpoints';
import { Suspense, lazy, memo, useCallback, useEffect, useLayoutEffect, useId, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent } from 'react';
import { AppWindow, CornerDownLeft, ChevronDown, FileDiff, GitCompare, MoreHorizontal, Plus, Terminal as TerminalSquare, Square, SquareArrowOutUpRight, X } from 'lucide-react';
import { api, ApiError } from '../api';
import { approvalsFor, canAllowAlways } from '../lib/approvals';
import { QuestionForm } from './Phone';
import { VoiceInput } from './VoiceInput';
import { phoneMode } from '../lib/phone';
import { drawerOpen, setDrawerOpen } from '../lib/terminals';
import { imageForUpload, imageLines, PHONE_MAX_BYTES } from '../lib/attach';
import { PortLinks } from './PortLinks';
// Opened from the pane header only: loaded on first use (the terminal brings xterm).
const ReviewPanel = lazy(() => import('./Review').then((m) => ({ default: m.ReviewPanel })));
import { TerminalDrawer } from './TerminalDrawer';
import { LimitBanner } from './LimitBanner';
import { useT, type TKey } from '../i18n';
import { fmtDuration } from '../lib/format';
import { folderOf, sessionKey } from '../lib/status';
import { useSessionMeta } from '../state/app';
import { QuotaRing } from './QuotaRing';
import { ContextRing, fmtTokens } from './ContextRing';
import { fromSlug, ModelCard } from './ModelCard';
import { PermissionBar } from './PermissionModes';
import type { Approval, BoardSession, ModelsResp, QuotaWindow, PaneRef, ShellResp, SlashCommand } from '../types';
import { Menu, type MenuItem } from './Menu';

/** Menu row with its one-key shortcut shown on the right. */
function MenuLabel({ text, keys }: { text: string; keys: string }) {
  return (
    <>
      <span className="menu-text">{text}</span>
      <kbd>{keys}</kbd>
    </>
  );
}
import { SubagentDock } from './Subagents';
import { Transcript, useSessionEvents } from './Transcript';
import { addPending, reconcilePending, type LiveSnapshot, type Pending } from '../lib/live';
import { jsonEqual, useDocumentVisible, useFollowLive, useLiveSelect, useLinger, useLiveStore, type LiveStore } from '../lib/useLive';
import { shallowEqualProps } from '../lib/share';
import { autosizeStep } from '../lib/autosize';
import { RichText, Skeleton, StateCard, StatusDot } from './ui';
import { copyText, recallStep, resumeCommand } from '../lib/actions';
import { canStopTurn, deliveredTo, phoneHasTranscript } from '../lib/pane';

/** Text handed to the composer from elsewhere in the pane; `seq` changes each time. */
export interface ComposerInsert {
  text: string;
  seq: number;
  /** append (default): add below the draft · replace: put in place of it · send: send it now. */
  mode?: 'append' | 'replace' | 'send';
}

export interface PaneAccount {
  name: string;
  five: number | null;
  /** Plan name (e.g. "Max") for the quota card header. */
  plan?: string | null;
  /** 5-hour and weekly windows, for the quota card. */
  windows?: QuotaWindow[];
}

/** Where a dragged session lands: over the whole pane, or as a new pane on its left/right. */
export type DropZone = 'replace' | 'left' | 'right' | 'top' | 'bottom';

/** Share of the pane width, at each edge, that means "split" rather than "open here". */
const EDGE = 0.25;

/**
 * Drop target shown while a session is dragged from the sidebar. Nothing is drawn until
 * the pointer is over the pane; then only the area the session would take is tinted,
 * with one label: the centre replaces this pane, the outer quarter on either side splits.
 */
export function DropTarget({
  canSplit,
  canReplace = true,
  hover,
  onHover,
}: {
  canSplit: boolean;
  canReplace?: boolean;
  hover: DropZone | null;
  onHover: (zone: DropZone | null) => void;
}) {
  const { t } = useT();
  const pick = (e: { clientX: number; clientY: number; currentTarget: HTMLElement }) => {
    const r = e.currentTarget.getBoundingClientRect();
    const fx = r.width > 0 ? (e.clientX - r.left) / r.width : 0.5;
    const fy = r.height > 0 ? (e.clientY - r.top) / r.height : 0.5;
    // The nearest edge within the outer quarter splits; the middle replaces.
    const edges: [DropZone, number][] = [
      ['left', fx],
      ['right', 1 - fx],
      ['top', fy],
      ['bottom', 1 - fy],
    ];
    const [near, dist] = edges.reduce((a, b) => (b[1] < a[1] ? b : a));
    const zone: DropZone | null = canSplit && (dist < EDGE || !canReplace) ? near : canReplace ? 'replace' : null;
    if (zone !== hover) onHover(zone);
  };
  return (
    <div className="drop-overlay" onMouseEnter={pick} onMouseMove={pick} onMouseLeave={() => onHover(null)}>
      {hover && (
        <div className={`drop-preview drop-${hover}`}>
          <span className="drop-pill">{hover === 'replace' ? t('pane.dropOpen') : t('pane.dropSplit')}</span>
        </div>
      )}
    </div>
  );
}

type Notice = { tone: 'ok' | 'error'; text: string } | null;

/** Messages shown in the transcript from the moment Enter is pressed. */
interface Outbox {
  /** Show `text` as being sent; returns its id. */
  add: (text: string) => number;
  /** It went through, to session `key` (a new branch has its own). */
  sent: (id: number, key: string) => void;
  discard: (id: number) => void;
  /** It did not: keep it on screen, marked, with `retry` behind the Retry button. */
  failed: (id: number, msg: string, retry: () => void) => void;
}

function useFocusWindow(session: BoardSession, setNotice: (n: Notice) => void) {
  const { t } = useT();
  return () => {
    api.focusWindow(session.provider, session.id).then(
      (r) => setNotice(r.ok ? { tone: 'ok', text: t('composer.focusOk') } : { tone: 'error', text: t('composer.focusFail') }),
      () => setNotice({ tone: 'error', text: t('composer.focusFail') }),
    );
  };
}

function writerLabelKey(app: string | null | undefined): TKey | null {
  if (!app) return 'composer.appOther';
  if (/term|cli|shell|console/i.test(app)) return 'composer.appTerminal';
  if (/desktop|app/i.test(app)) return 'composer.appDesktop';
  return null;
}

let modelsCache: Promise<ModelsResp> | null = null;
function useModels(): ModelsResp | null {
  const [models, setModels] = useState<ModelsResp | null>(null);
  useEffect(() => {
    modelsCache ??= api.getModels();
    let live = true;
    modelsCache.then(
      (m) => live && setModels(m),
      () => {
        modelsCache = null;
      },
    );
    return () => {
      live = false;
    };
  }, []);
  return models;
}

/** One `!command` run, kept above the composer and sent along with the next message. */
interface ShellRun {
  id: number;
  command: string;
  result: ShellResp | null;
  error: string | null;
}

/** The shell runs, written the way Claude Code adds `!` commands to a conversation. */
function shellContext(runs: ShellRun[]): string {
  return runs
    .filter((r) => r.result)
    .map((r) => {
      const res = r.result as ShellResp;
      const parts = [`<bash-input>${r.command}</bash-input>`];
      if (res.stdout.trim()) parts.push(`<bash-stdout>${res.stdout.trimEnd()}</bash-stdout>`);
      if (res.stderr.trim()) parts.push(`<bash-stderr>${res.stderr.trimEnd()}</bash-stderr>`);
      if (res.exit_code !== 0) parts.push(`(exit code ${res.exit_code ?? 'none'})`);
      return parts.join('\n');
    })
    .join('\n\n');
}

let shellSeq = 0;

interface DraftImage {
  id: number;
  path: string;
  preview: string;
}

function recentPrompts(history: string[], local: string[]) {
  const recent = new Set<string>();
  for (const list of [local, history]) {
    for (let i = list.length - 1; i >= 0 && recent.size < 50; i--) {
      const prompt = list[i].trim();
      if (prompt) recent.add(prompt);
    }
  }
  return Array.from(recent).reverse();
}

/**
 * What an owned session waits on, answered here: Allow / Deny for a tool, or the
 * question's choices (and typed text) for a question. Keys do nothing on purpose.
 */
function PaneAsks({ asks, onFailure }: { asks: Approval[]; onFailure: () => void }) {
  const { t } = useT();
  const busy = useRef(new Set<string>());
  const [blocked, setBlocked] = useState<Set<string>>(() => new Set());
  const [failed, setFailed] = useState<Set<string>>(() => new Set());
  useEffect(() => {
    const ids = new Set(asks.map(a => a.id));
    for (const id of busy.current) if (!ids.has(id)) busy.current.delete(id);
    setBlocked(prev => prev.size === busy.current.size ? prev : new Set(busy.current));
    setFailed(prev => {
      const next = new Set([...prev].filter(id => ids.has(id)));
      return next.size === prev.size ? prev : next;
    });
  }, [asks]);
  const answer = (id: string, decision: 'allow' | 'deny' | 'allow_always', answers?: Record<string, string>) => {
    if (busy.current.has(id)) return;
    busy.current.add(id);
    setBlocked(new Set(busy.current));
    setFailed((prev) => { const next = new Set(prev); next.delete(id); return next; });
    api
      .answerApproval(id, decision, answers)
      .then(
        () => undefined,
        // 404: already answered elsewhere (phone) or withdrawn; the live feed drops it.
        async (e: unknown) => {
          if (e instanceof ApiError && e.status === 404) {
            try { if (!(await api.getApprovals()).some(a => a.id === id)) return; } catch { /* show failure */ }
          }
          busy.current.delete(id);
          setBlocked(new Set(busy.current));
          setFailed((prev) => new Set(prev).add(id));
          onFailure();
        },
      );
  };
  return (
    <>
      {asks.map((a) => (
        <div key={a.id} className="needs-card pane-ask" role="group" aria-label={a.questions ? t('approvals.asks') : t('approvals.wants', { tool: a.tool })}>
          <span className="needs-title">
            <StatusDot status="needs" /> {a.questions ? t('approvals.asks') : t('approvals.wants', { tool: a.tool })}
          </span>
          {a.questions ? (
            <QuestionForm questions={a.questions} busy={blocked.has(a.id)} onSend={(ans) => answer(a.id, 'allow', ans)} onSkip={() => answer(a.id, 'deny')} />
          ) : (
            <>
              {a.detail && <MaskedContent><pre className="needs-ask pane-ask-detail">{a.detail}</pre></MaskedContent>}
              <div className="approval-actions pane-ask-actions">
                <button type="button" className="btn btn-danger-quiet" disabled={blocked.has(a.id)} onClick={() => answer(a.id, 'deny')}>
                  {t('approvals.deny')}
                </button>
                {canAllowAlways(a) && (
                  <button type="button" className="btn" disabled={blocked.has(a.id)} onClick={() => answer(a.id, 'allow_always')}>
                    {t('approvals.allowAlways')}
                  </button>
                )}
                <button type="button" className="btn btn-primary" disabled={blocked.has(a.id)} onClick={() => answer(a.id, 'allow')}>
                  {t('approvals.allow')}
                </button>
              </div>
            </>
          )}
          {failed.has(a.id) && (
            <span className="approval-error" role="alert">
              {t('approvals.failed')}
            </span>
          )}
        </div>
      ))}
    </>
  );
}

const selApprovals = (s: LiveSnapshot | null) => s?.approvals;
const selCompacting = (s: LiveSnapshot | null) => Boolean(s?.compacting);
const selCompacted = (s: LiveSnapshot | null) => s?.compacted ?? null;
const selRunning = (s: LiveSnapshot | null) => Boolean(s?.running);

/** Whether the browser sizes text areas to their content itself (no measuring per keystroke). */
const FIELD_SIZING = typeof CSS !== 'undefined' && typeof CSS.supports === 'function' && CSS.supports('field-sizing', 'content');
/** Tallest the message box grows before it scrolls. */
const COMPOSER_MAX = 132;

const Composer = memo(function Composer({
  session,
  account,
  activeRun,
  title,
  outbox,
  onSwitch,
  insert,
  getHistory,
  feed,
  refreshBoard,
}: {
  session: BoardSession;
  account: PaneAccount | null;
  activeRun: boolean;
  title: string;
  outbox: Outbox;
  /** Show another session in this pane (a conversation brought over as a new branch). */
  onSwitch: (ref: PaneRef) => void;
  /** Text handed in from elsewhere in the pane (review notes, edit, send again). */
  insert?: ComposerInsert | null;
  /** The session's prompts so far, oldest first (↑ recalls them); read on key press only. */
  getHistory: () => string[];
  /** The owned session's live feed: approvals and questions answered right here, summary state. */
  feed: LiveStore;
  refreshBoard: () => void;
}) {
  const { t } = useT();
  const approvals = useLiveSelect(feed, selApprovals, jsonEqual);
  const asks = useMemo(() => approvalsFor(approvals, session.provider, session.id), [approvals, session.provider, session.id]);
  const compacting = useLiveSelect(feed, selCompacting);
  const compacted = useLiveSelect(feed, selCompacted, jsonEqual);
  const [text, setText] = useState('');
  const [busy, setBusy] = useState(false);
  const sendLock = useRef(false);
  const stopLock = useRef(false);
  const compactLock = useRef(false);
  const [stopping, setStopping] = useState(false);
  const [requestCompact, setRequestCompact] = useState(false);
  const [notice, setNotice] = useState<Notice>(null);
  const [runs, setRuns] = useState<ShellRun[]>([]);
  const imageSlots = useRef<DraftImage[]>([]);
  const imageSeq = useRef(0);
  const [images, showImages] = useState<DraftImage[]>([]);
  const setImages = (update: (list: DraftImage[]) => DraftImage[]) => {
    imageSlots.current = update(imageSlots.current);
    showImages(imageSlots.current);
  };
  const [forkNext, setForkNext] = useState(false);
  const [newNext, setNewNext] = useState(false);
  const attaching = images.filter(image => !image.path).length;
  const [plusOpen, setPlusOpen] = useState(false);
  const [dropping, setDropping] = useState(false);
  const sentHere = useRef<string[]>([]);
  const recall = useRef(-1);
  useEffect(() => {
    if (!insert) return;
    recall.current = -1;
    if (insert.mode === 'send') {
      if (sendLock.current || busy || locked) {
        setNotice({ tone: 'ok', text: t('composer.resendDraft') });
      } else send(insert.text);
    }
    else if (insert.mode === 'replace') setText(insert.text);
    else setText((cur) => (cur.trim() ? `${cur.trimEnd()}\n\n${insert.text}` : insert.text));
    input.current?.focus();
    // `input` is a ref; only a new insert should run this.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [insert?.seq]);
  const fileInput = useRef<HTMLInputElement>(null);
  const [cardOpen, setCardOpen] = useState(0);
  const [commands, setCommands] = useState<SlashCommand[] | null>(null);
  const slashId = useId();
  const [slashAt, setSlashAt] = useState(0);
  const input = useRef<HTMLTextAreaElement>(null);
  const key = sessionKey(session);
  const goWindow = useFocusWindow(session, setNotice);
  const models = useModels();
  const { meta, update } = useSessionMeta();
  const m = meta[key] ?? {};

  const managed = Boolean(session.managed) || activeRun;
  const liveRunning = useLiveSelect(feed, selRunning);
  const running = canStopTurn(managed, session.status, liveRunning);
  const needs = session.status === 'needs';
  // Another program has the session open: messages go to it (Codex queue, or pasted
  // into the Claude window) unless the user chose to branch off here.
  const external = session.writer === 'alive' && !managed;
  // Open in another app: by default the message brings the conversation over to
  // SeeAgents as a branch (no window comes forward); pasting into that app's window
  // is the opt-in alternative. Codex threads take a queued message directly.
  const [toApp, setToApp] = useState(false);
  const takeOver = external && session.provider === 'claude' && !toApp;
  const live = external && !takeOver;
  // Only a permission prompt blocks typing: it can only be answered in its own window.
  const locked = needs;
  const appKey = writerLabelKey(session.writer_app);
  const app = appKey ? t(appKey) : (session.writer_app as string);

  // A phone cannot run shell commands on the computer (not in its allow-list).
  const onPhone = phoneMode();
  const bash = !onPhone && text.startsWith('!');
  const slashQuery = !bash && /^\/\S*$/.test(text) ? text.slice(1).toLowerCase() : null;

  // Models and efforts this agent offers; the chosen one, else what the session last used.
  const list = (models ? models[session.provider] : null) ?? null;
  // Antigravity names the model and its level in one slug (`gemini-4-neon-high`).
  const fromSession = list && session.provider === 'antigravity' ? fromSlug(list, session.model) : null;
  const model = m.model || fromSession?.model || session.model || list?.default_model || '';
  const effort = m.effort || fromSession?.effort || session.effort || list?.default_effort || '';

  // Grow with the text. Where CSS `field-sizing` works the browser does it; else
  // measure only when the line count changes (see `autosizeStep`).
  const sized = useRef({ lines: 1, len: 0 });
  useEffect(() => {
    if (FIELD_SIZING) return;
    const el = input.current;
    if (!el) return;
    const step = autosizeStep(sized.current, text);
    sized.current = { lines: step.lines, len: step.len };
    if (step.action === 'full') {
      el.style.height = 'auto';
      el.style.height = `${Math.min(el.scrollHeight, COMPOSER_MAX)}px`;
    } else if (step.action === 'grow') {
      const h = el.scrollHeight;
      if (h > el.clientHeight && el.clientHeight < COMPOSER_MAX) el.style.height = `${Math.min(h, COMPOSER_MAX)}px`;
    }
  }, [text]);

  // Refresh when opening the picker: an ACP session may advertise commands later.
  const wantCommands = slashQuery !== null;
  useEffect(() => {
    setCommands(null);
    if (!wantCommands) return;
    let active = true;
    api.getCommands(session.provider, session.cwd, session.id).then(
      (list) => { if (active) setCommands(list); },
      () => { if (active) setCommands([]); },
    );
    return () => { active = false; };
  }, [wantCommands, session.provider, session.cwd, session.id]);
  const appNames = ['model', 'effort', 'new', 'stop'];
  if (session.provider === 'claude') appNames.push('fork');
  const localCommands: SlashCommand[] = appNames.map(name => ({ name, kind: 'app', scope: 'app', description: '', insert: '' }));
  const shown =
    slashQuery === null
      ? []
      : [...localCommands, ...(commands ?? []).filter(c => c.kind !== 'app' || !appNames.includes(c.name))]
          .filter((c) => c.name.toLowerCase().includes(slashQuery))
          .slice(0, 50);
  const activeSlash = Math.min(slashAt, shown.length - 1);
  useEffect(() => setSlashAt(0), [slashQuery]);
  useEffect(() => {
    if (activeSlash >= 0) document.getElementById(`${slashId}-${activeSlash}`)?.scrollIntoView({ block: 'nearest' });
  }, [slashId, activeSlash]);

  const fail = (e: unknown) =>
    setNotice({ tone: 'error', text: t('composer.sendError', { msg: e instanceof Error ? e.message : String(e) }) });

  const menuDraft = useRef<{ text: string; start: number; end: number } | null>(null);
  const finishMenu = (replacement?: string) => {
    const draft = menuDraft.current;
    menuDraft.current = null;
    if (!draft) {
      setText(replacement ?? '');
      return;
    }
    const value = replacement ?? draft.text.slice(draft.start, draft.end);
    setText(draft.text.slice(0, draft.start) + value + draft.text.slice(draft.end));
    requestAnimationFrame(() => {
      const start = replacement === undefined ? draft.start : draft.start + value.length;
      input.current?.focus();
      input.current?.setSelectionRange(start, draft.start + value.length);
    });
  };
  const runShell = (command: string) => {
    const id = ++shellSeq;
    setRuns((r) => [...r, { id, command, result: null, error: null }]);
    finishMenu();
    api.runShell(session.cwd, command).then(
      (result) => setRuns((r) => r.map((x) => (x.id === id ? { ...x, result } : x))),
      (e: unknown) => setRuns((r) => r.map((x) => (x.id === id ? { ...x, error: e instanceof Error ? e.message : String(e) } : x))),
    );
  };

  /** What goes to the agent: shell output first (if any), the typed text, then images. */
  const withContext = (prompt: string) => {
    const ctx = shellContext(runs);
    const withShell = ctx ? `${ctx}\n\n${prompt}` : prompt;
    const pics = imageLines(images.map((i) => i.path));
    return pics ? `${withShell}\n\n${pics}`.trim() : withShell;
  };
  const addImages = (files: Iterable<File>) => {
    if (locked) return;
    const candidates = Array.from(files).filter(file => file.type.startsWith('image/'));
    const accepted = candidates.slice(0, 6 - imageSlots.current.length);
    if (accepted.length < candidates.length) {
      setNotice({ tone: 'error', text: t('composer.imagesSkipped', { n: candidates.length - accepted.length }) });
    }
    for (const file of accepted) {
      const id = ++imageSeq.current;
      setImages(list => [...list, { id, path: '', preview: '' }]);
      imageForUpload(file, onPhone ? PHONE_MAX_BYTES : 8 * 1024 * 1024)
        // Reading or shrinking it here failed: say so in words, not the browser's.
        .catch(() => Promise.reject(new Error(t('composer.imageUnreadable'))))
        .then((data) => api.attachImage(data).then((r) => ({ data, path: r.path })))
        .then(
          ({ data, path }) => setImages(list => list.map(image => image.id === id ? { id, path, preview: data } : image)),
          (e: unknown) => {
            setImages(list => list.filter(image => image.id !== id));
            setNotice({ tone: 'error', text: t('composer.attachFailed', { msg: e instanceof Error ? e.message : String(e) }) });
          },
        );
    }
  };
  const choice = { model: m.model || undefined, effort: m.effort || undefined, fast: m.fast || undefined };
  const shellBusy = runs.some((r) => !r.result && r.error === null);

  const send = (override?: string) => {
    const raw = (override ?? text).trim();
    if ((!raw && (override !== undefined || images.length === 0)) || busy || sendLock.current || locked || (override === undefined && attaching > 0)) return;
    if (override === undefined && bash) {
      const command = raw.slice(1).trim();
      if (command) runShell(command);
      return;
    }
    if (override === undefined && shellBusy) return;
    if (newNext && override === undefined) {
      startNew();
      return;
    }
    const payload = {
      provider: session.provider,
      session_id: session.id,
      cwd: session.cwd,
      prompt: override === undefined ? withContext(raw) : raw,
      ...choice,
      ...((override === undefined && forkNext) || takeOver ? { fork: true } : live ? { route: 'live' as const } : {}),
    };
    // On screen at once; the composer is free for the next message.
    const pendingId = outbox.add(raw || payload.prompt);
    if (raw) sentHere.current = [...sentHere.current, raw].slice(-50);
    recall.current = -1;
    // Antigravity can hand the prompt to the clipboard. Keep the original draft
    // until the server confirms delivery, including any attached images.
    const mayNeedPaste = session.provider === 'antigravity';
    const submittedMenu = menuDraft.current;
    const clearSubmitted = () => {
      if (override !== undefined) return;
      if (submittedMenu && menuDraft.current === submittedMenu) finishMenu();
      else setText((current) => current === text ? '' : current);
      setRuns((current) => current.filter((run) => !runs.includes(run)));
      setImages((current) => current.filter((image) => !images.includes(image)));
    };
    const restoreSubmitted = () => {
      setText((current) => current || text);
      setRuns((current) => (current.length ? current : runs));
      setImages((current) => (current.length ? current : images));
    };
    if (!mayNeedPaste) clearSubmitted();
    if (override === undefined) setForkNext(false);
    setNotice(null);
    const deliver = (): void => {
      if (sendLock.current) {
        outbox.failed(pendingId, t('composer.resendDraft'), deliver);
        return;
      }
      sendLock.current = true;
      setBusy(true);
      api
        .sendPrompt(payload)
        .then((r) => {
          if (!r.ok) throw new Error(r.hint || t('composer.focusFail'));
          const target = deliveredTo(session, r);
          if (!target) {
            outbox.discard(pendingId);
            // Any agent can end up handed to its app (no CLI found): give the cleared draft back.
            if (override === undefined && !mayNeedPaste) restoreSubmitted();
            setNotice({ tone: 'ok', text: t('composer.manualPaste') });
            return;
          }
          if (mayNeedPaste) clearSubmitted();
          if (target.id !== session.id) {
            // Brought over as a new branch: follow it in this pane.
            onSwitch(target);
          }
          outbox.sent(pendingId, sessionKey(target));
          const done =
            r.session_id && r.session_id !== session.id
              ? t('composer.broughtOver')
              : r.mode === 'live_queued'
              ? t('composer.liveQueued')
              : r.mode === 'live_pasted'
                ? t('composer.livePasted', { app })
                : r.mode === 'native_cli_queued'
                  ? t('composer.queued')
                  : null;
          // The message in the transcript says it was sent; only other routes get a note.
          if (done) setNotice({ tone: 'ok', text: done });
        })
        .catch((e: unknown) => {
          fail(e);
          // The failed message (with Retry) holds it now, as for the other agents.
          if (mayNeedPaste) clearSubmitted();
          outbox.failed(pendingId, e instanceof Error ? e.message : String(e), deliver);
        })
        .finally(() => { sendLock.current = false; setBusy(false); });
    };
    deliver();
  };

  const startNew = () => {
    const prompt = text.trim();
    if ((!prompt && images.length === 0) || bash) {
      setForkNext(false);
      setNewNext(true);
      setNotice({ tone: 'ok', text: t('composer.newHint') });
      input.current?.focus();
      return;
    }
    if (busy || sendLock.current || shellBusy || attaching > 0) return;
    sendLock.current = true;
    setBusy(true);
    api
      .newSession({ provider: session.provider, cwd: session.cwd, prompt: withContext(prompt), ...choice })
      .then((r) => {
        setText((current) => current === text ? '' : current);
        setRuns((current) => current.filter((run) => !runs.includes(run)));
        setImages((current) => current.filter((image) => !images.includes(image)));
        setNewNext(false);
        // Known at once (Claude): show the new conversation here.
        if (r.session_id) onSwitch({ provider: session.provider, id: r.session_id });
        else setNotice({ tone: 'ok', text: t('composer.newStarted') });
        refreshBoard();
      }, fail)
      .finally(() => { sendLock.current = false; setBusy(false); });
  };

  const stop = () => {
    if (stopLock.current) return;
    stopLock.current = true;
    setStopping(true);
    api.stopRun(session.provider, session.id).then(
      (r) => setNotice(r.ok ? { tone: 'ok', text: r.stopped ? t('composer.stopped') : t('composer.notRunning') } : { tone: 'error', text: t('composer.stopFailed') }),
      fail,
    ).finally(() => { stopLock.current = false; setStopping(false); refreshBoard(); });
  };

  const pick = (c: SlashCommand) => {
    if (c.kind === 'app') {
      finishMenu();
      if (c.name === 'model' || c.name === 'effort') setCardOpen((n) => n + 1);
      else if (c.name === 'new') {
        setNewNext(true);
        setForkNext(false);
        setNotice({ tone: 'ok', text: t('composer.newHint') });
        input.current?.focus();
      }
      else if (c.name === 'stop') stop();
      else if (c.name === 'fork') {
        setNewNext(false);
        setForkNext(true);
        input.current?.focus();
      }
      return;
    }
    finishMenu(c.insert);
    input.current?.focus();
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
    if (e.key === 'Escape' && (menuDraft.current || slashQuery !== null)) {
      e.preventDefault();
      finishMenu();
      return;
    }
    if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing && slashQuery !== null && !commands && !appNames.includes(slashQuery)) {
      e.preventDefault();
      return;
    }
    if (shown.length > 0) {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        const step = e.key === 'ArrowDown' ? 1 : -1;
        setSlashAt((i) => (i + step + shown.length) % shown.length);
        return;
      }
      if ((e.key === 'Enter' || e.key === 'Tab') && !e.shiftKey && !e.nativeEvent.isComposing) {
        e.preventDefault();
        pick(shown[activeSlash]);
        return;
      }
    }
    // ↑ in an empty composer (or while stepping) brings back earlier prompts; ↓ goes forward.
    if ((e.key === 'ArrowUp' || e.key === 'ArrowDown') && !e.shiftKey && !e.altKey && !e.metaKey && !e.ctrlKey) {
      if (recall.current < 0 && (text || e.key === 'ArrowDown')) return;
      const list = recentPrompts(getHistory(), sentHere.current);
      const stepping = recall.current >= 0 && text === list[recall.current];
      if ((e.key === 'ArrowUp' && (text === '' || stepping)) || (e.key === 'ArrowDown' && stepping)) {
        const next = recallStep(list, stepping ? recall.current : -1, e.key === 'ArrowUp' ? 'back' : 'forward');
        if (next.at >= 0 || stepping) {
          e.preventDefault();
          recall.current = next.at;
          setText(next.text);
        }
        return;
      }
    }
    // Esc with nothing typed stops a turn this app runs (as in Orca and the Claude app).
    if (e.key === 'Escape' && canStop && !text) {
      e.preventDefault();
      stop();
      return;
    }
    if (bash && e.key === 'Backspace' && text === '!') {
      e.preventDefault();
      finishMenu();
      return;
    }
    // Never send while an IME composition (Korean/Japanese/Chinese) is in progress.
    if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      send();
    }
  };

  const canStop = running || (managed && needs);
  const prefill = (prefix: string) => {
    menuDraft.current ??= { text, start: input.current?.selectionStart ?? text.length, end: input.current?.selectionEnd ?? text.length };
    setText(prefix);
    requestAnimationFrame(() => {
      const el = input.current;
      if (!el) return;
      el.focus();
      el.setSelectionRange(el.value.length, el.value.length);
    });
  };
  const resume = resumeCommand(session.provider, session.id);
  const canCompact = !onPhone && managed && session.provider !== 'antigravity';
  const compactNow = () => {
    if (compactLock.current || compacting || running || needs) return;
    compactLock.current = true;
    setRequestCompact(true);
    setNotice(null);
    api.compactSession(session.provider, session.id).then(
      () => setNotice({ tone: 'ok', text: t('ctx.started') }),
      (e: unknown) => {
        const msg = e instanceof Error ? e.message : String(e);
        setNotice({ tone: 'error', text: msg === 'not_compacted' ? t('ctx.notCompacted') : msg });
      },
    ).finally(() => { compactLock.current = false; setRequestCompact(false); });
  };
  const plusItems: MenuItem[] = [
    { key: 'attach', label: <MenuLabel text={t('composer.attach')} keys="I" />, shortcut: 'i', disabled: locked || images.length >= 6, onSelect: () => fileInput.current?.click() },
    { key: 'slash', label: <MenuLabel text={t('composer.plusCommands')} keys="/" />, shortcut: '/', disabled: locked, onSelect: () => prefill('/') },
    ...(onPhone ? [] : [{ key: 'bash', label: <MenuLabel text={t('composer.plusShell')} keys="!" />, shortcut: '!', disabled: locked, onSelect: () => prefill('!') }]),
    ...(list ? [{ key: 'model', label: <MenuLabel text={t('composer.plusModel')} keys="M" />, shortcut: 'm', onSelect: () => setCardOpen((n) => n + 1) }] : []),
    ...(session.provider === 'claude'
      ? [{ key: 'fork', label: <MenuLabel text={forkNext ? t('composer.forkOff') : t('composer.plusFork')} keys="B" />, shortcut: 'b', disabled: locked, onSelect: () => { setNewNext(false); setForkNext((v) => !v); input.current?.focus(); } }]
      : []),
    ...(canCompact
      ? [{ key: 'compact', label: <MenuLabel text={t('ctx.compactNow')} keys="C" />, shortcut: 'c', disabled: compacting || requestCompact || running || needs, onSelect: compactNow }]
      : []),
    { key: 'new', separator: true, label: <MenuLabel text={t('composer.new')} keys="N" />, shortcut: 'n', disabled: busy || shellBusy || attaching > 0, onSelect: startNew },
    ...(resume && !onPhone
      ? [{ key: 'resume', label: <span className="menu-text">{t('act.copyResume')}</span>, onSelect: () => void copyText(resume).then(() => setNotice({ tone: 'ok', text: t('act.copiedResume') }), () => setNotice({ tone: 'error', text: t('act.copyFailed') })) }]
      : []),
  ];

  const scopeLabel = (c: SlashCommand) =>
    c.scope === 'session' ? t('composer.scopeSession') : c.scope === 'project' ? t('composer.scopeProject') : c.scope === 'user' ? t('composer.scopeUser') : t('composer.scopeApp');
  return (
    <div className="composer">
      {external && session.provider === 'claude' && !needs && (
        <p className="takeover-note">
          {toApp ? t('composer.toAppNote', { app }) : t('composer.takeoverNote', { app })}{' '}
          <button type="button" className="link-btn" onClick={() => setToApp((v) => !v)}>
            {toApp ? t('composer.takeoverBack') : t('composer.sendToApp', { app })}
          </button>
        </p>
      )}
      {asks.length > 0 && <PaneAsks asks={asks} onFailure={() => setNotice({ tone: 'error', text: t('approvals.failed') })} />}
      {needs && asks.length === 0 && (
        <div className="needs-card" role="group" aria-label={t('composer.needsTitle')}>
          <span className="needs-title">
            <StatusDot status="needs" /> {t('composer.needsTitle')}
          </span>
          {session.doing && (
            <MaskedContent><code className="needs-ask">
              <RichText text={session.doing} />
            </code></MaskedContent>
          )}
          <div className="needs-foot">
            <span>{session.managed ? t('composer.needsOwnedHelp') : t('composer.needsHelp')}</span>
            {!onPhone && !session.managed && (
              <button type="button" className="icon-btn icon-act" aria-label={t('composer.goWindow')} title={t('composer.goWindow')} onClick={goWindow}>
                <SquareArrowOutUpRight size={18} aria-hidden="true" />
              </button>
            )}
          </div>
        </div>
      )}
      {runs.length > 0 && (
        <div className="shell-runs" aria-label={t('composer.shellAttached')}>
          {runs.map((r) => (
            <div key={r.id} className="shell-run">
              <div className="shell-run-head">
                <code>$ {r.command}</code>
                <span className="muted small">
                  {r.error
                    ? r.error
                    : !r.result
                      ? t('composer.shellRunning')
                      : r.result.timed_out
                        ? t('composer.shellTimeout')
                        : r.result.exit_code !== 0
                          ? t('composer.shellExit', { code: r.result.exit_code ?? '?' })
                          : ''}
                </span>
                <button
                  type="button"
                  className="icon-btn"
                  aria-label={t('composer.shellDiscard')}
                  title={t('composer.shellDiscard')}
                  onClick={() => setRuns((x) => x.filter((y) => y.id !== r.id))}
                >
                  <X size={14} aria-hidden="true" />
                </button>
              </div>
              {r.result && (r.result.stdout || r.result.stderr) && (
                <pre className="shell-out">
                  {r.result.stdout}
                  {r.result.stderr && <span className="shell-err">{r.result.stderr}</span>}
                </pre>
              )}
            </div>
          ))}
          <p className="muted small">{t('composer.shellAttached')}</p>
        </div>
      )}
      {(images.length > 0 || attaching > 0) && (
        <ul className="attach-strip" aria-label={t('composer.attach')}>
          {images.map((img) => !img.path ? <li key={img.id} className="attach-pending" aria-busy="true" /> : (
            <li key={img.id}>
              <img src={img.preview} alt={t('composer.imageAlt')} />
              <button
                type="button"
                className="attach-remove"
                aria-label={t('composer.removeImage')}
                title={t('composer.removeImage')}
                onClick={() => setImages((l) => l.filter((x) => x.id !== img.id))}
              >
                <X size={12} aria-hidden="true" />
              </button>
            </li>
          ))}
        </ul>
      )}
      <div
        className={`composer-box${locked ? ' locked' : ''}${bash ? ' bash' : ''}${dropping ? ' dropping' : ''}`}
        onDragOver={(e) => {
          if (locked || !Array.from(e.dataTransfer.types).includes('Files')) return;
          e.preventDefault();
          e.dataTransfer.dropEffect = 'copy';
          if (!dropping) setDropping(true);
        }}
        onDragLeave={(e) => {
          if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDropping(false);
        }}
        onDrop={(e) => {
          setDropping(false);
          const files = Array.from(e.dataTransfer.files).filter((f) => f.type.startsWith('image/'));
          if (files.length === 0) return;
          e.preventDefault();
          addImages(files);
        }}
      >
        {shown.length > 0 && (
          <ul id={slashId} className="slash-list" role="listbox" aria-label={t('composer.plusCommands')}>
            {shown.map((c, i) => (
              <li key={`${c.kind}:${c.name}`} role="presentation">
                <button type="button" role="option" id={`${slashId}-${i}`} tabIndex={-1}
                  className={i === activeSlash ? 'active' : undefined} aria-selected={i === activeSlash}
                  onMouseEnter={() => setSlashAt(i)}
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => pick(c)}
                >
                  <span className="slash-name">{c.name}</span>
                  <span className="slash-desc">
                    {c.kind === 'app' ? t(`composer.slashApp.${c.name}` as TKey) : c.description}
                  </span>
                  <span className="slash-scope">{scopeLabel(c)}</span>
                </button>
              </li>
            ))}
          </ul>
        )}
        {slashQuery !== null && commands && shown.length === 0 && <p className="slash-empty muted small">{t('composer.slashEmpty')}</p>}
        <div className="plus-wrap">
          <button
            type="button"
            className="icon-btn"
            aria-label={t('composer.plus')}
            title={t('composer.plus')}
            aria-haspopup="menu"
            aria-expanded={plusOpen}
            onClick={() => setPlusOpen((v) => !v)}
          >
            <Plus size={16} aria-hidden="true" />
          </button>
          {plusOpen && <Menu label={t('composer.plus')} up items={plusItems} onClose={() => setPlusOpen(false)} />}
        </div>
        <textarea
          ref={input}
          aria-autocomplete={slashQuery !== null ? 'list' : undefined}
          aria-controls={shown.length ? slashId : undefined}
          aria-activedescendant={activeSlash >= 0 ? `${slashId}-${activeSlash}` : undefined}
          rows={1}
          value={bash ? text.slice(1) : text}
          disabled={locked}
          aria-label={t('composer.label', { title })}
          placeholder={
            bash ? t('composer.phBash') : locked ? t('composer.phLocked') : session.status === 'running' ? t('composer.phQueue') : t('composer.phIdle')
          }
          onChange={(e) => { recall.current = -1; setText(bash ? `!${e.target.value}` : e.target.value); }}
          onKeyDown={onKeyDown}
          onPaste={(e) => {
            const files = Array.from(e.clipboardData.files).filter((f) => f.type.startsWith('image/'));
            if (files.length > 0) {
              e.preventDefault();
              addImages(files);
            }
          }}
        />
        <input
          ref={fileInput}
          type="file"
          accept="image/*"
          multiple
          hidden
          onChange={(e) => {
            if (e.target.files) addImages(Array.from(e.target.files));
            e.target.value = '';
          }}
        />
        {bash && <span className="bash-badge">bash</span>}
        {newNext && !bash && (
          <button type="button" className="bash-badge fork-badge" onClick={() => { setNewNext(false); setNotice(null); }}>
            {t('composer.new')} ×
          </button>
        )}
        {forkNext && !newNext && !bash && (
          <button type="button" className="bash-badge fork-badge" title={t('composer.forkOff')} onClick={() => setForkNext(false)}>
            {t('composer.fork')} ×
          </button>
        )}
        {/* Working and nothing typed: the send spot stops the turn (as in the Claude app).
            Once there is text, it sends again, and the message waits its turn. */}
        {canStop && (text.trim() || images.length > 0) && <button type="button" className="icon-btn icon-act btn-stop" aria-label={t('composer.stop')} title={t('composer.stop')} disabled={stopping} onClick={stop}><Square size={14} fill="currentColor" aria-hidden="true" /></button>}
        {canStop && !text.trim() && images.length === 0 ? (
          <button type="button" className="icon-btn icon-act btn-send btn-stop" aria-label={t('composer.stop')} title={t('composer.stop')} disabled={stopping} onClick={stop}>
            <Square size={14} fill="currentColor" aria-hidden="true" />
          </button>
        ) : (
          <button
            type="button"
            className="icon-btn icon-act btn-send"
            aria-label={session.status === 'running' ? t('composer.queueSend') : t('composer.send')}
            title={session.status === 'running' ? t('composer.queueSend') : t('composer.send')}
            disabled={locked || busy || attaching > 0 || (shellBusy && !bash) || ((!text.trim() || text.trim() === '!') && images.length === 0)}
            onClick={() => send()}
          >
            <CornerDownLeft size={18} aria-hidden="true" />
          </button>
        )}
        {!bash && <VoiceInput key={key} disabled={locked || busy} onText={(words) => setText((cur) => cur.trim() ? `${cur.trimEnd()} ${words}` : words)} />}
      </div>
      <div className="composer-foot">
        {account && <QuotaRing account={account} />}
        {list && (
          <ModelCard
            list={list}
            current={{ model, effort, fast: m.fast ?? '' }}
            chosen={{ model: m.model ?? '', effort: m.effort ?? '', fast: m.fast ?? '' }}
            onChange={(next) => update(key, next)}
            onReset={() => update(key, { model: '', effort: '', fast: '' })}
            openSignal={cardOpen}
          />
        )}
        {!live && <PermissionBar provider={session.provider} sessionId={session.id} />}
        {session.context && session.context.window > 0 && (
          <ContextRing
            used={session.context.used}
            window={session.context.window}
            compacting={compacting || requestCompact}
            disabled={running || needs}
            onCompact={canCompact ? compactNow : undefined}
          />
        )}
      </div>
      {(compacting || (compacted && compacted.at > 0)) && (
        <p className="compact-note muted small" role="status">
          {compacting
            ? t('ctx.compacting')
            : t(compacted?.auto ? 'ctx.doneAuto' : 'ctx.done', {
                sizes:
                  compacted?.before && compacted.after
                    ? ` · ${fmtTokens(compacted.before)} → ${fmtTokens(compacted.after)}`
                    : '',
              })}
        </p>
      )}
      <p className={`composer-notice${notice?.tone === 'error' ? ' inline-error' : ''}`} role="status" aria-live="polite">
        {notice?.text}
      </p>
    </div>
  );
});

/** The pane header's ⋯ menu: copy the session's id, resume command, folder and title. */
function paneCopyItems(
  session: BoardSession,
  t: ReturnType<typeof useT>['t'],
  copy: (text: string, done: string) => void,
): MenuItem[] {
  const resume = resumeCommand(session.provider, session.id, session.cwd);
  return [
    { key: 'id', label: <MenuLabel text={t('act.copySessionId')} keys="I" />, shortcut: 'i', onSelect: () => copy(session.id, t('act.copiedId')) },
    ...(resume && !phoneMode()
      ? [{ key: 'resume', label: <MenuLabel text={t('act.copyResume')} keys="R" />, shortcut: 'r', onSelect: () => copy(resume, t('act.copiedResume')) }]
      : []),
    ...(session.cwd
      ? [{ key: 'cwd', label: <MenuLabel text={t('act.copyFolder')} keys="F" />, shortcut: 'f', onSelect: () => copy(session.cwd as string, t('act.copiedFolder')) }]
      : []),
    ...(session.title
      ? [{ key: 'title', label: <MenuLabel text={t('act.copyTitle')} keys="T" />, shortcut: 't', onSelect: () => copy(session.title, t('act.copiedTitle')) }]
      : []),
  ];
}

/** The elapsed display is the sole consumer of the running session clock.
 * Keep it ticking without waking the composer and transcript on every poll. */
function RunningElapsed({ startedAt, fallback }: { startedAt: string | null; fallback: number }) {
  const { lang } = useT();
  const [now, setNow] = useState(Date.now);
  const start = startedAt ? Date.parse(startedAt) : NaN;
  useEffect(() => {
    if (!Number.isFinite(start)) return;
    const tick = () => { if (!document.hidden) setNow(Date.now()); };
    tick();
    const id = setInterval(tick, 1000);
    document.addEventListener('visibilitychange', tick);
    return () => { clearInterval(id); document.removeEventListener('visibilitychange', tick); };
  }, [start]);
  return <> · {fmtDuration(Number.isFinite(start) ? (now - start) / 1000 : fallback, lang)}</>;
}

export interface PaneProps {
  paneRef: PaneRef;
  session: BoardSession | undefined;
  /** The sessions to switch to from the title menu (read when it opens). */
  getSessions: () => BoardSession[];
  index: number;
  count: number;
  focused: boolean;
  /** Subagents are shown in the one-line dock above the composer. */
  showDock: boolean;
  showClose: boolean;
  account: PaneAccount | null;
  boardReady: boolean;
  refreshBoard: () => void;
  drag: { canSplit: boolean; hover: DropZone | null; onHover: (zone: DropZone | null) => void } | null;
  onFocus: (index: number) => void;
  onClose: (index: number) => void;
  onSwitch: (index: number, ref: PaneRef) => void;
  onOpenBranch: (ref: PaneRef) => void;
  /** Width weight set by the splitters. */
  style?: CSSProperties;
}

/**
 * One session's pane. Memoized: the board poll, other panes and the sidebar do not
 * re-render it unless its own session (or layout slot) changed.
 */
export const Pane = memo(PaneView, (a, b) => shallowEqualProps(a as unknown as Record<string, unknown>, b as unknown as Record<string, unknown>, ['style']));

/** A session followed live this long after it stops (its last frames, the transcript catching up). */
const FEED_LINGER_MS = 20_000;

// A layout change can remount a session in a different split while a request is in flight.
const paneLocations = new WeakMap<PaneProps['onSwitch'], Map<string, { index: number; openBranch: PaneProps['onOpenBranch'] }>>();

function PaneView({
  paneRef,
  session,
  getSessions,
  index,
  count,
  focused,
  showDock,
  showClose,
  account,
  boardReady,
  refreshBoard,
  drag,
  onFocus,
  onClose,
  onSwitch: switchAt,
  onOpenBranch,
  style,
}: PaneProps) {
  const { t } = useT();
  const [menu, setMenu] = useState(false);
  const [changesOnly, setChangesOnly] = useState(false);
  const [review, setReview] = useState(false);
  // The folder's terminal folds out under the conversation; open drawers come back after a reload.
  const [terminal, setTerminalState] = useState(() => drawerOpen(sessionKey(paneRef)));
  const setTerminal = useCallback((open: boolean) => { setTerminalState(open); setDrawerOpen(sessionKey(paneRef), open); }, [paneRef]);
  useEffect(() => {
    if (!focused || !session || phoneMode()) return;
    const onCommand = (event: Event) => {
      const command = (event as CustomEvent<PaneCommand>).detail;
      if (command === 'review') setReview((v) => !v);
      if (command === 'terminal') setTerminal(!terminal);
    };
    window.addEventListener(PALETTE_KEY, onCommand);
    return () => window.removeEventListener(PALETTE_KEY, onCommand);
  }, [focused, session, terminal, setTerminal]);
  const [insert, setInsert] = useState<ComposerInsert | null>(null);
  const [notice, setNotice] = useState<Notice>(null);
  const [more, setMore] = useState(false);
  const [rewindTarget, setRewindTarget] = useState<RewindTarget | null | undefined>(undefined);
  const onRewind = useCallback((target: RewindTarget) => setRewindTarget(target), []);
  const toComposer = useCallback(
    (text: string, mode: ComposerInsert['mode']) => setInsert((cur) => ({ text, mode, seq: (cur?.seq ?? 0) + 1 })),
    [],
  );
  const promptActions = useMemo(
    () => ({ onEdit: (text: string) => toComposer(text, 'replace'), onResend: (text: string) => toComposer(text, 'send') }),
    [toComposer],
  );
  const here = sessionKey(paneRef);
  const { meta, update } = useSessionMeta();
  const chapters = meta[here]?.chapters;
  const saveChapter = useCallback((key: string, name: string | null) => update(here, { chapters: { [key]: name } }), [here, update]);
  useEffect(() => setRewindTarget(undefined), [here]);
  const [pending, setPending] = useState<Pending[]>([]);
  const retries = useRef(new Map<number, () => void>());
  const pendingHere = useMemo(() => pending.filter((p) => p.key === here), [pending, here]);
  useLayoutEffect(() => {
    const locations = paneLocations.get(switchAt) ?? new Map();
    paneLocations.set(switchAt, locations);
    locations.set(here, { index, openBranch: onOpenBranch });
    return () => { locations.delete(here); };
  }, [here, index, switchAt, onOpenBranch]);
  const onSwitch = useCallback((ref: PaneRef) => {
    const locations = paneLocations.get(switchAt);
    const source = locations?.get(here);
    if (source) switchAt(source.index, ref);
    else (locations?.values().next().value?.openBranch ?? onOpenBranch)(ref);
  }, [here, switchAt, onOpenBranch]);
  // Owned sessions stream their reply; a message just sent from here may start one.
  // The feed is a store: each frame re-renders only what reads it (the reply), not the pane.
  // No connection for a session that is neither owned nor streaming, nor while the window is hidden.
  const visible = useDocumentVisible();
  const feed = useLiveStore();
  const liveRunning = useLiveSelect(feed, selRunning);
  const wantFeed = useLinger(Boolean(session) && (Boolean(session?.managed) || pendingHere.length > 0), FEED_LINGER_MS);
  useFollowLive(feed, paneRef.provider, paneRef.id, wantFeed && visible && (!phoneMode() || focused));
  const phone = phoneMode();
  const hasTranscript = !phone || phoneHasTranscript(paneRef.provider);
  // The phone keeps its layout locally. Opening a past session there does not add
  // it to the desktop board, but its paged transcript is still available by id.
  const archive = phone && hasTranscript && !session;
  const state = useSessionEvents(paneRef, focused, hasTranscript && (Boolean(session) || archive), session?.status === 'running' || liveRunning, archive);
  const rewindMessages = useMemo(() => state.events.filter((e) => e.kind === 'user').map((e) => ({ offset: e.offset, text: e.text, at: e.timestamp })), [state.events]);
  const userTexts = useMemo(() => state.events.filter((e) => e.kind === 'user').map((e) => e.text), [state.events]);
  const userTextsRef = useRef(userTexts);
  userTextsRef.current = userTexts;
  const getHistory = useCallback(() => userTextsRef.current, []);
  useEffect(() => setPending((l) => reconcilePending(l, here, userTexts, Date.now())), [userTexts, here]);
  const waiting = pendingHere.some((p) => p.state === 'sent');
  useEffect(() => {
    if (!waiting) return;
    const timer = setInterval(() => setPending((l) => reconcilePending(l, here, userTextsRef.current, Date.now())), 10_000);
    return () => clearInterval(timer);
  }, [waiting, here]);
  const seq = useRef(0);
  const discard = useCallback((id: number) => {
    retries.current.delete(id);
    setPending((l) => l.filter((p) => p.id !== id));
  }, []);
  const outbox = useMemo<Outbox>(
    () => ({
      discard,
      add: (text) => {
        const id = ++seq.current;
        setPending((l) => addPending(l, { id, key: here, text, at: Date.now(), state: 'sending' }, userTextsRef.current));
        return id;
      },
      sent: (id, key) => {
        retries.current.delete(id);
        setPending((l) => l.map((p) => (p.id === id ? { ...p, key, state: 'sent', error: undefined } : p)));
        state.refresh();
      },
      failed: (id, msg, retry) => {
        retries.current.set(id, retry);
        setPending((l) => l.map((p) => (p.id === id ? { ...p, state: 'failed', error: msg } : p)));
      },
    }),
    [here, state.refresh, discard],
  );
  const retry = useCallback((id: number) => {
    const again = retries.current.get(id);
    if (!again) return;
    setPending((l) => l.map((p) => (p.id === id ? { ...p, state: 'sending', at: Date.now(), error: undefined } : p)));
    again();
  }, []);
  const n = index + 1;
  const title = session ? `${folderOf(session)} · ${session.title || t('sidebar.untitled')}` : paneRef.id;
  const onReviewInsert = useCallback((text: string) => toComposer(text, 'append'), [toComposer]);
  const focusHere = () => onFocus(index);

  useEffect(() => {
    if (!notice) return;
    const id = setTimeout(() => setNotice(null), 4000);
    return () => clearTimeout(id);
  }, [notice]);

  const focusWindow = () => {
    if (!session) return;
    api.focusWindow(session.provider, session.id).then(
      (r) => setNotice(r.ok ? { tone: 'ok', text: t('composer.focusOk') } : { tone: 'error', text: t('composer.focusFail') }),
      () => setNotice({ tone: 'error', text: t('composer.focusFail') }),
    );
  };

  return (
    <section
      className={`pane${focused ? ' focused' : ''}`}
      aria-label={t('pane.label', { n })}
      aria-current={focused && count > 1 ? 'true' : undefined}
      data-pane={index}
      style={style}
      tabIndex={-1}
      onMouseDownCapture={focused ? undefined : focusHere}
      onFocusCapture={focused ? undefined : focusHere}
    >
      {drag && <DropTarget canSplit={drag.canSplit} hover={drag.hover} onHover={drag.onHover} />}

      <header className="pane-head">
        <div className="pane-title-wrap">
          <button
            type="button"
            className="pane-title"
            aria-haspopup="menu"
            aria-expanded={menu}
            title={title}
            onClick={() => setMenu((v) => !v)}
          >
            {session && <StatusDot status={session.status} researching={session.researching} />}
            <span className="pane-title-text">{title}</span>
            {session && <span className="sr-only">{t(`status.${session.status}`)}</span>}
            <ChevronDown size={14} aria-hidden="true" />
            <span className="sr-only">{t('pane.switch')}</span>
          </button>
          {menu && (
            <Menu
              label={t('pane.switch')}
              onClose={() => setMenu(false)}
              items={getSessions().map((s) => ({
                key: sessionKey(s),
                current: sessionKey(s) === sessionKey(paneRef),
                onSelect: () => onSwitch({ provider: s.provider, id: s.id }),
                label: (
                  <>
                    <StatusDot status={s.status} />
                    <span className="menu-text">
                      {folderOf(s)} · {s.title || t('sidebar.untitled')}
                    </span>
                    <span className="muted small">{t(`status.${s.status}`)}</span>
                  </>
                ),
              }))}
            />
          )}
        </div>
        {session && !phoneMode() && <PortLinks cwd={session.cwd} />}
        {session && (
          <span className={`pane-status st-${session.status}`}>
            {t(`status.${session.status}`)}
            {session.status === 'running' && <RunningElapsed startedAt={session.started_at} fallback={session.elapsed_seconds} />}
          </span>
        )}
        <button
          type="button"
          className="icon-btn"
          aria-label={t('pane.changes')}
          title={t('pane.changes')}
          aria-pressed={changesOnly}
          disabled={!hasTranscript || (!session && !archive)}
          onClick={() => setChangesOnly((v) => !v)}
        >
          <FileDiff size={16} aria-hidden="true" />
        </button>
        <button
          type="button"
          className="icon-btn"
          aria-label={t('review.title')}
          title={t('review.title')}
          aria-pressed={review}
          disabled={!hasTranscript || !session}
          onClick={() => {
            setReview((v) => !v);
          }}
        >
          <GitCompare size={16} aria-hidden="true" />
        </button>
        {!phoneMode() && (
          <button
            type="button"
            className="icon-btn"
            aria-label={t('terminal.title')}
            title={t('terminal.title')}
            aria-pressed={terminal}
            aria-expanded={terminal}
            disabled={!session}
            onClick={() => setTerminal(!terminal)}
          >
            <TerminalSquare size={16} aria-hidden="true" />
          </button>
        )}
        {!phoneMode() && (
          <button type="button" className="icon-btn" aria-label={t('pane.goWindow')} title={t('pane.goWindow')} disabled={!session} onClick={focusWindow}>
            <AppWindow size={16} aria-hidden="true" />
          </button>
        )}
        {session && (
          <div className="pane-more">
            <button
              type="button"
              className="icon-btn"
              aria-label={t('pane.more')}
              title={t('pane.more')}
              aria-haspopup="menu"
              aria-expanded={more}
              onClick={() => setMore((v) => !v)}
            >
              <MoreHorizontal size={16} aria-hidden="true" />
            </button>
            {more && (
              <Menu
                label={t('pane.more')}
                align="right"
                onClose={() => setMore(false)}
                items={paneCopyItems(session, t, (text, done) =>
                  copyText(text).then(
                    () => setNotice({ tone: 'ok', text: done }),
                    () => setNotice({ tone: 'error', text: t('act.copyFailed') }),
                  ),
                )}
              />
            )}
          </div>
        )}
        {showClose && (
          <button type="button" className="icon-btn" aria-label={t('pane.close', { n })} title={t('pane.close', { n })} onClick={() => onClose(index)}>
            <X size={16} aria-hidden="true" />
          </button>
        )}
      </header>
      {notice && (
        <p className={`pane-notice${notice.tone === 'error' ? ' inline-error' : ''}`} role="status">
          {notice.text}
        </p>
      )}

      {session?.limit && !phoneMode() && <LimitBanner session={session} onSwitch={onSwitch} />}
      {session ? (
        <>
          {!hasTranscript ? (
            <div className="tx-wrap"><StateCard title={t('pane.phoneTranscriptUnavailable')} /></div>
          ) : review ? (
            <Suspense fallback={<div className="tx-wrap"><Skeleton lines={3} /></div>}>
              <ReviewPanel key={here} pane={paneRef} title={title} onInsert={onReviewInsert} session={session} events={state.events} running={liveRunning || session.status === 'running' || session.status === 'needs'} />
            </Suspense>
          ) : (
            <Transcript
              state={state}
              live={session.status === 'running'}
              changesOnly={changesOnly}
              pending={pendingHere}
              feed={feed}
              onRetry={retry}
              onDiscard={discard}
              rewind={phoneMode() || session.status === 'running' || session.status === 'needs' || state.activeRun || pendingHere.length > 0 ? undefined : onRewind}
              onUndoRewind={phoneMode() || session.status === 'running' || session.status === 'needs' || state.activeRun || pendingHere.length > 0 ? undefined : () => setRewindTarget(null)}
              chapters={chapters}
              onChapter={saveChapter}
              fork={!phone && session.provider !== 'antigravity' && session.status !== 'running' && session.status !== 'needs' && !state.activeRun && !pendingHere.length ? onRewind : undefined}
              prompt={session.status === 'needs' ? undefined : promptActions}
            />
          )}
          {rewindTarget !== undefined && <RewindDialog session={session} target={rewindTarget} messages={rewindMessages}
            onClose={() => setRewindTarget(undefined)}
            onBranch={(id) => { setRewindTarget(undefined); if (rewindTarget?.after) onOpenBranch({ provider: session.provider, id }); else onSwitch({ provider: session.provider, id }); }} />}
          {hasTranscript && showDock && session.subagents.length > 0 && (
            <SubagentDock provider={session.provider} sessionId={session.id} subs={session.subagents} />
          )}
          <Composer session={session} account={account} activeRun={state.activeRun} title={title} outbox={outbox} onSwitch={onSwitch} insert={insert} getHistory={getHistory} feed={feed} refreshBoard={refreshBoard} />
          {terminal && !phoneMode() && (
            <TerminalDrawer pane={paneRef} onCollapse={() => setTerminal(false)} />
          )}
        </>
      ) : archive && !(state.error instanceof ApiError && state.error.status === 404) ? (
        <Transcript state={state} live={false} changesOnly={changesOnly} chapters={chapters} onChapter={saveChapter} />
      ) : (
        <div className="pane-missing">
          {boardReady || (archive && state.error instanceof ApiError && state.error.status === 404) ? (
            <StateCard title={t('pane.missingTitle')} body={t('pane.missingBody')} action={{ label: t('pane.close', { n }), onClick: () => onClose(index) }} />
          ) : (
            <StateCard title={t('common.loading')} />
          )}
        </div>
      )}
    </section>
  );
}
