import { useEffect, useState } from 'react';
import { api } from '../api';
import { useT } from '../i18n';
import { maskEmails } from '../lib/format';
import { useSettings } from '../state/app';
import type { BoardSession } from '../types';

/** Where the next agent will work: folder, branch and uncommitted files, before a handoff. */
export function HandoffFolder({ session }: { session: BoardSession }) {
  const { t } = useT();
  const { settings: { privacy } } = useSettings();
  const [branch, setBranch] = useState<string | null>(null);
  const [changes, setChanges] = useState<number | null>(null);
  useEffect(() => {
    let active = true;
    setBranch(null);
    setChanges(null);
    // Two requests: the branch also asks GitHub about its pull request and can take longer.
    api.getGit(session.provider, session.id).then((g) => { if (active) setBranch(g.branch || null); }, () => {});
    api.getReview(session.provider, session.id).then((r) => { if (active && r.repo && r.files) setChanges(r.files.length + (r.hidden ?? 0)); }, () => {});
    return () => { active = false; };
  }, [session.provider, session.id]);
  if (!session.cwd) return null;
  return (
    <dl className="handoff-folder small">
      <div><dt>{t('composer.handoffFolder')}</dt><dd>{maskEmails(session.cwd, privacy.mask || privacy.redactSecrets)}</dd></div>
      {branch && <div><dt>{t('composer.handoffBranch')}</dt><dd>{branch}</dd></div>}
      {changes !== null && <div><dt>{t('composer.handoffChanges')}</dt><dd>{changes ? t('composer.handoffFiles', { n: changes }) : t('composer.handoffClean')}</dd></div>}
    </dl>
  );
}
