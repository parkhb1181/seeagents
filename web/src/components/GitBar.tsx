import { useEffect, useState } from 'react';
import { ExternalLink, GitBranch, GitCommitHorizontal, GitPullRequest, Upload } from 'lucide-react';
import { api } from '../api';
import { Dialog } from './ui';
import { useSettings } from '../state/app';
import { phoneMode } from '../lib/phone';
import { useT, type TFn, type TKey } from '../i18n';
import { fencedBlock, splitDraft } from '../lib/diff';
import type { BoardSession, ChatEvent, GitStatus, PaneRef, PrComment } from '../types';

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

/**
 * Branch, pull request and CI checks of the session's folder, with commit / push /
 * open-PR buttons (desktop) and "put the failed log in the message" for red checks.
 */
const PR_STATES: Record<string, TKey> = { open: 'git.prState.open', merged: 'git.prState.merged', closed: 'git.prState.closed' };

/** A pull request's state in words (GitHub's own word when it is a new one). */
function prState(t: TFn, state: string): string {
  const key = PR_STATES[state.toLowerCase()];
  return key ? t(key) : state.toLowerCase();
}

export function GitBar({
  pane,
  title,
  dirty,
  staged = false,
  blocked = false,
  session,
  events = [],
  revision,
  onInsert,
  onChanged,
}: {
  pane: PaneRef;
  title: string;
  dirty: boolean;
  staged?: boolean;
  blocked?: boolean;
  session?: BoardSession;
  events?: ChatEvent[];
  revision?: object;
  onInsert: (text: string) => void;
  onChanged: () => void;
}) {
  const { t } = useT();
  const { settings } = useSettings();
  const [git, setGit] = useState<GitStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [commitMsg, setCommitMsg] = useState('');
  const [prTitle, setPrTitle] = useState('');
  const [prBody, setPrBody] = useState('');
  const [prForm, setPrForm] = useState(false);
  const [draft, setDraft] = useState<{ kind: 'commit' | 'pr'; tag: string } | null>(null);
  const [stagedOnly, setStagedOnly] = useState(true);
  const [confirm, setConfirm] = useState<'push' | 'pr' | null>(null);
  const desktop = !phoneMode();
  useEffect(() => {
    if (!draft) return;
    const result = draftReply(events, draft.tag);
    if (!result) return;
    if (draft.kind === 'commit') setCommitMsg(result);
    else { const p = splitDraft(result); setPrTitle(p.title); setPrBody(p.body); }
    setDraft(null);
  }, [events, draft]);
  const requestDraft = async (kind: 'commit' | 'pr') => {
    const tag = 'seeagents-draft-' + Date.now().toString(36) + '-' + Math.random().toString(36).slice(2);
    const prompt = t(kind === 'commit' ? 'git.commitPrompt' : 'git.prPrompt', { tag, scope: staged && stagedOnly ? t('review.staged') : t('review.all') });
    setDraft({ kind, tag });
    if (!session?.managed) { onInsert(prompt); return; }
    setBusy(true); setMsg(null);
    try {
      const m = settings.sessionMeta?.[`${pane.provider}:${pane.id}`];
      const r = await api.sendPrompt({ provider: pane.provider, session_id: pane.id, cwd: session.cwd, prompt,
        model: (m?.model ?? session.model) || undefined, effort: (m?.effort ?? session.effort) || undefined, fast: m?.fast || undefined });
      if (!r.ok || !r.auto_sent || (r.session_id && r.session_id !== pane.id)) throw new Error(r.hint || t('git.draftFailed'));
    } catch (e) { setDraft(null); setMsg({ ok: false, text: errText(e) }); }
    finally { setBusy(false); }
  };
  const load = () => api.getGit(pane.provider, pane.id).then(setGit, () => setGit(null));
  useEffect(() => {
    if (desktop) void load();
    // Reload with the review or for another session.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pane.provider, pane.id, revision, desktop]);
  if (!git || !git.branch) return null;
  const branch = git.branch;

  const act = <T,>(p: Promise<T>, ok: (v: T) => string) => {
    setBusy(true);
    setMsg(null);
    p.then(
      (v) => {
        setMsg({ ok: true, text: ok(v) });
        void load();
        onChanged();
      },
      (e: unknown) => { setMsg({ ok: false, text: errText(e) }); void load(); onChanged(); },
    ).finally(() => setBusy(false));
  };
  const checks = git.pr?.checks ?? [];
  const failed = checks.filter((c) => c.bucket === 'fail');
  const pending = checks.filter((c) => c.bucket === 'pending').length;
  const passed = checks.filter((c) => c.bucket === 'pass').length;
  const fallbackTitle = title.slice(0, 72) || 'Update';

  return (
    <div className="git-bar">
      <span className="git-branch">
        <GitBranch size={13} aria-hidden="true" /> {branch}
        {(git.ahead > 0 || git.behind > 0) && (
          <span className="muted small">
            {' '}
            ↑{git.ahead} ↓{git.behind}
          </span>
        )}
      </span>
      {git.pr && (
        <a
          className="git-pr"
          href={git.pr.url}
          target="_blank"
          rel="noreferrer noopener"
          onClick={(e) => {
            if (!desktop || !git.pr) return;
            e.preventDefault();
            api.openUrl(git.pr.url).catch(() => {});
          }}
        >
          <GitPullRequest size={13} aria-hidden="true" /> #{git.pr.number} {prState(t, git.pr.state)}
          <ExternalLink size={11} aria-hidden="true" />
        </a>
      )}
      {checks.length > 0 && (
        <span className="git-checks">
          {passed > 0 && <span className="tag tag-created">{t('git.passed', { n: passed })}</span>}
          {pending > 0 && <span className="tag">{t('git.pending', { n: pending })}</span>}
          {failed.length > 0 && <span className="tag tag-deleted">{t('git.failed', { n: failed.length })}</span>}
        </span>
      )}
      {failed
        .filter((c) => c.run_id)
        .slice(0, 2)
        .map((c) => (
          <button
            key={c.name}
            type="button"
            className="btn"
            disabled={busy || blocked}
            onClick={() => {
              setBusy(true);
              api
                .failedLog(pane.provider, pane.id, c.run_id ?? '')
                .then(
                  ({ log }) => onInsert(`${t('git.fixPrompt', { name: c.name })}\n\n\`\`\`\n${log}\n\`\`\``),
                  (e: unknown) => setMsg({ ok: false, text: errText(e) }),
                )
                .finally(() => setBusy(false));
            }}
          >
            {t('git.sendLog', { name: c.name.slice(0, 30) })}
          </button>
        ))}
      {desktop && git.pr && <button className="btn" disabled={busy || blocked} onClick={() => {
        setBusy(true); setMsg(null);
        api.prComments(pane.provider, pane.id).then((comments) => {
          if (comments.length) onInsert(commentsPrompt(comments, t('git.commentsPrompt')));
          else setMsg({ ok: true, text: t('git.noComments') });
        }, (e: unknown) => setMsg({ ok: false, text: errText(e) })).finally(() => setBusy(false));
      }}>{t('git.comments')}</button>}
      <span className="grow" />
      {desktop && dirty && (
        <span className="git-commit">
          <textarea
            className="input"
            rows={2}
            value={commitMsg}
            aria-label={t('git.commitPlaceholder')}
            placeholder={fallbackTitle}
            onChange={(e) => setCommitMsg(e.target.value)}
          />
          {staged && <label><input type="checkbox" checked={stagedOnly} onChange={(e) => setStagedOnly(e.target.checked)} />{t('git.stagedOnly')}</label>}
          <button className="btn" disabled={busy || blocked || !!draft} onClick={() => void requestDraft('commit')}>{t('git.draftCommit')}</button>
          <button
            type="button"
            className="btn"
            disabled={busy || blocked || !!draft}
            onClick={() =>
              act(api.gitCommit(pane.provider, pane.id, commitMsg.trim() || fallbackTitle, staged && stagedOnly), (v) => {
                setCommitMsg('');
                return t('git.committed', { sha: v.commit });
              })
            }
          >
            <GitCommitHorizontal size={13} aria-hidden="true" /> {staged && stagedOnly ? t('git.commitStaged') : t('git.commit')}
          </button>
        </span>
      )}
      {desktop && !dirty && (git.ahead > 0 || git.behind === 0) && (
        <button type="button" className="btn" disabled={busy || blocked} onClick={() => setConfirm('push')}>
          <Upload size={13} aria-hidden="true" /> {t('git.push')}
        </button>
      )}
      {desktop && !dirty && !git.pr && git.gh && branch !== 'main' && branch !== 'master' && (
        <>
          <button className="btn" disabled={busy || blocked} onClick={() => { if (!prTitle) setPrTitle(title.slice(0, 120) || branch); setPrForm(!prForm); }}>
            <GitPullRequest size={13} aria-hidden="true" /> {t('git.openPr')}
          </button>
          {prForm && <div className="git-pr-form">
            <input className="input" aria-label={t('git.prTitle')} placeholder={t('git.prTitle')} value={prTitle} onChange={(e) => setPrTitle(e.target.value)} />
            <textarea className="input" aria-label={t('git.prBody')} placeholder={t('git.prBody')} rows={3} value={prBody} onChange={(e) => setPrBody(e.target.value)} />
            <div className="review-actions">
              <button className="btn" disabled={busy || blocked || !!draft} onClick={() => void requestDraft('pr')}>{t('git.draftPr')}</button>
              <button className="btn btn-primary" disabled={busy || blocked || !!draft || !prTitle.trim()} onClick={() => setConfirm('pr')}>{t('git.openPr')}</button>
            </div>
          </div>}
        </>
      )}
      {draft && <span className="muted small" role="status">{t('git.draftWaiting')} <button className="btn" onClick={() => setDraft(null)}>{t('common.cancel')}</button></span>}
      {msg && <span className={msg.ok ? 'muted small' : 'inline-error small'}>{msg.text}</span>}
      {confirm && <Dialog title={t(confirm === 'push' ? 'git.push' : 'git.openPr')} onClose={() => setConfirm(null)}>
        <p>{confirm === 'push' ? t('git.confirmPush', { branch }) : t('git.confirmPr', { branch, title: prTitle })}</p>
        <div className="btn-row">
          <button className="btn btn-primary" disabled={busy || blocked || dirty} onClick={() => {
            setConfirm(null);
            if (confirm === 'push') act(api.gitPush(pane.provider, pane.id), () => t('git.pushed'));
            else act(api.gitPush(pane.provider, pane.id).then(() => api.gitPr(pane.provider, pane.id, prTitle.trim(), prBody)), (v) => { setPrForm(false); return t('git.prOpened', { url: v.url }); });
          }}>{t(confirm === 'push' ? 'git.push' : 'git.openPr')}</button>
          <button className="btn" data-dialog-initial onClick={() => setConfirm(null)}>{t('common.cancel')}</button>
        </div>
      </Dialog>}
    </div>
  );
}

/** Match only a reply to the uniquely tagged request, never a previous turn. */
export function draftReply(events: ChatEvent[], tag: string): string | null {
  const start = events.map((e) => e.kind === 'user' && e.text.includes(tag)).lastIndexOf(true);
  if (start < 0) return null;
  let reply = '';
  for (const e of events.slice(start + 1)) {
    if (e.kind === 'user') break;
    if (e.kind === 'assistant') reply += e.text + '\n';
  }
  return fencedBlock(reply, tag);
}

export function commentsPrompt(comments: PrComment[], intro: string): string {
  return intro + '\n\n' + comments.map((c) => `- @${c.author}${c.path ? ` — ${c.path}${c.line != null ? ':' + c.line : ''}` : ''}${c.state ? ' (' + c.state + ')' : ''}\n${c.body}`).join('\n\n');
}
