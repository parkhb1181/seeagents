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
  const [branch, setBranch] = useState<string | null>();
  const [changes, setChanges] = useState<number | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let active = true;
    setBranch(undefined);
    setChanges(null);
    setFailed(false);
    const lost = () => { if (active) setFailed(true); };
    api.getGit(session.provider, session.id, true).then((g) => { if (active) setBranch(g.branch || null); }, lost);
    api.getReview(session.provider, session.id).then((r) => { if (active) setChanges(r.repo && r.files ? r.files.length + (r.hidden ?? 0) : -1); }, lost);
    return () => { active = false; };
  }, [session.provider, session.id]);
  if (!session.cwd) return null;
  return (
    <dl className="handoff-folder small">
      <div><dt>{t('composer.handoffFolder')}</dt><dd>{maskEmails(session.cwd, privacy.mask || privacy.redactSecrets)}</dd></div>
      {branch && <div><dt>{t('composer.handoffBranch')}</dt><dd>{branch}</dd></div>}
      {changes !== null && changes >= 0 && <div><dt>{t('composer.handoffChanges')}</dt><dd>{changes ? t('composer.handoffFiles', { n: changes }) : t('composer.handoffClean')}</dd></div>}
      {!failed && (branch === undefined || changes === null) && <div><dd role="status">{t('common.loading')}</dd></div>}
      {failed && <div><dd role="status">{t('composer.handoffFolderUnknown')}</dd></div>}
    </dl>
  );
}
