import { InlineError, Button, IconButton } from './common';
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react';
import { api, ApiError } from '../api';
import { forgetSetup, WorktreeSetup, worktreeErrors } from './Worktrees';
import type { WorktreeCreated, WorktreeListing } from '../types';
import { PermissionLoad, PermissionPicker, useDraftPermissions } from './PermissionModes';
import { phoneMode } from '../lib/phone';
import { enterAction, handleMessageEnter } from '../lib/sendKey';
import { useT } from '../i18n';
import type { BoardProvider } from '../types';
import { ArrowUp, CornerDownLeft, Paperclip, Settings2, X } from 'lucide-react';
import { newTerminalRef } from '../lib/terminals';
import { readDraft, sameDraft, saveDraft, receiveUploads, watchDraft, type DraftImage } from '../lib/composerDraft';
import { clearNewSessionDraft, draftFolder, draftPicks, finishNewSessionDraft, rememberPhoneDraft, starts, type StartResult } from '../lib/draftPane';
import { attachmentLines } from '../lib/attach';
import { attachFiles, nextId, MAX_ATTACHMENTS, useFileDrop } from '../lib/attachFiles';
import { errorText } from '../lib/apiError';
import { DraftAttachments } from './MessageImages';
import { isUnsaved, onRecoveryKey, savedValue, saveValue } from '../lib/recoveryStorage';
import { startSession } from '../lib/startSession';
import { useUnsaved } from '../lib/useUnsaved';
import type { LayoutPane } from '../types';
import type { PermPicks } from '../lib/perm';
import type { ModelPick } from './ModelCard';
import { AccountField, profileError, selectedAccount, useReadyAccounts } from './AccountProfile';
import { agentNames, FolderField, ModelFields, ProviderField } from './SessionFields';
import { VoiceInput } from './VoiceInput';
import { useModelCatalog } from './useModelCatalog';
import { defaultModelLabel, modelLabel, startChoice } from './ModelCard';
import { initialFolder, newSessionDefaults } from '../lib/newSessionDefaults';
import { useSessionMeta, useSettings } from '../state/app';
import { sessionKey } from '../lib/status';

// Browser Back can replace the form while its request is still in flight (see `starts`).
// No form was open when these ended (Settings, say): the draft's next form takes the result.
const settled = new Map<string, StartResult>();

interface DraftOptions {
  configuring: boolean;
  /** See `draftPicks`. */
  picked?: PermPicks;
  provider: BoardProvider;
  choice: ModelPick;
  cwd: string;
  terminal: boolean;
  useWorktree: boolean;
  branch: string;
  base: string;
  account: string | null;
  created: WorktreeCreated | null;
}

