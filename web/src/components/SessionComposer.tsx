import { DraftAttachments } from './MessageImages';
import { MaskedContent } from './MaskedContent';
import { Button, IconButton, EmptyState } from './common';
import { memo, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, useImperativeHandle, useSyncExternalStore, type Ref, type KeyboardEvent } from 'react';
import { CornerDownLeft, Plus, Square, X } from 'lucide-react';
import { bindQueuedFork, canJoinRunningTurn, dispatchHead, sendQueuedNow, enqueue, queueEntries, changeQueued, queueExecuting, queuedMessageMode, queueWait, savedDraftMode, saveDraftMode, savedQueueMode, saveQueueMode, sharedQueueMode, waitingIds, waitsForTasks, watchQueue, type Dispatched, type QueueEntry } from '../lib/sessionQueue';
import { api, ApiError, isNotShared, MOCK } from '../api';
import { approvalList, approvalsFor, hookAsksFor } from '../lib/approvals';
import { VoiceInput } from './VoiceInput';
import { phoneMode } from '../lib/phone';
import { handleMessageEnter, SEND_KEYS } from '../lib/sendKey';
import { attachmentLines } from '../lib/attach';
import { attachFiles, MAX_ATTACHMENTS, nextId } from '../lib/attachFiles';
import { useT, type TKey } from '../i18n';
import { sessionKey } from '../lib/status';
import { useSessionMeta, useSettings } from '../state/app';
import { fmtTokens } from './ContextRing';
import { ComposerFooter } from './ComposerFooter';
import { ModelCard, modelLabel, sessionPick, startChoice } from './ModelCard';
import { PermissionBar, PermissionLoad, PermissionMenu, useDraftPermissions } from './PermissionModes';
import type { BoardProvider, ChatEvent, BoardSession, PaneRef, ShellResp, SlashCommand } from '../types';
import { Menu, type MenuItem } from './Menu';
import { offeredText, type LiveSnapshot } from '../lib/live';
import { jsonEqual, useLiveSelect, type LiveStore } from '../lib/useLive';
import { autosizeStep } from '../lib/autosize';
import { RichText, StatusDot } from './ui';
import { handoffTargets } from '../lib/conversations';
import { HandoffDialog } from './HandoffDialog';
import { copyText, recallStep, resumeCommand } from '../lib/actions';
import { canStopTurn, deliveredTo } from '../lib/pane';
import { PaneAsks } from './Approvals';
import { useModelCatalog } from './useModelCatalog';
import { hasRecoveryRow, isUnsaved, onRecoveryKey, prepareRecovery, savedValue, savedValueKey, saveValue } from '../lib/recoveryStorage';
import type { DraftPicks } from '../lib/perm';
import { useUnsaved } from '../lib/useUnsaved';
import { startSession } from '../lib/startSession';
import { draftSent, freshInsert, readDraft, sameDraft, saveDraft, type ComposerDraft, type DraftImage, joinMoved, receiveUploads, watchDraft } from '../lib/composerDraft';
import { useFocusWindow, type Notice } from './useFocusWindow';
import { SessionAgents, type OpenAgent } from './AgentsButton';
import { cliMissingText, errorText, isAttachmentMissing, isBackgroundTasks, isRefusedSend, isTurnSettings } from '../lib/apiError';

/** Text handed to the composer from elsewhere in the pane; `seq` changes each time. */
export interface ComposerInsert {
  text: string;
  seq: number;
  fork?: boolean;
  /** append (default): add below the draft · replace: put in place of it · send: send it now. */
  mode?: 'append' | 'replace' | 'send';
  /** send: the message on screen that did not go through and that this one takes over from. */
  replaces?: number;
}

/** Messages shown in the transcript from the moment Enter is pressed. */
export interface Outbox {
  /** Show `text` as being sent; returns its id. `auto`: the queue sends it by itself. */
  add: (text: string, recordText: string, receiptId?: string, fork?: boolean, auto?: boolean) => number;
  /** It went through, to session `key` (a new branch has its own). */
  sent: (id: number, key: string) => void;
  receipt?: (id: number) => NonNullable<Parameters<typeof api.sendPrompt>[0]['receipt']> | undefined;
  uncertain?: (id: number) => void;
  interrupt?: () => void;
  discard: (id: number) => void;
  /** It did not: keep it on screen, marked, with `retry` behind the Retry button. Without
   * one it can be copied to the composer instead. */
  failed: (id: number, msg: string, retry?: () => void) => void;
}

function writerLabelKey(app: string | null | undefined): TKey | null {
  if (!app) return 'composer.appOther';
  if (/term|cli|shell|console/i.test(app)) return 'composer.appTerminal';
  if (/desktop|app/i.test(app)) return 'composer.appDesktop';
  return null;
}

/**
 * What `/phone` says it did. With local session mode off the phone sees every session,
 * so leaving the share list does not hide this one.
 */
export function phoneNotice(wasShared: boolean, localSessionsOnly: boolean): TKey {
  if (wasShared) return localSessionsOnly ? 'composer.phoneUnshared' : 'composer.phoneUnsharedOpen';
  return localSessionsOnly ? 'composer.phoneShared' : 'composer.phoneSharedOpen';
}

