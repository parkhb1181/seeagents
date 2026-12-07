import { InlineError, Button } from './common';
import { useEffect, useMemo, useRef, useState } from 'react';
import { api } from '../api';
import { WorktreeSetup } from './Worktrees';
import type { WorktreeCreated, WorktreeListing } from '../types';
import { PermissionLoad, PermissionPicker, useDraftPermissions } from './PermissionModes';
import { phoneMode } from '../lib/phone';
import { useT, type TKey } from '../i18n';
import type { BoardProvider, PaneRef } from '../types';
import { Dialog } from './ui';
import { AccountField, selectedAccount, useReadyAccounts } from './AccountProfile';
import { errText } from './libraryFormat';
import { FolderField, ModelFields, ProviderField } from './SessionFields';
import { useModelCatalog } from './useModelCatalog';
import { startChoice } from './ModelCard';
import { newSessionDefaults } from '../lib/newSessionDefaults';
import { useSessionMeta, useSettings } from '../state/app';
import { sessionKey } from '../lib/status';

/** "새로 만들기": start a new Claude Code / Codex session in a folder with a first message. */
export function NewSessionDialog({
  folders,
  onClose,
  onOpen,
  initialProvider,
}: {
  folders: string[];
  onClose: () => void;
  /** Open the new session in a pane right away (when its id is known at once). */
  onOpen?: (ref: PaneRef) => void;
  /** Agent picked when the dialog opens (the tab bar's + menu names one). */
  initialProvider?: BoardProvider;
}) {
  const { t } = useT();
  const models = useModelCatalog('mount');
  const { update: updateMeta } = useSessionMeta();
  const { settings } = useSettings();
  const [initial] = useState(() => newSessionDefaults(settings, initialProvider));
  const [provider, setProvider] = useState(initial.provider);
  const [choice, setChoice] = useState(initial.choice);
  const [cwd, setCwd] = useState(folders[0] ?? '');
  // The board may still be loading when the dialog opens.
  useEffect(() => {
    if (!cwd && folders[0]) setCwd(folders[0]);
  }, [cwd, folders]);
  const [prompt, setPrompt] = useState('');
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
  const permission = useDraftPermissions(provider);
  // A ready account profile (the best one by default); empty = the CLI's default login.
  const [pickedAccount, setAccount] = useState<string | null>(null);
  const readyList = useReadyAccounts(provider);
  const readyAccounts = readyList ?? [];
  const account = selectedAccount(readyAccounts, pickedAccount);
  // A branch name from the first words of the message until the user types one.
  const suggested = useMemo(() => slugBranch(prompt), [prompt]);
  const startLock = useRef(false);
  const start = async () => {
    if (startLock.current || busy || !permission.ready || readyList === undefined || !prompt.trim() || (phoneMode() && !folders.includes(cwd)) || setupRunning || (useWorktree && !created && !repo)) return;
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
      const chosen = startChoice(choice);
      const r = await api.newSession({
        provider, cwd: target || null, prompt,
        ...chosen,
        permission: permission.picks,
        ...(account ? { account } : {}),
      });
      // The chips and the next messages keep what the session was started with.
      if (r.session_id && chosen) updateMeta(sessionKey({ provider, id: r.session_id }), chosen);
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
            <Button type="button" variant="primary" onClick={onClose}>
              {t('common.close')}
            </Button>
          </div>
        </>
      ) : (
        <div className="form-stack">
          <ProviderField options={['claude', 'codex', 'antigravity'] as const} value={provider} onChange={(p) => { if (busy || p === provider) return; setProvider(p); setAccount(null); setChoice(newSessionDefaults(settings, p).choice); permission.reset(p); }} />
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
              data-dialog-initial
              placeholder={t('library.firstMessagePlaceholder')}
              onChange={(e) => setPrompt(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && (e.metaKey || e.ctrlKey) && prompt.trim() && !busy) start();
              }}
            />
          </label>
          <ModelFields models={models} provider={provider} {...choice}
            onChange={change => setChoice(prev => ({ ...prev, ...change }))} />
          <div className="field">
            <span>{t('perm.title')}</span>
            {permission.axes ? (
              <div className="perm-bar perm-bar-form">
                <PermissionPicker
                  provider={provider}
                  axes={permission.axes}
                  picks={permission.picks}
                  disabled={busy}
                  onPick={permission.pick}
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
          {error && <InlineError>{t('common.failed', { msg: WT_ERR[error] ? t(WT_ERR[error]) : error })}</InlineError>}
          <div className="btn-row">
            <Button type="button" variant="primary" disabled={busy || !permission.ready || readyList === undefined || (phoneMode() && !folders.includes(cwd)) || setupRunning || !prompt.trim() || (useWorktree && !created && !repo)} onClick={start}>
              {t(useWorktree && !created && repo?.setup.sources.length ? 'worktrees.create' : 'library.start')}
            </Button>
            <Button type="button" onClick={onClose}>
              {t('common.cancel')}
            </Button>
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