export function NewSessionPane({ draftId, index, folders, initialCwd, onClose, onOpen, initialProvider, focused, onFocus, style, enabled = true }: {
  draftId: string;
  /** Its place in the workspace layout, where sessions can be dropped on it. */
  index?: number;
  folders: string[];
  /** The folder of the session in view when this draft was opened (first choice for a new draft). */
  initialCwd?: string | null;
  onClose: () => void;
  onOpen: (ref: LayoutPane) => void;
  initialProvider: BoardProvider;
  focused: boolean;
  onFocus?: () => void;
  style?: CSSProperties;
  enabled?: boolean;
}) {
  const { t } = useT();
  const models = useModelCatalog('mount');
  const { update: updateMeta } = useSessionMeta();
  const { settings, meta: computer } = useSettings();
  const [saved, setSaved] = useState(() => savedValue<DraftOptions>('options:' + draftId));
  const edited = useRef<{ provider?: BoardProvider; choice?: Partial<ModelPick>; account?: string; picked?: PermPicks }>({});
  const providers = (['claude', 'codex', 'antigravity'] as const).filter(p => settings.providers[p]);
  const [initial] = useState(() => {
    const requested = saved?.provider ?? initialProvider;
    return newSessionDefaults(settings, providers.includes(requested) ? requested : providers[0] ?? requested);
  });
  const [provider, setProvider] = useState(initial.provider);
  const [choice, setChoice] = useState(saved?.provider === initial.provider ? saved.choice : initial.choice);
  const [fallback, setFallback] = useState(() => initialFolder(undefined, initialCwd ?? draftFolder(draftId), folders));
  const [folder, setFolder] = useState<string>();
  const cwd = folder ?? saved?.cwd ?? fallback;
  useEffect(() => {
    if (!fallback && folders[0]) setFallback(folders[0]);
  }, [folders, fallback]);
  const [restored] = useState(() => readDraft(draftId));
  const [prompt, setPrompt] = useState(restored?.text ?? '');
  // An upload ends whenever it does: it reads what is there then, not what was when it began.
  const imageSlots = useRef<DraftImage[]>(restored?.images ?? []);
  const latestPrompt = useRef(prompt);
  latestPrompt.current = prompt;
  const [images, showImages] = useState(imageSlots.current);
  const setImages = (list: DraftImage[]) => { imageSlots.current = list; showImages(list); };
  const uploading = images.some(image => !image.path);
  const hasContent = Boolean(prompt.trim() || images.length);
  // Without its request id a start repeated after a restart could run twice.
  const [draftUnsaved, optionsUnsaved, startUnsaved] = [useUnsaved('draft:' + draftId), useUnsaved('options:' + draftId), useUnsaved('start:' + draftId)];
  const unsaved = draftUnsaved || optionsUnsaved || startUnsaved;
  const input = useRef<HTMLTextAreaElement>(null);
  const promptNow = useRef(prompt);
  promptNow.current = prompt;
  const pane = useRef<HTMLElement>(null);
  const [showSettings, setConfiguring] = useState(saved?.configuring ?? true);
  const configuring = showSettings || (phoneMode() && !folders.includes(cwd));
  const [terminal, setTerminal] = useState(!phoneMode() && !hasContent && Boolean(saved?.terminal));
  const [busy, setBusy] = useState(() => starts.has(draftId));
  const [error, setError] = useState<string | null>(null);
  const [attachError, setAttachError] = useState('');
  const open = useRef(true);
  useEffect(() => {
    open.current = true;
    const stop = receiveUploads(draftId, image => {
      setImages([...imageSlots.current, { ...image, id: nextId(imageSlots.current) }]);
      saveDraft(draftId, latestPrompt.current, imageSlots.current);
    });
    return () => { open.current = false; stop(); };
  }, [draftId]);
  const problem = (e: unknown) => {
    const code = e instanceof Error ? e.message : String(e);
    if (worktreeErrors[code]) return t(worktreeErrors[code]);
    return code === 'credential_vault_disabled' ? profileError(t, code) : errorText(t, e);
  };
  const [started, setStarted] = useState(false);
  const [worktreeEdit, setUseWorktree] = useState<boolean>();
  const [branchEdit, setBranch] = useState<string>();
  const [baseEdit, setBase] = useState<string>();
  const useWorktree = worktreeEdit ?? saved?.useWorktree ?? false;
  const branch = branchEdit ?? saved?.branch ?? '';
  const base = baseEdit ?? saved?.base ?? '';
  const [repo, setRepo] = useState<WorktreeListing | null>(null);
  const [baseError, setBaseError] = useState('');
  const [created, setCreated] = useState<WorktreeCreated | null>(saved?.created ?? null);
  const [setupRunning, setSetupRunning] = useState(Boolean(saved?.created?.setup_job && !saved.created.setup_job.done));
  useEffect(() => {
    setRepo(null); setBaseError('');
    if (!useWorktree || !cwd || created) return;
    let live = true;
    api.getWorktrees(cwd).then(r => { if (live) setRepo(r); }, e => { if (live) setBaseError(problem(e)); });
    return () => { live = false; };
  }, [cwd, useWorktree, created]);
  const permission = useDraftPermissions(provider, true, draftPicks(saved, provider));
  // An empty override lets the execution server apply the account chosen in Account limits.
  const [pickedAccount, setAccount] = useState<string | null>(saved?.account ?? '');
  const readyList = useReadyAccounts(provider);
  const readyAccounts = readyList ?? [];
  const account = selectedAccount(readyAccounts, pickedAccount);
  // A branch name from the first words of the message until the user types one.
  const suggested = useMemo(() => slugBranch(prompt), [prompt]);
  const reloadDraft = () => {
    const draft = readDraft(draftId);
    if (draft?.text.trim() || draft?.images.length) setTerminal(false);
    setPrompt(draft?.text ?? '');
    setImages([...draft?.images ?? [], ...imageSlots.current.filter(image => !image.path)]);
  };
  useEffect(() => watchDraft(draftId, () => {
    if (!starts.has(draftId)) reloadDraft();
  }), [draftId]);
  const recoverOptions = () => {
    // saveWaiting won't overwrite an older copy with the open form's defaults.
    if (started || !isUnsaved('options:' + draftId)) return;
    const late = savedValue<DraftOptions>('options:' + draftId);
    if (!late) return;
    // Show the recovered destination even if the previous window had collapsed the form.
    setConfiguring(true);
    setSaved(created ? { ...late, cwd, useWorktree, branch, base, created } : late);
    const changed = edited.current;
    if (!created && folder === undefined && worktreeEdit === undefined && late.created && !terminal) {
      setCreated(late.created);
      setSetupRunning(Boolean(late.created.setup_job && !late.created.setup_job.done));
    }
    // A model, account or permission belongs to the provider it was picked for.
    if (!providers.includes(late.provider) || (changed.provider && changed.provider !== late.provider)) return;
    setProvider(late.provider);
    setChoice({ ...late.choice, ...changed.choice });
    setAccount(changed.account ?? late.account ?? '');
    const picks = draftPicks(late, late.provider);
    permission.reset(late.provider, changed.picked ? { ...picks, picked: { ...picks?.picked, ...changed.picked } } : picks);
  };
  useEffect(() => onRecoveryKey(() => {
    if (!starts.has(draftId)) recoverOptions();
  }), [draftId, settings.providers, created, started, terminal, folder, worktreeEdit, cwd, useWorktree, branch, base]);
  const emptyPhoneDraft = phoneMode() && !hasContent;
  useEffect(() => {
    if (emptyPhoneDraft) { clearNewSessionDraft(draftId); return; }
    if (phoneMode()) rememberPhoneDraft(draftId, provider);
    saveValue('options:' + draftId, { configuring, picked: permission.draft, permissions: permission.inherited, provider, choice, cwd, terminal, useWorktree, branch, base, account: pickedAccount, created });
  }, [draftId, saved, emptyPhoneDraft, configuring, permission.draft, provider, choice, cwd, terminal, useWorktree, branch, base, pickedAccount, created]);
  useEffect(() => {
    if (focused) (configuring ? pane.current : input.current)?.focus({ preventScroll: true });
  }, [focused, configuring]);
  const canStart = enabled && !busy && !uploading && (terminal ? Boolean(cwd.trim()) : providers.includes(provider)
    && permission.ready && readyList !== undefined && (configuring || hasContent) && (!phoneMode() || folders.includes(cwd))
    && !setupRunning && (!useWorktree || Boolean(created || repo)));
  const finish = ({ open, started, error }: StartResult) => {
    setBusy(false);
    if (open) return onOpen(open);
    if (started) return setStarted(true);
    if (error) setError(error);
    reloadDraft();
    recoverOptions();
  };
  useLayoutEffect(() => {
    const result = settled.get(draftId);
    if (result) { settled.delete(draftId); finish(result); return; }
    const pending = starts.get(draftId);
    if (!pending) return;
    pending.finish = finish;
    return () => { if (pending.finish === finish) pending.finish = undefined; };
  });
  const addFiles = (files: File[], directory = false) => {
    if (busy) return;
    if (terminal) return setAttachError(t('composer.terminalFiles', { terminal: t('tabs.terminal') }));
    setAttachError('');
    attachFiles(files, { draft: draftId, shown: () => open.current, directory, onPhone: phoneMode(), current: () => imageSlots.current, t,
      update: change => {
        setImages(change(imageSlots.current));
        saveDraft(draftId, latestPrompt.current, imageSlots.current);
      },
      fail: setAttachError });
  };
  const { over, handlers: dropHandlers } = useFileDrop(() => enabled && !busy && !started, addFiles);
  const fileInput = useRef<HTMLInputElement>(null);
  const start = async () => {
    if (starts.has(draftId) || !canStart) return;
    const pending = { finish };
    starts.set(draftId, pending);
    const result: StartResult = {};
    setBusy(true);
    setError(null);
    setAttachError('');
    const run = async () => {
      if (terminal) {
        const term = newTerminalRef(cwd.trim());
        await api.folderTerminalTicket(term.id, term.cwd);
        if (!finishNewSessionDraft(draftId, { text: '', images: [] })) result.open = term;
        return;
      }
      const draft = { text: prompt, images };
      const unchanged = () => {
        const current = readDraft(draftId);
        return current ? sameDraft(current, draft) : !hasContent;
      };
      let target = created?.cwd || created?.path || cwd;
      if (useWorktree && !created) {
        if (!unchanged()) return;
        const worktree = branch.trim() || suggested;
        const result = await api.createWorktree(cwd, worktree, base || 'HEAD', !branch.trim());
        forgetSetup(result.path);
        setCreated(result);
        setSetupRunning(Boolean(result.setup_job && !result.setup_job.done));
        // Keep the dialog open for copy results, command approval and output.
        target = result.cwd || result.path;
        if (result.folder_missing || result.setup.run.length || result.copied.length || result.skipped.length || result.setup.error) {
          setConfiguring(true);
          return;
        }
      }
      if (!hasContent) {
        setConfiguring(false);
        return;
      }
      // Another tab may have edited the draft while the worktree was being created.
      if (!unchanged()) return;
      const chosen = startChoice(choice);
      const r = await startSession(draftId, {
        provider, cwd: target || null, prompt: images.length ? `${prompt}\n\n${attachmentLines(images.map(i => i.path))}`.trim() : prompt,
        ...chosen,
        permission: permission.picks,
        ...(account ? { account } : {}),
      });
      // The chips and the next messages keep what the session was started with.
      if (r.session_id && chosen) updateMeta(sessionKey({ provider, id: r.session_id }), chosen);
      if (finishNewSessionDraft(draftId, draft)) return;
      if (r.session_id) result.open = { provider, id: r.session_id };
      else result.started = true;
    };
    try {
      // A waiting tab must compare again after the sender has cleaned up the draft.
      if (navigator.locks) await navigator.locks.request('seeagents/start/' + draftId, run);
      else await run();
    } catch (e) { result.error = e instanceof ApiError && e.status === 413 ? t('composer.tooLong') : problem(e); }
    finally {
      starts.delete(draftId);
      if (pending.finish) pending.finish(result); else settled.set(draftId, result);
    }
  };
  return (
    <section ref={pane} tabIndex={-1} data-pane={index} className={`pane draft-pane${focused ? ' focused' : ''}${over && !terminal ? ' file-over' : ''}`} style={style}
      {...dropHandlers}
      onPaste={e => {
        const files = Array.from(e.clipboardData.files);
        // A folder or branch name is pasted as text.
        if (started || !files.length || (e.target as HTMLElement | undefined)?.tagName === 'INPUT') return;
        e.preventDefault();
        addFiles(files);
      }}
      aria-label={t('library.newSession')} onKeyDown={e => {
        if (e.defaultPrevented || e.target === input.current || (e.key !== 'Enter' && e.key !== ' ')) return;
        const target = e.target;
        if (!(target instanceof HTMLElement) || !e.currentTarget.contains(target)) return;
        const button = target.closest('button');
        const startButton = button?.hasAttribute('data-start');
        if (button && button.tabIndex !== -1 && !startButton) return;
        // Space presses the button it is on. Enter there would bypass the shortcut.
        if (startButton && e.key === ' ') return;
        if (startButton) e.preventDefault();
        const key = prompt.trim() ? settings.sendKey : 'enter';
        if (enterAction(e.nativeEvent, key, { newSession: true }) !== 'send') return;
        if (target instanceof HTMLSelectElement && CSS.supports('selector(select:open)') && target.matches(':open')) return;
        e.preventDefault();
        if (!e.repeat) void start();
      }}
      onPointerDown={() => { if (!focused) onFocus?.(); }} onFocus={() => { if (!focused) onFocus?.(); }}>
      <header className="draft-head"><strong>{t('library.newSession')}</strong>
        <IconButton label={t('common.close')} disabled={busy} onClick={onClose}><X size={16} /></IconButton>
      </header>
      {started ? <div className="center-state"><p>{t('library.started')}</p><Button onClick={onClose}>{t('common.close')}</Button></div> : <>
      {!configuring && <div className="draft-space" />}
        {(configuring || created) && <fieldset aria-label={t('nav.settings')} className="draft-settings form-stack" hidden={!configuring} disabled={busy}>
          {!phoneMode() && !created && <label className="check-row">
            <input type="checkbox" checked={terminal} disabled={hasContent}
              onChange={e => { setTerminal(e.target.checked); setAttachError(''); }} />{t('tabs.terminal')}
          </label>}
          {!created && <FolderField value={cwd} onChange={path => { setFolder(path); setBase(''); }}
            folders={folders} label={t('library.folder')} />}
          {!terminal && <>
          <ProviderField options={providers} value={provider} onChange={(p) => {
            if (busy || p === provider) return;
            edited.current = { provider: p };
            setProvider(p); setAccount(''); setChoice(newSessionDefaults(settings, p).choice); permission.reset(p);
          }} />
          {!phoneMode() && computer?.installed && !computer.installed.includes(provider)
            && <p className="muted small" role="status">{errorText(t, new Error(`cli_missing; cli: ${provider === 'antigravity' ? 'agy' : provider}`))}</p>}
          {readyList === undefined && <p className="muted small">{t('common.loading')}</p>}
          {!phoneMode() && provider === 'claude' && readyList?.length === 0 && <p className="muted small">{t('profile.newSessionHint')}</p>}
          {!phoneMode() && <AccountField ready={readyAccounts} value={account} onChange={id => {
            edited.current.provider = provider; edited.current.account = id; setAccount(id);
          }} />}
          <ModelFields models={models} provider={provider} {...choice}
            onChange={change => {
              edited.current.provider = provider;
              edited.current.choice = { ...edited.current.choice, ...change };
              setChoice(prev => ({ ...prev, ...change }));
            }} />
          <div className="field">
            <span>{t('perm.title')}</span>
            {permission.axes ? (
              <div className="perm-bar perm-bar-form">
                <PermissionPicker
                  provider={provider}
                  axes={permission.axes}
                  picks={permission.picks}
                  disabled={busy}
                  onPick={(axis, option) => {
                    edited.current.provider = provider;
                    edited.current.picked = { ...edited.current.picked, [axis]: option };
                    permission.pick(axis, option);
                  }}
                />
              </div>
            ) : <PermissionLoad failed={permission.failed} retry={permission.retry} />}
          </div>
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
            {baseError && <InlineError>{baseError}</InlineError>}
          </>}
          {created && <WorktreeSetup cwd={created.path} created={created} onRunning={setSetupRunning} />}
          </>}
        </fieldset>}
      <div className="draft-composer">
        {error && <InlineError>{t('common.failed', { msg: error })}</InlineError>}
        {attachError && <InlineError>{attachError}</InlineError>}
        {unsaved && !terminal && <p className="inline-error small" role="status">{t('common.unsaved')}</p>}
        {images.length > 0 && <DraftAttachments images={images} remove={id => {
          if (busy) return;
          const next = imageSlots.current.filter(i => i.id !== id);
          setImages(next);
          saveDraft(draftId, prompt, next);
        }} />}
        {!terminal && <textarea ref={input} className="draft-input" rows={2} value={prompt} readOnly={busy}
          aria-label={t('library.firstMessage')} placeholder={t('library.firstMessagePlaceholder')}
          onKeyDown={e => handleMessageEnter(e, settings.sendKey, start, { newSession: true })}
          onChange={e => {
            const text = e.target.value;
            setPrompt(text);
            saveDraft(draftId, phoneMode() && !text.trim() && !images.length ? '' : text, imageSlots.current);
          }}
          />}
        <div className="draft-controls">
          {!configuring && <button type="button" className="draft-config-btn" aria-expanded={false}
            disabled={busy} onClick={() => setConfiguring(true)}>
            <Settings2 size={15} />{t('nav.settings')}
          </button>}
          {!terminal && <>
            <IconButton label={t('composer.attach')} disabled={busy || images.length >= MAX_ATTACHMENTS}
              onClick={() => fileInput.current?.click()}><Paperclip size={16} aria-hidden="true" /></IconButton>
            <input ref={fileInput} type="file" accept={phoneMode() ? 'image/*' : undefined} multiple hidden
              onChange={e => {
                if (e.target.files) addFiles(Array.from(e.target.files));
                e.target.value = '';
              }} />
          </>}
          <span className="draft-choice">{terminal ? t('tabs.terminal') : (models?.[provider] && (choice.model ? modelLabel(models[provider], provider, choice.model) : defaultModelLabel(models[provider]))) || choice.model || agentNames[provider]}</span>
          {busy && <span role="status">{t('tx.sending')}</span>}
          {!terminal && <VoiceInput field={input} disabled={busy} onText={words => {
            const text = promptNow.current.trim() ? `${promptNow.current.trimEnd()} ${words}` : words;
            promptNow.current = text;
            setPrompt(text);
            saveDraft(draftId, text, imageSlots.current);
          }} />}
          {configuring || terminal ? <Button data-start type="button" small variant="primary" disabled={!canStart} onClick={start}>
            {t('library.saveAndStart')} <CornerDownLeft size={14} aria-hidden="true" />
          </Button> :
            <IconButton data-start className="icon-act" label={t('composer.send')} disabled={!canStart} onClick={start}><ArrowUp size={17} /></IconButton>}
        </div>
      </div></>}
    </section>
  );
}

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