/** Announce the change only once the desktop confirms it. */
export function sharePhone({ key, shared, save, done, failed }: {
  key: string; shared: boolean;
  save: (key: string, shared: boolean) => Promise<boolean>;
  done: (text: TKey) => void; failed: (e: unknown) => void;
}) {
  return save(key, !shared).then(local => done(phoneNotice(shared, local)), failed);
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

const selApprovals = (s: LiveSnapshot | null) => s?.approvals;
const selCompacting = (s: LiveSnapshot | null) => Boolean(s?.compacting);
const selCompacted = (s: LiveSnapshot | null) => s?.compacted ?? null;
const selSuggestion = (s: LiveSnapshot | null) => (s && !s.running ? offeredText(s.suggestion) : undefined);
export const selRunning = (s: LiveSnapshot | null) => Boolean(s?.running);

/** Whether the browser sizes text areas to their content itself (no measuring per keystroke). */
const FIELD_SIZING = typeof CSS !== 'undefined' && typeof CSS.supports === 'function' && CSS.supports('field-sizing', 'content');
/** How long a queued item waits before the queue list shows it (ms). */
const QUEUE_SHOW_AFTER = 700;

/** Tallest the message box grows before it scrolls. */
const COMPOSER_MAX = 132;

// A retained draft can be reopened before the delivery that owns it finishes.
const delivering = new Map<string, ComposerDraft & { done: Promise<void> }>();

export const SessionComposer = memo(function SessionComposer({
  session,
  fileDrop, queueReady = true, activeRun, onPanel, onNative, events, handoff, handoffBlocked,
  title,
  outbox,
  onSwitch,
  insert,
  getHistory,
  feed,
  refreshBoard,
  phoneActive = true,
  phoneReady = true,
  onAgent,
}: {
  session: BoardSession;
  queueReady?: boolean;
  fileDrop?: Ref<{ enabled: boolean; add: (files: File[], directory: boolean) => void }>;
  activeRun: boolean;
  events?: ChatEvent[];
  /** Hands the conversation to another agent; resolves to the session it continues in. */
  handoff?: (provider: BoardProvider, asked?: string[]) => Promise<PaneRef | void>;
  handoffBlocked?: string;
  onPanel?: (panel: 'review' | 'terminal') => void;
  onNative?: (command: string, queued: boolean) => void | Promise<void>;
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
  phoneActive?: boolean;
  phoneReady?: boolean;
  /** Opens one of this session's running agents (the footer badge). */
  onAgent?: OpenAgent;
}) {
  const { t } = useT();
  const approvals = useLiveSelect(feed, selApprovals, jsonEqual);
  const asks = useMemo(() => approvalsFor(approvals, session.provider, session.id), [approvals, session.provider, session.id]);
  const compacting = useLiveSelect(feed, selCompacting);
  const compacted = useLiveSelect(feed, selCompacted, jsonEqual);
  const suggestion = useLiveSelect(feed, selSuggestion);
  // The unsent draft survives showing another session in this pane (see `saveDraft`).
  const [restored] = useState(() => readDraft(sessionKey(session)));
  const [text, setText] = useState(restored?.text ?? '');
  const [busy, setBusy] = useState(() => delivering.has(sessionKey(session)));
  const sendLock = useRef(false);
  const stopLock = useRef(false);
  const compactLock = useRef(false);
  const [stopping, setStopping] = useState(false);
  /** The message on its way is still in the box: nothing may be added to it. */
  const [held, setHeld] = useState(false);
  const [requestCompact, setRequestCompact] = useState(false);
  const [notice, setNotice] = useState<Notice>(null);
  const [runs, setRuns] = useState<ShellRun[]>([]);
  const imageSlots = useRef<DraftImage[]>(restored?.images ?? []);
  const [images, showImages] = useState<DraftImage[]>(imageSlots.current);
  const setImages = (update: (list: DraftImage[]) => DraftImage[]) => {
    imageSlots.current = update(imageSlots.current);
    showImages(imageSlots.current);
  };
  const [queuedBefore] = useState(() => savedQueueMode(sessionKey(session)));
  const [modeBefore] = useState(() => queuedBefore ?? savedDraftMode(sessionKey(session)));
  const [forkNext, setForkNext] = useState(modeBefore === 'fork');
  const [newNext, setNewNext] = useState(modeBefore === 'new');
  // Set by a queued `/fork` or `/new`: only then do queued messages take that mode.
  const [modeFromQueue, setModeFromQueue] = useState(queuedBefore !== null);
  const queueMode = queuedMessageMode({ fork: forkNext, fresh: newNext, fromQueue: modeFromQueue });
  const [permissionBefore] = useState(() => modeBefore === 'new' ? savedValue<DraftPicks>('draft-permission:' + sessionKey(session)) : undefined);
  const draftPermission = useDraftPermissions(session.provider, phoneActive && phoneReady && newNext, permissionBefore);
  const attaching = images.filter(image => !image.path).length;
  /** The draft put aside while a command from the + menu is typed. */
  const menuDraft = useRef<{ text: string; start: number; end: number } | null>(null);
  const [plusOpen, setPlusOpen] = useState(false);
  const sentHere = useRef<string[]>([]);
  const recall = useRef(-1);
  // The insert the pane held when this composer mounted was handled by an earlier one.
  const handledInsert = useRef(insert?.seq);
  useEffect(() => {
    if (!insert || !freshInsert(insert.seq, handledInsert.current)) return;
    handledInsert.current = insert.seq;
    recall.current = -1;
    if (insert.fork && !text && !images.length && !runs.length) {
      setNewNext(false);
      setForkNext(true);
    }
    if (insert.mode === 'send') {
      if (sendLock.current || busy || locked) {
        setNotice({ tone: 'ok', text: t('composer.resendDraft') });
      } else {
        const { replaces } = insert;
        // Only once the new one is on screen or queued: refused, the old one stays.
        send(insert.text, undefined, 'auto', () => { if (replaces !== undefined) outbox.discard(replaces); });
      }
    }
    else {
      // Behind what is being written, also when a command is typed over it (+ menu).
      const draft = menuDraft.current?.text;
      menuDraft.current = null;
      setText((cur) => {
        const written = draft ?? cur;
        return written.trim() === insert.text.trim() ? insert.text : joinMoved(written.trimEnd(), insert.text);
      });
    }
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
  useLayoutEffect(() => {
    const pending = delivering.get(key);
    if (!pending) return;
    void pending.done.then(() => {
      setBusy(false);
      if (!readDraft(key)) {
        setText(current => current === pending.text ? '' : current);
        setImages(current => current.filter(image => !pending.images.includes(image)));
      }
    });
  }, [key]);
  const [queue, setQueue] = useState(() => queueEntries(key));
  useEffect(() => {
    const refresh = () => setQueue(queueEntries(key));
    const unsubscribe = watchQueue(key, refresh);
    refresh();
    return unsubscribe;
  }, [key]);
  const resetPermission = useRef(draftPermission.reset);
  resetPermission.current = draftPermission.reset;
  // What a handoff confirmed later brings along, also through another window.
  const shownKey = useRef('');
  useEffect(() => {
    shownKey.current = key;
    const stop = receiveUploads(key, image => setImages(list => [...list, { ...image, id: nextId(list) }]));
    return () => { shownKey.current = ''; stop(); };
  }, [key]);
  useEffect(() => watchDraft(key, added => {
    if (menuDraft.current) menuDraft.current.text = joinMoved(menuDraft.current.text, added.text);
    else setText(current => joinMoved(current, added.text));
    if (added.mode && !input.current?.value) {
      // Never with what was picked for another draft here, and taken back.
      resetPermission.current(session.provider, added.mode === 'new' ? savedValue<DraftPicks>('draft-permission:' + key) : undefined);
      setNewNext(added.mode === 'new');
      setForkNext(added.mode === 'fork');
    }
    if (added.images.length) setImages(list => [...list, ...added.images.map(image => ({ ...image, id: nextId(list) }))]);
  }, gone => {
    // Sent (or cleared) in another window: it must not go out a second time from here.
    if (menuDraft.current) {
      if (menuDraft.current.text === gone.text) menuDraft.current = { text: '', start: 0, end: 0 };
    } else setText(current => current === gone.text ? '' : current);
    setImages(list => list.filter(image => !gone.images.some(sent => sent.path === image.path)));
  }), [key, session.provider]);
  // While a command is typed over the draft (+ menu), the draft itself is what to keep.
  const draftToKeep = (typed: string) => !menuDraft.current ? typed
    : /^[/!]/.test(typed) ? menuDraft.current.text : joinMoved(menuDraft.current.text, typed);
  useEffect(() => { saveDraft(key, draftToKeep(text), images); }, [key, text, images]);
  /** The queue's mode as all windows know it: only a change made here is written. */
  const sharedMode = useRef(queuedBefore);
  const shareQueueMode = (mode: 'new' | 'fork' | null) => { sharedMode.current = mode; saveQueueMode(key, mode); };
  // At once: the queue is checked against what is stored (see `syncQueueMode`).
  useLayoutEffect(() => { if (sharedMode.current !== queueMode) shareQueueMode(queueMode); }, [key, queueMode]);
  const draftMode: 'new' | 'fork' | null = modeFromQueue ? null : newNext ? 'new' : forkNext ? 'fork' : null;
  // The key came late: what was saved before is known only now (`keyCame`).
  const [keyCame, setKeyCame] = useState(0);
  useEffect(() => saveDraftMode(key, draftMode), [key, draftMode, keyCame]);
  const { draft: pickedPermission, inherited: inheritedPermission } = draftPermission;
  useEffect(() => {
    if (!newNext) saveValue('draft-permission:' + key);
    // Nothing yet: the choices are still loading.
    else if (pickedPermission) saveValue('draft-permission:' + key, { picked: pickedPermission, inherited: inheritedPermission });
  }, [key, newNext, pickedPermission, inheritedPermission, keyCame]);
  // Without its mode the draft would go elsewhere after a restart, and a start repeated
  // then without its request id could run twice.
  const [draftUnsaved, modeUnsaved, permissionUnsaved, startUnsaved] = [useUnsaved('draft:' + key), useUnsaved('draft-mode:' + key), useUnsaved('draft-permission:' + key), useUnsaved('start:' + key)];
  const unsaved = draftUnsaved || modeUnsaved || permissionUnsaved || startUnsaved;
  const goWindow = useFocusWindow(session, setNotice);
  const models = useModelCatalog('shared', phoneActive && phoneReady);
  const { meta, update } = useSessionMeta();
  const m = meta[key] ?? {};

  const managed = Boolean(session.managed) || activeRun;
  const liveRunning = useLiveSelect(feed, selRunning);
  const running = canStopTurn(managed, session.root_status ?? session.status, liveRunning);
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
  const locked = (needs && session.needs?.tool !== 'request_user_input_async') || !phoneReady;
  const appKey = writerLabelKey(session.writer_app);
  const app = appKey ? t(appKey) : (session.writer_app as string);
  // Why the box is closed, and what to do about it (a bare "can't send" says neither).
  // A Claude Code hook request is shown as a card in the pane (not on a phone), so the
  // box points there instead of at the other app's window.
  const hookList = useSyncExternalStore(approvalList.subscribe, approvalList.get, approvalList.get);
  const paneHookAsk = !phoneMode() && hookAsksFor(hookList, session.provider, session.id).length > 0;
  const lockedReason = asks.length > 0 || paneHookAsk ? t('composer.phLockedAsk')
    : needs && !session.managed ? t('composer.phLockedWindow', { app }) : needs ? t('composer.phLockedAsk') : t('composer.phLocked');

  // A phone cannot run shell commands on the computer (not in its allow-list).
  const onPhone = phoneMode();
  const bash = !onPhone && text.startsWith('!');
  const slashQuery = !bash && /^\/\S*$/.test(text) ? text.slice(1).toLowerCase() : null;

  // Models and efforts this agent offers; the chosen one, else what the session last used.
  const list = (models ? models[session.provider] : null) ?? null;
  // What the session reports running with (its transcript), read as the picker lists it.
  const fromSession = sessionPick(list, session.provider, session.model, session.effort);
  const model = m.model || fromSession.model || list?.default_model || '';
  const effort = m.effort || fromSession.effort || list?.default_effort || '';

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
  const { settings: appSettings, setPhoneShared } = useSettings();
  const localSessionsOnly = appSettings.privacy.localSessionsOnly;
  const phoneKey = `${session.provider}:${session.id}`;
  const phoneShared = (appSettings.phoneSessions ?? []).includes(phoneKey);
  /** `/phone`: share this session with a paired phone (local session mode), or stop. */
  const togglePhone = () => {
    void sharePhone({ key: phoneKey, shared: phoneShared, save: setPhoneShared,
      done: (text) => setNotice({ tone: 'ok', text: t(text) }),
      failed: (e) => setNotice({ tone: 'error', text: e instanceof ApiError && e.field === 'phoneSessions'
        ? t('composer.phoneLimit') : t('set.saveError', { msg: errorText(t, e) }) }) });
  };
  const wantCommands = text.startsWith('/');
  useEffect(() => {
    setCommands(null);
    if (!wantCommands || !phoneActive || !phoneReady) return;
    let active = true;
    api.getCommands(session.provider, session.cwd, session.id).then(
      (list) => { if (active) setCommands(list); },
      () => { if (active) setCommands([]); },
    );
    return () => { active = false; };
  }, [wantCommands, phoneActive, phoneReady, session.provider, session.cwd, session.id, localSessionsOnly]);
  const handoffTo = handoffTargets(session.provider, appSettings.providers);
  // Local session mode: a phone reaches only the shared sessions; the desktop refuses a
  // new one, and a branch (a new, unshared session) could not be read back.
  const canNew = !(onPhone && localSessionsOnly);
  const canFork = canNew && session.provider !== 'antigravity';
  const appNames = ['model', 'effort', ...(canNew ? ['new'] : []), 'stop', 'pwd', 'rename', 'context', 'recap'];
  if (handoff) appNames.push('handoff');
  if (canFork) appNames.push('fork');
  const phoneLab = !onPhone && appSettings.labs?.phone === true;
  if (phoneLab) appNames.push('phone');
  // A phone may read the diff, summarise and set a Codex goal (the desktop's phone
  // allow-list); it has no terminal.
  const canCompact = managed && session.provider !== 'antigravity';
  appNames.push('review', 'diff');
  if (!onPhone) appNames.push('terminal');
  if (session.provider === 'codex') appNames.push('goal');
  if (canCompact) appNames.push('compact');
  const localCommands: SlashCommand[] = appNames.map(name => ({ name, kind: 'app', scope: 'app', description: '', insert: '' }));
  const catalog = [...localCommands, ...(commands ?? []).filter(c => !appNames.includes(c.name) &&
    c.kind !== 'app' && (!onPhone || c.kind !== 'native'))];
  // The name typed in full, then those that begin with it: Enter picks the first one.
  const slashRank = (name: string, query: string) => name === query ? 0 : name.startsWith(query) ? 1 : 2;
  const shown =
    slashQuery === null
      ? []
      : catalog
          // `/handoff` still runs when typed; the footer's agent marks are the visible way.
          .filter((c) => c.name !== 'handoff' && c.name.toLowerCase().includes(slashQuery))
          .sort((a, b) => slashRank(a.name.toLowerCase(), slashQuery) - slashRank(b.name.toLowerCase(), slashQuery));
  const activeSlash = Math.min(slashAt, shown.length - 1);
  useEffect(() => setSlashAt(0), [slashQuery]);
  useEffect(() => {
    if (activeSlash >= 0) document.getElementById(`${slashId}-${activeSlash}`)?.scrollIntoView({ block: 'nearest' });
  }, [slashId, activeSlash]);

  const fail = (e: unknown) =>
    setNotice({ tone: 'error', text: isNotShared(e) ? t('phoneApp.notShared') : t('composer.sendError', { msg: errorText(t, e) }) });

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
      (e: unknown) => setRuns((r) => r.map((x) => (x.id === id ? { ...x, error: errorText(t, e) } : x))),
    );
  };

  /** What goes to the agent: shell output first (if any), the typed text, then images. */
  const withContext = (prompt: string) => {
    const ctx = shellContext(runs);
    const withShell = ctx ? `${ctx}\n\n${prompt}` : prompt;
    const pics = attachmentLines(images.map((i) => i.path));
    return pics ? `${withShell}\n\n${pics}`.trim() : withShell;
  };
  const addFiles = (files: File[], directory = false) => {
    if (locked) return;
    attachFiles(files, { draft: key, shown: () => shownKey.current === key, directory, onPhone, current: () => imageSlots.current, update: setImages,
      fail: text => setNotice({ tone: 'error', text }), t });
  };
  useImperativeHandle(fileDrop, () => ({ enabled: !locked, add: addFiles }));
  // An empty one was chosen too (default, standard speed): the session keeps what it runs
  // with until told.
  const choice = { model: m.model ?? undefined, effort: m.effort ?? undefined, fast: m.fast ?? undefined };
  const shellBusy = runs.some((r) => !r.result && r.error === null);

  const waitingForTurn = Boolean(handoffBlocked || running || (!session.managed && activeRun) || session.status === 'running' || compacting || requestCompact);
  /** `at`: when it was written, for one that comes to the queue later than that. */
  const saveToQueue = (work: Parameters<typeof enqueue>[1], at?: number) => {
    if (enqueue(key, work, MOCK, { at })) return true;
    void prepareRecovery();
    setNotice({ tone: 'error', text: t('composer.queueUnsaved') });
    return false;
  };
  const acceptsTurnInput = Boolean(session.managed) && (session.provider === 'codex' || session.provider === 'claude')
    && !compacting && !requestCompact && !stopping && !forkNext && !newNext;
  const autoFollowUp = acceptsTurnInput && !text.trimStart().startsWith('/') && !bash;
  const queueAction = queue.length > 0 || (!autoFollowUp && (waitingForTurn || busy));
  const shouldQueue = () => waitingForTurn || busy || sendLock.current || queueEntries(key).length > 0;
  const alreadySending = () => {
    const pending = delivering.get(key);
    return pending && sameDraft(pending, { text, images });
  };
  const send = (override?: string, queued?: Extract<QueueEntry, { kind: 'message' }>, mode: 'auto' | 'now' = 'auto', onTaken?: () => void) => {
    if (override === undefined && alreadySending()) return;
    const immediate = mode === 'now';
    // A queued message follows a `/fork` or `/new` queued before it, never a mode the
    // draft has switched on since (that would send it to another session).
    const queuedMode = override === undefined ? sharedQueueMode(key, queueMode) : queued && !immediate ? queueMode : null;
    const raw = (override ?? text).trim();
    if ((!raw && (override !== undefined || images.length === 0)) || locked || (override === undefined && attaching > 0)) return;
    if (override === undefined && bash) {
      const command = raw.slice(1).trim();
      if (command && !busy && !sendLock.current) runShell(command);
      return;
    }
    if (override === undefined && shellBusy) return;
    if (override === undefined && !newNext && raw.startsWith('/')) {
      const match = /^\/([^\s]+)(?:\s+([\s\S]*))?$/.exec(raw);
      if (match) {
        const [, name, args = ''] = match;
        const action = catalog.find(c => c.name === name);
        if (action?.kind === 'app' || action?.kind === 'native') {
          pick(action, args);
          return;
        }
        if (!commands) return;
      }
    }
    const draftFork = draftMode === 'fork' || (queuedMode === 'fork' && !queueEntries(key).some(row => row.kind === 'message'));
    const payload: Parameters<typeof api.sendPrompt>[0] = queued ? { ...queued.payload, ...(queuedMode === 'fork' ? { fork: true, route: undefined } : {}) } : {
      provider: session.provider,
      session_id: session.id,
      cwd: session.cwd,
      prompt: override === undefined ? withContext(raw) : raw,
      ...choice,
      ...((override === undefined && draftFork) || takeOver ? { fork: true } : live ? { route: 'live' as const } : {}),
    };
    const starting = newNext && (queued ? queuedMode === 'new' : override === undefined);
    if (!canNew && (starting || payload.fork)) {
      const error = new ApiError(403, 'local_session_creation');
      if (queued) throw error;
      return fail(error);
    }
    if (starting) return startNew(queued);
    // A follow-up to a running Codex / Claude turn the queue would only join at once:
    // send it straight away instead of flashing it through the queue.
    const joinDirectly = !immediate && !queued && autoFollowUp && running && queueReady && !handoffBlocked
      && !busy && !shellBusy && !sendLock.current && queueEntries(key).length === 0
      && canJoinRunningTurn({ kind: 'message', text: raw || payload.prompt, payload, joinTurn: true });
    if (!immediate && !joinDirectly && !queued && shouldQueue()) {
      if (!saveToQueue({ kind: 'message', text: raw || payload.prompt, payload, joinTurn: acceptsTurnInput })) return;
      onTaken?.();
      if (override === undefined) {
        draftSent(key, text, images);
        // Typed over a draft (+ menu): the draft comes back.
        finishMenu();
        setImages(() => []);
        setRuns([]);
        setForkNext(false);
      }
      return;
    }
    // "Join now" is the user's word: the running turn's settings are fine. So is "End tasks
    // and send" for what runs in the background.
    if (immediate && session.provider === 'claude') {
      if (waitingForTurn) payload.join = true;
      else if (waitsForTasks(queued)) payload.end_tasks = true;
    }
    // Ahead of anything queued while it is on its way, also in the same millisecond.
    const sentAt = Date.now() - 1;
    // On screen at once; the composer is free for the next message.
    const pendingId = outbox.add(raw || payload.prompt, payload.prompt, queued?.id, payload.fork, Boolean(queued) && !immediate);
    onTaken?.();
    if (raw) sentHere.current = [...sentHere.current, raw].slice(-50);
    recall.current = -1;
    // Antigravity can hand the prompt to the clipboard. Keep the original draft
    // until the server confirms delivery, including any attached images.
    const receipt = outbox.receipt?.(pendingId);
    const localCopyMissing = Boolean(receipt && !hasRecoveryRow(key, receipt.id));
    const holdDraft = session.provider === 'antigravity' || localCopyMissing;
    setHeld(holdDraft);
    const submittedMenu = menuDraft.current;
    const clearSubmitted = () => {
      if (override !== undefined) return;
      // Confirmed after the pane moved on to another session: forget the saved copy too.
      draftSent(key, text, images);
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
    if (!holdDraft) clearSubmitted();
    if (override === undefined && draftMode === 'fork') saveDraftMode(key, null);
    if (override === undefined || queuedMode === 'fork') setForkNext(false);
    if (queuedMode === 'fork') { setModeFromQueue(false); shareQueueMode(null); }
    setNotice(null);
    let manualPaste = false;
    // Still held by its queue entry (not by a Retry after that).
    let inQueue = Boolean(queued);
    let waits: Dispatched;
    const deliver = () => {
      if (sendLock.current) {
        outbox.failed(pendingId, t('composer.resendDraft'), deliver);
        return;
      }
      sendLock.current = true;
      setBusy(true);
      return api
        .sendPrompt({ ...payload, ...(!onPhone && receipt ? { receipt } : {}) })
        .then((r) => {
          if (!r.ok) throw new Error(r.hint || t('composer.focusFail'));
          const target = deliveredTo(session, r);
          if (!target) {
            outbox.discard(pendingId);
            // Any agent can end up handed to its app (no CLI found): give the cleared draft back.
            if (override === undefined && !holdDraft) restoreSubmitted();
            if (queued) { manualPaste = true; return; }
            const cli = session.provider === 'antigravity' ? 'agy' : session.provider;
            setNotice({ tone: 'ok', text: `${t('composer.manualPaste')} ${cliMissingText(t, cli)}` });
            return;
          }
          if (holdDraft) clearSubmitted();
          // Transfer the pending message before switching: the source pane
          // can unmount and the target must show it from its very first render.
          outbox.sent(pendingId, sessionKey(target));
          if (target.id !== session.id) {
            // As for a new session: the branch goes on with what it was started with.
            const chosen = startChoice({ model: payload.model, effort: payload.effort, fast: payload.fast });
            if (chosen) update(sessionKey(target), chosen);
            onSwitch(target);
          }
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
          if (e instanceof ApiError && e.status === 413) {
            if (override === undefined) restoreSubmitted();
            outbox.failed(pendingId, t('composer.tooLong'), deliver);
            setNotice({ tone: 'error', text: t('composer.tooLong') });
            if (queued) throw e;
            return;
          }
          // The running turn has other settings, or cannot take what was told to join it:
          // the message starts the next turn. Or it would end background tasks: it waits
          // for them, or until the user says so.
          const tasks = isBackgroundTasks(e);
          const differs = tasks || isTurnSettings(e);
          if (!differs) fail(e);
          if (inQueue && (differs || (immediate && dispatch.current.waitingForTurn && isRefusedSend(e)))) {
            outbox.discard(pendingId);
            waits = tasks ? 'tasks' : 'wait';
            return;
          }
          if (differs) {
            if (saveToQueue({ kind: 'message', text: raw || payload.prompt, payload, joinTurn: false, ...(tasks ? { tasks } : {}) }, sentAt)) {
              if (holdDraft) clearSubmitted();
              outbox.discard(pendingId);
            } else outbox.failed(pendingId, t('composer.queueUnsaved'), deliver);
            return;
          }
          // Nothing went out: the draft comes back, unless another one was begun meanwhile.
          if (isAttachmentMissing(e) && override === undefined && mounted.current
            && ['', text].includes(input.current?.value ?? '') && imageSlots.current.every(image => images.includes(image))) {
            restoreSubmitted();
            if (draftFork) setForkNext(true);
            outbox.discard(pendingId);
            return;
          }
          // The failed message (with Retry) holds it now, as for the other agents.
          if (holdDraft && !localCopyMissing) clearSubmitted();
          if (isAttachmentMissing(e)) outbox.failed(pendingId, errorText(t, e));
          else if (isRefusedSend(e)) outbox.failed(pendingId, errorText(t, e), deliver);
          else if (receipt && outbox.uncertain) outbox.uncertain(pendingId);
          else outbox.failed(pendingId, e instanceof Error ? e.message : String(e), deliver);
        })
        .finally(() => { inQueue = false; setHeld(false); sendLock.current = false; setBusy(false); });
    };
    const done = Promise.resolve(deliver());
    if (holdDraft && override === undefined) delivering.set(key, { text, images, done });
    return done.then((): Dispatched => {
      if (delivering.get(key)?.done === done) delivering.delete(key);
      if (manualPaste) throw new Error(t('composer.manualPaste'));
      return waits;
    });
  };

  const beginNew = (fromQueue = false) => {
    if (!phoneReady) return;
    if (!newNext) draftPermission.reset(session.provider);
    setForkNext(false);
    setNewNext(true);
    setModeFromQueue(fromQueue);
    // Before the queue drops the command: a window closed now must not lose it.
    if (fromQueue) shareQueueMode('new');
    setNotice({ tone: 'ok', text: t('composer.newHint') });
    input.current?.focus();
  };

  const startNew = (queued?: Extract<QueueEntry, { kind: 'message' }>) => {
    if (!phoneReady) return;
    const prompt = queued?.payload.prompt ?? text.trim();
    if ((!prompt && images.length === 0) || (!queued && bash) || !draftPermission.ready) return;
    if (busy || sendLock.current || shellBusy || (!queued && attaching > 0)) return;
    sendLock.current = true;
    setBusy(true);
    const options = queued ? { model: queued.payload.model, effort: queued.payload.effort, fast: queued.payload.fast } : choice;
    return startSession(key + (queued ? ':' + queued.id : ''), { provider: session.provider, cwd: session.cwd, prompt: queued ? prompt : withContext(prompt), ...options, permission: draftPermission.picks }, queued && t('common.unsaved'))
      .then((r) => {
        if (!queued) {
          // This composer is replaced below, before its own save would run.
          draftSent(key, text, images);
          setText((current) => current === text ? '' : current);
          setRuns((current) => current.filter((run) => !runs.includes(run)));
          setImages((current) => current.filter((image) => !images.includes(image)));
        }
        setNewNext(false);
        setModeFromQueue(false);
        // `onSwitch` replaces this composer before its own save would run.
        shareQueueMode(null);
        saveDraftMode(key, null);
        saveValue('draft-permission:' + key);
        // Known at once (Claude): show the new conversation here, keeping the chosen model.
        const chosen = startChoice(options);
        if (r.session_id && chosen) update(sessionKey({ provider: session.provider, id: r.session_id }), chosen);
        if (r.session_id) onSwitch({ provider: session.provider, id: r.session_id });
        else setNotice({ tone: 'ok', text: t('composer.newStarted') });
        refreshBoard();
      }, error => { fail(error); if (queued) throw error; })
      .finally(() => { sendLock.current = false; setBusy(false); });
  };

  const stop = () => {
    if (stopLock.current) return;
    stopLock.current = true;
    setStopping(true);
    api.stopRun(session.provider, session.id).then(
      (r) => { if (r.ok && r.stopped) outbox.interrupt?.(); setNotice(r.ok ? { tone: 'ok', text: r.stopped ? t('composer.stopped') : t('composer.notRunning') } : { tone: 'error', text: t('composer.stopFailed') }); },
      fail,
    ).finally(() => { stopLock.current = false; setStopping(false); refreshBoard(); });
  };

  /** Asked about before it runs. `typed`: the `/handoff` command it came from. */
  const [handingOff, setHandingOff] = useState<{ target: BoardProvider; asked: string[]; typed?: SlashCommand } | null>(null);
  const runHandoff = (target: BoardProvider, asked?: string[]) => {
    if (!handoff || sendLock.current) return;
    sendLock.current = true;
    setBusy(true);
    // `handoff` also moves what was queued behind it to the new session.
    return handoff(target, asked).then(() => undefined).finally(() => { sendLock.current = false; setBusy(false); });
  };

  const pick = (c: SlashCommand, args = '', deferred = false) => {
    // Asked first, and only then done or queued: it gives the conversation to another provider.
    const target = c.kind === 'app' && c.name === 'handoff' ? args.trim().toLowerCase().replace(/^gemini$/, 'antigravity') as BoardProvider : undefined;
    if (!deferred && target) {
      // One that cannot run is not queued either: it could later, and nobody would ask.
      if (handoff && handoffTo.includes(target)) setHandingOff({ target, asked: waitingIds(key), typed: c });
      else setNotice({ tone: 'error', text: t('composer.handoffUsage') });
      return;
    }
    const needsArgs = c.kind === 'app' && !args.trim() && ['rename', 'handoff'].includes(c.name);
    if (!deferred && !needsArgs && (c.kind === 'app' || c.kind === 'native') && c.name !== 'stop' && c.name !== 'phone' && shouldQueue()) {
      if (!saveToQueue({ kind: 'command', text: '/' + c.name + (args ? ' ' + args : ''), command: c, args })) return;
      finishMenu();
      return;
    }
    // A deferred command must leave a newer, unsent draft alone.
    const finish = (value?: string) => { if (!deferred && (input.current?.value ?? text) === text) finishMenu(value); else if (value !== undefined) setText(current => current || value); };
    const failed = (error: unknown) => { fail(error); if (deferred) throw error; };
    if (c.kind === 'native') {
      finish();
      if (!onPhone && onNative) return onNative('/' + c.name + (args ? ' ' + args : ''), deferred);
      if (deferred) throw new Error(t('composer.resendDraft'));
      return;
    }
    if (c.kind === 'app') {
      if (c.name === 'rename') {
        if (!args.trim()) { finish('/rename '); input.current?.focus(); return; }
        const title = args.trim();
        update(key, { title });
        finish();
        setNotice({ tone: 'ok', text: title });
        return;
      }
      if (c.name === 'phone') {
        finish();
        togglePhone();
        return;
      }
      if (c.name === 'handoff') {
        if (!target) {
          finish('/handoff ');
          setNotice({ tone: 'ok', text: t('composer.handoffUsage') });
          input.current?.focus();
          return;
        }
        if (!handoff || handoffBlocked || !handoffTo.includes(target)) throw new Error(handoffBlocked ?? t('composer.handoffUsage'));
        return runHandoff(target)?.then(() => finish(), failed);
      }
      if (c.name === 'goal') {
        if (sendLock.current) return;
        const action = args.trim();
        if (action === 'edit') {
          return api.codexGoal(session.id, { action: 'get' }).then(r => {
            finish('/goal ' + (r.goal?.objective || ''));
            input.current?.focus();
          }, failed);
        }
        const command = action === '' ? { action: 'get' as const } :
          action === 'pause' || action === 'resume' || action === 'clear' ? { action } as const :
          { action: 'set' as const, objective: action };
        sendLock.current = true;
        setBusy(true);
        return api.codexGoal(session.id, command).then(r => {
          finish();
          setNotice({ tone: 'ok', text: r.goal?.objective ? [r.goal.status, r.goal.objective].filter(Boolean).join(' · ') : t('composer.goalEmpty') });
        }, failed).finally(() => { sendLock.current = false; setBusy(false); });
      }
      finish();
      if (c.name === 'pwd') setNotice({ tone: 'ok', text: session.cwd || t('composer.folderUnknown') });
      else if (c.name === 'context') {
        const ctx = session.context;
        setNotice({ tone: 'ok', text: ctx && ctx.window > 0 ? t('ctx.ring', {
          pct: Math.round(100 * ctx.used / ctx.window), used: fmtTokens(ctx.used), size: fmtTokens(ctx.window),
        }) : t('ctx.unknown') });
      } else if (c.name === 'recap') {
        const recent = events ?? [];
        const request = [...recent].reverse().find(event => event.kind === 'user')?.text.replace(/\s+/g, ' ').slice(0, 180);
        const files = new Set(recent.filter(event => event.kind === 'diff' && event.file).map(event => event.file));
        setNotice({ tone: 'ok', text: [request, t('composer.recapCounts', {
          files: files.size, errors: recent.filter(event => event.failed).length,
        })].filter(Boolean).join(' · ') });
      } else if (c.name === 'diff' || c.name === 'review') onPanel?.('review');
      else if (c.name === 'terminal') onPanel?.('terminal');
      else if (c.name === 'compact') return compactNow(deferred);
      else if (c.name === 'model' || c.name === 'effort') setCardOpen((n) => n + 1);
      else if (c.name === 'new') beginNew(deferred);
      else if (c.name === 'stop') stop();
      else if (c.name === 'fork') {
        if (deferred && bindQueuedFork(key)) return;
        setNewNext(false);
        setForkNext(true);
        setModeFromQueue(deferred);
        if (deferred) shareQueueMode('fork');
        input.current?.focus();
      }
      return;
    }
    finish(c.insert);
    input.current?.focus();
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
    if (e.key === 'Escape' && (menuDraft.current || slashQuery !== null)) {
      e.preventDefault();
      finishMenu();
      return;
    }
    const menuEnter = e.key === 'Enter' && !e.shiftKey && !e.altKey
      && (appSettings.sendKey === 'enter' || (!e.ctrlKey && !e.metaKey));
    if (menuEnter && slashQuery !== null && !commands && !appNames.includes(slashQuery)) {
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
      if (menuEnter || (e.key === 'Tab' && !e.shiftKey)) {
        e.preventDefault();
        pick(shown[activeSlash]);
        return;
      }
    }
    if (e.key === 'Tab' && offered && !e.shiftKey && !e.altKey && !e.metaKey && !e.ctrlKey) {
      e.preventDefault();
      takeSuggestion();
      return;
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
    // Esc with nothing typed stops a turn this app runs.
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
    handleMessageEnter(e, bash ? 'enter' : appSettings.sendKey, send);
  };

  // A likely next message, offered while the box is empty; it is only filled in, never sent.
  const offered = suggestion && !text && images.length === 0 && runs.length === 0 && queue.length === 0
    && !running && !busy && !locked && !needs && !newNext && !forkNext ? suggestion : undefined;
  const takeSuggestion = () => {
    if (!offered) return;
    recall.current = -1;
    setText(offered);
    input.current?.focus();
  };

  const canStop = phoneReady && (running || (managed && needs));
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
  const compactNow = (deferred = false) => {
    if (compactLock.current || compacting || running || needs) return;
    compactLock.current = true;
    setRequestCompact(true);
    setNotice(null);
    return api.compactSession(session.provider, session.id).then(
      // What the session reports (summarising, done) says the rest; a notice would hide it.
      () => undefined,
      (e: unknown) => {
        const msg = e instanceof Error ? e.message : String(e);
        setNotice({ tone: 'error', text: msg === 'not_compacted' ? t('ctx.notCompacted') : errorText(t, e) });
        if (deferred) throw e;
      },
    ).finally(() => { compactLock.current = false; setRequestCompact(false); });
  };
  const plusItems: MenuItem[] = [
    { key: 'attach', label: t('composer.attach'), shortcut: 'i', disabled: locked || images.length >= MAX_ATTACHMENTS, onSelect: () => fileInput.current?.click() },
    { key: 'slash', label: t('composer.plusCommands'), shortcut: '/', disabled: locked, onSelect: () => prefill('/') },
    ...(onPhone ? [] : [{ key: 'bash', label: t('composer.plusShell'), shortcut: '!', disabled: locked, onSelect: () => prefill('!') }]),
    ...(list ? [{ key: 'model', label: t('composer.plusModel'), shortcut: 'm', onSelect: () => setCardOpen((n) => n + 1) }] : []),
    ...(canFork
      ? [{ key: 'fork', label: forkNext ? t('composer.forkOff') : t('composer.plusFork'), shortcut: 'b', disabled: locked, onSelect: () => { setNewNext(false); setModeFromQueue(false); setForkNext((v) => !v); input.current?.focus(); } }]
      : []),
    ...(canCompact
      ? [{ key: 'compact', label: t('ctx.compactNow'), shortcut: 'c', disabled: compacting || requestCompact || running || needs, onSelect: () => compactNow() }]
      : []),
    ...(phoneLab
      ? [{ key: 'phone', label: t(phoneShared ? 'composer.phoneUnshare' : 'composer.phoneShare'), onSelect: togglePhone }]
      : []),
    ...(canNew ? [{ key: 'new', separator: true, label: t('composer.new'), shortcut: 'n', disabled: !phoneReady || busy || shellBusy || attaching > 0, onSelect: () => beginNew() }] : []),
    ...(resume && !onPhone
      ? [{ key: 'resume', label: <span className="menu-text">{t('act.copyResume')}</span>, onSelect: () => void copyText(resume).then(() => setNotice({ tone: 'ok', text: t('act.copiedResume') }), () => setNotice({ tone: 'error', text: t('act.copyFailed') })) }]
      : []),
  ];

  const head = queue[0];
  // Entries the queue sends within a moment (the turn just ended) never show: the list
  // appears only for an item still waiting after QUEUE_SHOW_AFTER ms.
  const [shownAt, setShownAt] = useState(0);
  const youngest = queue.reduce((max, entry) => Math.max(max, entry.at), 0);
  const visibleQueue = queue.filter(entry => Math.max(shownAt, Date.now()) - entry.at >= QUEUE_SHOW_AFTER);
  useEffect(() => {
    if (!youngest) return;
    const wait = youngest + QUEUE_SHOW_AFTER - Date.now();
    if (wait <= 0) return;
    const timer = window.setTimeout(() => setShownAt(Date.now()), wait);
    return () => clearTimeout(timer);
  }, [youngest]);
  // A draft's own branch / new-session mode does not apply to the queue (see `send`).
  const queueTakesMode = modeFromQueue && (forkNext || newNext);
  const joinHead = Boolean(session.managed) && (session.provider === 'codex' || session.provider === 'claude')
    && !compacting && !requestCompact && !stopping && !queueTakesMode && Boolean(head && canJoinRunningTurn(head));
  const queueBlocked = !queueReady || locked || busy || shellBusy || (waitingForTurn && !joinHead) || (newNext && modeFromQueue && queue[0]?.kind === 'message' && !draftPermission.ready);
  const canSendNow = queueReady && !locked && !busy && !compacting && !requestCompact;
  const now = { blocked: queueBlocked, joinHead, waitingForTurn, canSendNow, send, pick, queueMode, draftMode, picked: pickedPermission, inherited: inheritedPermission };
  const dispatch = useRef(now);
  dispatch.current = now;
  /** The draft's own mode, put aside while the queue's applies. */
  const heldMode = useRef<{ mode: 'new' | 'fork'; permission: DraftPicks } | null>(null);
  /** Takes over the queue's mode, and what the new session may do, from the window that set
   * them. `false`: they were different here, so nothing may be sent before the next render. */
  const syncQueueMode = (): boolean => {
    const own = dispatch.current;
    const mode = sharedQueueMode(key, own.queueMode);
    const slot = 'draft-permission:' + key;
    const permission = mode === 'new' && !isUnsaved(slot) ? savedValue<DraftPicks>(slot) : undefined;
    const picksDiffer = Boolean(permission?.picked && own.picked && !jsonEqual(permission.picked, own.picked));
    if (mode === own.queueMode && !picksDiffer) return true;
    if (mode === 'new') resetPermission.current(session.provider, permission);
    if (mode === own.queueMode) return false;
    sharedMode.current = mode;
    if (mode && own.draftMode) heldMode.current = { mode: own.draftMode, permission: { picked: own.picked, inherited: own.inherited } };
    // The mode this window's draft had comes back with it.
    const held = mode || !input.current?.value ? null : heldMode.current;
    if (!mode) heldMode.current = null;
    if (held?.mode === 'new') resetPermission.current(session.provider, held.permission);
    setModeFromQueue(mode !== null);
    setNewNext((mode ?? held?.mode) === 'new');
    setForkNext((mode ?? held?.mode) === 'fork');
    return false;
  };
  const syncMode = useRef(syncQueueMode);
  syncMode.current = syncQueueMode;
  useEffect(() => {
    if (savedQueueMode(key) !== 'fork' || !bindQueuedFork(key)) return;
    saveQueueMode(key, null);
    syncMode.current();
  }, [key, queue, queueMode]);
  useEffect(() => {
    const changed = (e: StorageEvent) => {
      if (!e.key || e.key === savedValueKey('queue-mode:' + key) || e.key === savedValueKey('draft-permission:' + key)) syncMode.current();
    };
    window.addEventListener('storage', changed);
    const stopWaiting = onRecoveryKey(() => {
      const mode = savedDraftMode(key);
      // Text written here meanwhile stays in this session, as shown.
      if (syncMode.current() && mode && !input.current?.value && !dispatch.current.draftMode && !dispatch.current.queueMode) {
        if (mode === 'new') resetPermission.current(session.provider, savedValue<DraftPicks>('draft-permission:' + key));
        setNewNext(mode === 'new');
        setForkNext(mode === 'fork');
      }
      setKeyCame(n => n + 1);
    });
    return () => { window.removeEventListener('storage', changed); stopWaiting(); };
  }, [key, session.provider]);
  const mounted = useRef(false);
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);
  const sendWaitingMessage = (id: string) =>
    sendQueuedNow(key, id, () => mounted.current && dispatch.current.canSendNow && !sendLock.current,
      async entry => dispatch.current.send(entry.text, entry, 'now')).catch(fail);
  // What the queue waits for, and what "send now" does for an item, in words.
  const headWait = head ? queueWait({
    head, executing: queueExecuting(head.id), joinNow: joinHead && running, ready: queueReady, locked, running,
    pendingMessages: handoffBlocked === t('handover.messages'), childRunning: handoffBlocked === t('handover.child'),
    waitingForTurn: waitingForTurn || busy || shellBusy,
  }) : 'next';
  const sendNowText = (entry: Extract<QueueEntry, { kind: 'message' }>) =>
    !waitingForTurn ? waitsForTasks(entry) ? { label: t('composer.queueEndTasks'), title: t('composer.queueEndTasksTip') }
      : { label: t('composer.sendNow'), title: t('composer.sendNowTip') }
      : session.provider === 'antigravity' ? { label: t('composer.sendNow'), title: t('composer.sendNowAgyTip') }
        : session.managed && canJoinRunningTurn({ ...entry, joinTurn: true })
          ? { label: t('composer.queueJoinNow'), title: t('composer.queueJoinNowTip') }
          : { label: t('composer.sendNow'), title: t('composer.sendNowTip') };
  useEffect(() => {
    if (!head || head.phase !== 'waiting' || queueBlocked) return;
    let active = true;
    let checking = false;
    const abort = new AbortController();
    const check = async () => {
      if (checking || !active) return;
      checking = true;
      try {
        await dispatchHead(key, head.id, async () => {
          if (!active || dispatch.current.blocked || sendLock.current) return false;
          try {
            const snap = await api.liveSnapshot(session.provider, session.id, abort.signal);
            if (snap.compacting || snap.approvals?.length) return false;
            if (snap.background_tasks && waitsForTasks(queueEntries(key)[0])) return false;
            if (snap.running ? !dispatch.current.joinHead : dispatch.current.waitingForTurn) return false;
          } catch (error) {
            if (dispatch.current.waitingForTurn || !(error instanceof ApiError && error.status === 404)) return false;
          }
          return active && syncMode.current() && !dispatch.current.blocked && !sendLock.current;
        }, async entry => {
          if (entry.kind === 'command' && entry.foreign) throw new Error(t('composer.otherAgentCommand', { command: entry.text }));
          if (entry.kind === 'command' && entry.command.name === 'handoff' && !entry.agreed) throw new Error(t('composer.handoffNotAgreed'));
          if (entry.unasked) throw new Error(t('composer.unaskedMessage'));
          if (entry.kind === 'command') await dispatch.current.pick(entry.command, entry.args, true);
          else return dispatch.current.send(entry.text, entry);
        });
      } catch (e) { if (!abort.signal.aborted || queueEntries(key)[0]?.id === head.id) fail(e); }
      finally { checking = false; }
    };
    void check();
    const timer = window.setInterval(check, 2000);
    return () => { active = false; abort.abort(); clearInterval(timer); };
  }, [head?.id, head?.phase, key, queueBlocked, joinHead, waitingForTurn, session.provider, session.id]);

  const scopeLabel = (c: SlashCommand) =>
    c.kind === 'native' ? 'CLI' : c.scope === 'session' ? t('composer.scopeSession') : c.scope === 'project' ? t('composer.scopeProject') : c.scope === 'user' ? t('composer.scopeUser') : t('composer.scopeApp');
  return (
    <div className="composer">
      <div className="composer-context">
        {visibleQueue.length > 0 && head && <div className="composer-queue">
          <strong>{t('composer.waitingCount', { n: visibleQueue.length })}</strong>
          <small className="queue-status" role="status">{t(`composer.queueWait.${headWait}` as TKey)}</small>
          <ol>{visibleQueue.map(entry => <li key={entry.id}>
            <span className="queue-message" title={entry.text}>{entry.text}</span>
            {entry.kind === 'message' && entry.phase === 'waiting' && (() => {
              const now = sendNowText(entry);
              return <button type="button" className="link-btn" title={now.title} disabled={!canSendNow} onClick={() => void sendWaitingMessage(entry.id)}>{now.label}</button>;
            })()}
            {entry.phase === 'claimed' && !queueExecuting(entry.id) && <small title={t('composer.queueWait.check')}>{t('composer.queueClaimed')}</small>}
            {entry.phase === 'claimed' && !queueExecuting(entry.id) && <button type="button" className="link-btn" title={t('composer.queueRetryTip')} onClick={() => void changeQueued(key, entry.id, true)}>{t('common.retry')}</button>}
            <IconButton label={t('composer.queueRemove')} disabled={queueExecuting(entry.id)} onClick={() => void changeQueued(key, entry.id)}><X size={12} /></IconButton>
          </li>)}</ol>
        </div>}
        {session.managed && session.writer_app && (
          <p className="takeover-note">{t('composer.sharedWriterNote', { app })}</p>
        )}
        {external && session.provider === 'codex' && !localSessionsOnly && !session.queue_unavailable
          && queueReady && !locked && !needs && !newNext && !forkNext && !bash && (
          <p className="takeover-note">{t('composer.codexQueueNote', { app })}</p>
        )}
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
                <Button type="button" variant="primary" onClick={goWindow}>{t('composer.openWindow')}</Button>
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
                  <IconButton
                    label={t('composer.shellDiscard')}
                    onClick={() => setRuns((x) => x.filter((y) => y.id !== r.id))}
                  >
                    <X size={14} aria-hidden="true" />
                  </IconButton>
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
        {unsaved && <p className="inline-error small" role="status">{t('common.unsaved')}</p>}
        {images.length > 0 && <DraftAttachments images={images} remove={id => setImages(list => list.filter(i => i.id !== id))} />}
      </div>
      <div className={`composer-box${locked ? ' locked' : ''}${bash ? ' bash' : ''}`}>
        {shown.length > 0 && (
          <ul id={slashId} className="slash-list" role="listbox" aria-label={t('composer.plusCommands')}>
            {shown.map((c, i) => (
              <li key={`${c.kind}:${c.name}`} role="presentation">
                <button
                  type="button"
                  id={`${slashId}-${i}`}
                  role="option"
                  tabIndex={-1}
                  aria-selected={i === activeSlash}
                  className={i === activeSlash ? 'active' : undefined}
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
        {slashQuery !== null && commands && shown.length === 0 && <EmptyState className="slash-empty muted small">{t('composer.slashEmpty')}</EmptyState>}
        <div className="plus-wrap">
          <IconButton
            label={t('composer.plus')}
            aria-haspopup="menu"
            aria-expanded={plusOpen}
            onClick={() => setPlusOpen((v) => !v)}
          >
            <Plus size={16} aria-hidden="true" />
          </IconButton>
          {plusOpen && <Menu label={t('composer.plus')} up items={plusItems} onClose={() => setPlusOpen(false)} />}
        </div>
        <div className="composer-field">
          <textarea
            ref={input}
            aria-autocomplete={slashQuery !== null ? 'list' : undefined}
            aria-controls={shown.length ? slashId : undefined}
            aria-activedescendant={activeSlash >= 0 ? `${slashId}-${activeSlash}` : undefined}
            rows={1}
            value={bash ? text.slice(1) : text}
            disabled={locked}
            title={locked && phoneReady ? lockedReason : undefined}
            aria-label={t('composer.label', { title })}
            placeholder={
              // A space: the suggestion stands where the hint would.
              offered ? ' ' : !phoneReady ? t('phoneApp.connectToSend') : bash ? t('composer.phBash') : locked ? lockedReason
                : queueAction ? t('composer.phQueue', { key: SEND_KEYS[appSettings.sendKey].join('+') })
                : autoFollowUp && running ? t('composer.phJoin') : t('composer.phIdle')
            }
            onChange={(e) => {
              recall.current = -1;
              const next = bash ? `!${e.target.value}` : e.target.value;
              // The command from the + menu was deleted: back to the draft it was typed over.
              if (!next && menuDraft.current) { finishMenu(); return; }
              saveDraft(key, draftToKeep(next), images);
              setText(next);
            }}
            onKeyDown={onKeyDown}
            onPaste={(e) => {
              const files = Array.from(e.clipboardData.files);
              if (files.length > 0) {
                e.preventDefault();
                addFiles(files);
              }
            }}
          />
          {offered && (
            <div className="next-suggestion">
              <span className="next-suggestion-text" aria-hidden="true">{offered}</span>
              <button type="button" title={t('composer.suggestionUse')} onClick={takeSuggestion}>
                <span className="sr-only">{t('composer.suggestion')}: {offered}</span>
                <kbd aria-hidden="true">{onPhone ? t('composer.suggestionFill') : 'Tab'}</kbd>
              </button>
            </div>
          )}
        </div>
        <input
          ref={fileInput}
          type="file"
          accept={onPhone ? 'image/*' : undefined}
          multiple
          hidden
          onChange={(e) => {
            if (e.target.files) addFiles(Array.from(e.target.files));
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
        {/* Working and nothing typed: the send spot stops the turn.
            While busy, Enter and the send button queue the message (or join the turn where
            the provider supports it); each queued item has its own "send now". */}
        {canStop && (text.trim() || images.length > 0) && <IconButton className="icon-act btn-stop" label={t('composer.stop')} disabled={stopping} onClick={stop}><Square size={14} fill="currentColor" aria-hidden="true" /></IconButton>}
        {canStop && !text.trim() && images.length === 0 ? (
          <IconButton className="icon-act btn-send btn-stop" label={t('composer.stop')} disabled={stopping} onClick={stop}>
            <Square size={14} fill="currentColor" aria-hidden="true" />
          </IconButton>
        ) : (
          <IconButton
            className="icon-act btn-send"
            label={queueAction && !locked ? t('composer.queueSend') : t('composer.send')}
            disabled={locked || alreadySending() || (busy && (newNext || bash)) || (newNext && !draftPermission.ready) || attaching > 0 || (shellBusy && !bash) || ((!text.trim() || text.trim() === '!') && images.length === 0)}
            onClick={() => send()}
          >
            <CornerDownLeft size={18} aria-hidden="true" />
          </IconButton>
        )}
        {!bash && <VoiceInput key={key} field={input} disabled={locked || !phoneActive || (busy && (held || session.provider === 'antigravity'))} onText={(words) => setText((cur) => cur.trim() ? `${cur.trimEnd()} ${words}` : words)} />}
      </div>
      <ComposerFooter session={session} compacting={compacting || requestCompact}
        note={notice ?? (compacting
          ? { text: t('ctx.compacting') }
          : compacted && compacted.at > 0
            ? { text: t(compacted.auto ? 'ctx.doneAuto' : 'ctx.done', {
                sizes: compacted.before && compacted.after ? ` · ${fmtTokens(compacted.before)} → ${fmtTokens(compacted.after)}` : '',
              }) }
            : null)}
        agents={onAgent && <SessionAgents session={session} className="foot-agents" placement="above" onOpen={onAgent} />}
        model={list && <ModelCard
          list={list}
          sessionModel={session.model ? { id: fromSession.model, label: modelLabel(list, session.provider, session.model), raw: session.model } : undefined}
          current={{ model, effort, fast: m.fast ?? '' }}
          chosen={{ model: m.model ?? '', effort: m.effort ?? '', fast: m.fast ?? '' }}
          onChange={(next) => update(key, next)}
          onReset={() => update(key, { model: '', effort: '', fast: '' })}
          openSignal={cardOpen}
          handoff={handoff && handoffTo.length > 0 ? { current: session.provider, targets: handoffTo, blocked: handoffBlocked || (waitingForTurn ? t('handover.running') : undefined), onPick: target => setHandingOff({ target, asked: waitingIds(key) }) } : undefined}
        />}
        permissions={phoneActive && phoneReady && (newNext
          ? draftPermission.axes
            ? <PermissionMenu key="draft" provider={session.provider} axes={draftPermission.axes} picks={draftPermission.picks}
                disabled={busy} onPick={draftPermission.pick} />
            : <PermissionLoad failed={draftPermission.failed} retry={draftPermission.retry} />
          : !live && <PermissionBar provider={session.provider} sessionId={session.id} />)}
      />
      {handingOff && (
        <HandoffDialog session={session} target={handingOff.target} busy={busy}
          waiting={handingOff.asked.length} later={Boolean(handingOff.typed) && shouldQueue()}
          onClose={() => setHandingOff(null)}
          onConfirm={() => {
            const { target, asked, typed } = handingOff;
            if (typed && shouldQueue()) {
              if (saveToQueue({ kind: 'command', text: '/handoff ' + target, command: typed, args: target, agreed: true })) finishMenu();
              setHandingOff(null);
              return;
            }
            // The turn may have started (or a question come up) while the dialog was open.
            const blocked = handoffBlocked || (waitingForTurn ? t('handover.running') : undefined);
            if (blocked) {
              setHandingOff(null);
              setNotice({ tone: 'error', text: blocked });
              return;
            }
            if (typed) finishMenu();
            void runHandoff(target, asked)?.then(() => setHandingOff(null), (e: unknown) => { setHandingOff(null); fail(e); });
          }} />
      )}
    </div>
  );
});
