import { useEffect, useState } from 'react';
import { ExternalLink, GitBranch, GitCommitHorizontal, GitPullRequest, Upload } from 'lucide-react';
import { api } from '../api';
import { phoneMode } from '../lib/phone';
import { useT, type TFn, type TKey } from '../i18n';
import type { GitStatus, PaneRef } from '../types';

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
  onInsert,
  onChanged,
}: {
  pane: PaneRef;
  title: string;
  dirty: boolean;
  onInsert: (text: string) => void;
  onChanged: () => void;
}) {
  const { t } = useT();
  const [git, setGit] = useState<GitStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [commitMsg, setCommitMsg] = useState('');
  const desktop = !phoneMode();
  const load = () => api.getGit(pane.provider, pane.id).then(setGit, () => setGit(null));
  useEffect(() => {
    void load();
    // Reload only for another session.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pane.provider, pane.id]);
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
      (e: unknown) => setMsg({ ok: false, text: errText(e) }),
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
            disabled={busy}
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
      <span className="grow" />
      {desktop && dirty && (
        <span className="git-commit">
          <input
            className="input"
            value={commitMsg}
            aria-label={t('git.commitPlaceholder')}
            placeholder={fallbackTitle}
            onChange={(e) => setCommitMsg(e.target.value)}
          />
          <button
            type="button"
            className="btn"
            disabled={busy}
            onClick={() =>
              act(api.gitCommit(pane.provider, pane.id, commitMsg.trim() || fallbackTitle), (v) => {
                setCommitMsg('');
                return t('git.committed', { sha: v.commit });
              })
            }
          >
            <GitCommitHorizontal size={13} aria-hidden="true" /> {t('git.commit')}
          </button>
        </span>
      )}
      {desktop && !dirty && git.ahead > 0 && (
        <button type="button" className="btn" disabled={busy} onClick={() => act(api.gitPush(pane.provider, pane.id), () => t('git.pushed'))}>
          <Upload size={13} aria-hidden="true" /> {t('git.push')}
        </button>
      )}
      {desktop && !dirty && !git.pr && git.gh && branch !== 'main' && branch !== 'master' && (
        <button
          type="button"
          className="btn btn-primary"
          disabled={busy}
          onClick={() =>
            act(
              api.gitPush(pane.provider, pane.id).then(() => api.gitPr(pane.provider, pane.id, title.slice(0, 120) || branch, '')),
              (v) => t('git.prOpened', { url: v.url }),
            )
          }
        >
          <GitPullRequest size={13} aria-hidden="true" /> {t('git.openPr')}
        </button>
      )}
      {msg && <span className={msg.ok ? 'muted small' : 'inline-error small'}>{msg.text}</span>}
    </div>
  );
}
