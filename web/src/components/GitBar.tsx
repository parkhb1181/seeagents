import { Button } from './common';
import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { ExternalLink, GitBranch, GitCommitHorizontal, GitPullRequest, Upload } from 'lucide-react';
import { api, ApiError } from '../api';
import { Dialog } from './ui';
import { phoneMode } from '../lib/phone';
import { openWebLink, prUrl } from '../lib/recentPrs';
import { sessionKey } from '../lib/status';
import { useSettings } from '../state/app';
import { useT, type TFn, type TKey } from '../i18n';
import { fencedBlock, splitDraft } from '../lib/diff';
import { describeError, errorText } from '../lib/apiError';
import { reviewDraft, type ReviewDraft, type ReviewDraftStore } from '../lib/reviewNotes';
import type { BoardSession, ChatEvent, GitStatus, PaneRef, PrComment, ReviewResp } from '../types';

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
  draft: keptDraft,
}: {
  pane: PaneRef;
  title: string;
  dirty: boolean;
  staged?: boolean;
  blocked?: boolean;
  session?: BoardSession;
  events?: ChatEvent[];
  revision: ReviewResp;
  onInsert: (text: string) => void;
  /** What is being written and done, held by the pane: an operation can outlive the review. */
  draft?: ReviewDraftStore;
}) {
  const { t } = useT();
  const { patch } = useSettings();
  const errText = (e: unknown) => errorText(t, e);
  const failure = (e: unknown): ReviewDraft['msg'] => {
    const { text, said } = describeError(t, e);
    return { ok: false, text, said };
  };
  const [git, setGit] = useState<GitStatus | null>(null);
  const [ownDraft] = useState(reviewDraft);
  const written = keptDraft ?? ownDraft;
  const { commitMsg, prTitle, prBody, prForm, asked: draft, busy, msg, confirm, done } = useSyncExternalStore(written.subscribe, written.get, written.get);
  const setBusy = (busy: boolean) => written.set({ busy });
  const setMsg = (msg: ReviewDraft['msg']) => written.set({ msg });
  const setConfirm = (confirm: ReviewDraft['confirm']) => written.set({ confirm });
  // A result or question that was shown goes with the review; one that came while it was
  // closed waits for it.
  const shown = useRef<Pick<ReviewDraft, 'msg' | 'confirm'>>({ msg: null, confirm: null });
  useEffect(() => { if (git) shown.current = { msg, confirm }; });
  useEffect(() => () => {
    const now = written.get();
    if (now.msg && now.msg === shown.current.msg) written.set({ msg: null });
    if (now.confirm && now.confirm === shown.current.confirm) written.set({ confirm: null });
  }, [written]);
  const [stagedOnly, setStagedOnly] = useState(true);
  const desktop = !phoneMode();
  useEffect(() => {
    if (!draft) return;
    const result = draftReply(events, draft.tag);
    if (!result) return;
    if (draft.kind === 'commit') written.set({ commitMsg: result, asked: null });
    else { const p = splitDraft(result); written.set({ prTitle: p.title, prBody: p.body, asked: null }); }
  }, [events, draft, written]);
  const requestDraft = async (kind: 'commit' | 'pr') => {
    const tag = 'seeagents-draft-' + Date.now().toString(36) + '-' + Math.random().toString(36).slice(2);
    const prompt = t(kind === 'commit' ? 'git.commitPrompt' : 'git.prPrompt', { tag, scope: staged && stagedOnly ? t('review.staged') : t('review.all') });
    written.set({ asked: { kind, tag } });
    if (!session?.managed) { onInsert(prompt); return; }
    setBusy(true); setMsg(null);
    try {
      // A quick question to the agent as it runs: no settings named, so it neither waits for
      // others nor starts the session's process again.
      const r = await api.sendPrompt({ provider: pane.provider, session_id: pane.id, cwd: session.cwd, prompt, join: true });
      if (!r.ok || !r.auto_sent || (r.session_id && r.session_id !== pane.id)) throw new Error(r.hint || t('git.draftFailed'));
    } catch (e) {
      // Closed and opened again meanwhile, another one may have been asked for.
      if (written.get().asked?.tag === tag) written.set({ asked: null });
      setMsg({ ok: false, text: errText(e) });
    }
    finally { setBusy(false); }
  };
  // Not known this time: the bar stays as it was, with the message being written in it.
  useEffect(() => {
    if (desktop) void api.getGit(pane.provider, pane.id).then(setGit, () => {});
    // Reload with the review, after an operation or for another session.
  }, [pane.provider, pane.id, revision, done, desktop]);
  if (!git) return null;
  const { branch, commit } = revision;

  const act = <T,>(p: Promise<T>, ok: (v: T) => string) => {
    written.set({ busy: true, msg: null });
    // At once, so the buttons are not free before the review loads what it changed.
    const end = (msg: ReviewDraft['msg']) => written.set({ busy: false, msg, done: written.get().done + 1 });
    p.then((v) => end({ ok: true, text: ok(v) }), (e: unknown) => end(failure(e)));
  };
  const ask = (kind: 'push' | 'pr') => {
    setBusy(true);
    setMsg(null);
    api.gitPushTarget(pane.provider, pane.id).then(
      (to) => setConfirm({ kind, to }),
      (e: unknown) => setMsg(failure(e)),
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
        <GitBranch size={13} aria-hidden="true" /> {branch} {commit.slice(0, 10)}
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
            openWebLink(git.pr.url, git.pr.title).catch(() => {});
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
          <Button
            key={c.name}
            type="button"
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
          </Button>
        ))}
      {desktop && git.pr && <Button disabled={busy || blocked} onClick={() => {
        setBusy(true); setMsg(null);
        api.prComments(pane.provider, pane.id).then((comments) => {
          if (comments.length) onInsert(commentsPrompt(comments, t('git.commentsPrompt')));
          else setMsg({ ok: true, text: t('git.noComments') });
        }, (e: unknown) => setMsg({ ok: false, text: errText(e) })).finally(() => setBusy(false));
      }}>{t('git.comments')}</Button>}
      <span className="grow" />
      {desktop && dirty && (
        <span className="git-commit">
          <textarea
            className="input"
            rows={2}
            value={commitMsg}
            readOnly={draft?.kind === 'commit'}
            aria-label={t('git.commitPlaceholder')}
            placeholder={fallbackTitle}
            onChange={(e) => written.set({ commitMsg: e.target.value })}
          />
          {staged && <label><input type="checkbox" checked={stagedOnly} onChange={(e) => setStagedOnly(e.target.checked)} />{t('git.stagedOnly')}</label>}
          <Button disabled={busy || blocked || !!draft} onClick={() => void requestDraft('commit')}>{t('git.draftCommit')}</Button>
          <Button
            type="button"
            disabled={busy || blocked || !!draft}
            onClick={() =>
              act(api.gitCommit(pane.provider, pane.id, commitMsg.trim() || fallbackTitle, staged && stagedOnly, revision).catch((e: unknown) => {
                if (e instanceof Error && e.message === 'push_changed') throw new Error(t('git.commitChanged'));
                throw e;
              }), (v) => {
                if (written.get().commitMsg === commitMsg) written.set({ commitMsg: '' });
                return t('git.committed', { sha: v.commit });
              })
            }
          >
            <GitCommitHorizontal size={13} aria-hidden="true" /> {staged && stagedOnly ? t('git.commitStaged') : t('git.commit')}
          </Button>
        </span>
      )}
      {desktop && branch && (git.ahead > 0 || git.behind === 0) && (
        <Button type="button" disabled={busy || blocked} onClick={() => ask('push')}>
          <Upload size={13} aria-hidden="true" /> {t('git.push')}
        </Button>
      )}
      {desktop && branch && (!git.pr || git.pr.new_commits) && git.gh && branch !== 'main' && branch !== 'master' && (
        <>
          <Button disabled={busy || blocked} onClick={() => written.set({ prTitle: prTitle || title.slice(0, 120) || branch, prForm: !prForm })}>
            <GitPullRequest size={13} aria-hidden="true" /> {t('git.openPr')}
          </Button>
          {prForm && <div className="git-pr-form">
            <input className="input" aria-label={t('git.prTitle')} placeholder={t('git.prTitle')} readOnly={draft?.kind === 'pr'} value={prTitle} onChange={(e) => written.set({ prTitle: e.target.value })} />
            <textarea className="input" aria-label={t('git.prBody')} placeholder={t('git.prBody')} rows={3} readOnly={draft?.kind === 'pr'} value={prBody} onChange={(e) => written.set({ prBody: e.target.value })} />
            <div className="review-actions">
              <Button disabled={busy || blocked || !!draft} onClick={() => void requestDraft('pr')}>{t('git.draftPr')}</Button>
              <Button variant="primary" disabled={busy || blocked || !!draft || !prTitle.trim()} onClick={() => ask('pr')}>{t('git.openPr')}</Button>
            </div>
          </div>}
        </>
      )}
      {draft && <span className="muted small" role="status">{t('git.draftWaiting')} <Button onClick={() => written.set({ asked: null })}>{t('common.cancel')}</Button></span>}
      {busy && <span className="muted small" role="status">{t('agents.running')}</span>}
      {msg && <span className={msg.ok ? 'muted small' : 'inline-error small'}>{msg.text}</span>}
      {msg?.said && <pre className="git-said small" tabIndex={0} role="group" aria-label={t('git.pushSaid')}>{msg.said}</pre>}
      {confirm && <Dialog title={t(confirm.kind === 'push' ? 'git.push' : 'git.openPr')} onClose={() => setConfirm(null)}>
        <p>{confirm.kind === 'push' ? t('git.confirmPush', { branch: confirm.to.branch }) : t('git.confirmPr', { branch: confirm.to.branch, title: prTitle })}</p>
        <dl className="handoff-folder small">
          <div><dt>{t('git.pushCommit')}</dt><dd>{confirm.to.commit.slice(0, 10)}</dd></div>
          <div><dt>{t('git.pushTo')}</dt><dd>{confirm.to.target.replace(/^refs\/heads\//, '')} · {confirm.to.url}</dd></div>
        </dl>
        {dirty && <p>{t('git.leftBehind')}</p>}
        <div className="btn-row">
          <Button variant="primary" disabled={busy || blocked} onClick={() => {
            const { kind, to } = confirm;
            setConfirm(null);
            const pushed = api.gitPush(pane.provider, pane.id, to);
            if (kind === 'push') act(pushed, () => t('git.pushed'));
            else act(pushed.then(() => api.gitPr(pane.provider, pane.id, prTitle.trim(), prBody, to).catch((e: unknown) => { throw prError(t, e); })), (v) => {
              // Sent: the next pull request does not start with this text.
              const now = written.get();
              const same = now.prTitle === prTitle && now.prBody === prBody;
              const made = prUrl(v.url);
              if (made) patch({ sessionMeta: { [sessionKey(pane)]: { prs: { [made]: true } } } });
              written.set({ prForm: false, ...(same && { prTitle: '', prBody: '' }) });
              return t('git.prOpened', { url: v.url });
            });
          }}>{t(confirm.kind === 'push' ? 'git.push' : 'git.openPr')}</Button>
          <Button data-dialog-initial onClick={() => setConfirm(null)}>{t('common.cancel')}</Button>
        </div>
      </Dialog>}
    </div>
  );
}

/** The push before it went through, whatever kept the pull request from being opened. */
export function prError(t: TFn, e: unknown): Error {
  // No answer: GitHub may have opened it all the same.
  if (e instanceof ApiError && (e.status === 0 || e.undelivered || e.status >= 502 || e.message === 'gh_timeout')) return new Error(t('git.prUnknown'));
  const changed = e instanceof Error && e.message === 'push_changed';
  return new Error(t('git.prFailed', { msg: changed ? t('git.prChanged') : errorText(t, e) }));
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
