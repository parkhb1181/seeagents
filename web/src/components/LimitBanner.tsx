import { useState } from 'react';
import { Clock } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { dateFormat } from '../lib/format';
import { scheduleError } from '../lib/schedule';
import type { BoardSession, PaneRef } from '../types';

/** The prompt that picks the work up again (agents read English best). */
const CONTINUE = 'Continue where you left off before the usage limit stopped you.';

/**
 * A session stopped on a usage limit: continue it by itself when the limit resets (a
 * one-time schedule that resumes this session), or look for another account.
 */
export function LimitBanner({ session, onSwitch }: { session: BoardSession; onSwitch: (ref: PaneRef) => void }) {
  const { t, lang } = useT();
  const [continuing, setContinuing] = useState(false);
  const [done, setDone] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const reset = session.limit?.reset_at ? new Date(session.limit.reset_at) : null;
  const fmt = dateFormat(lang, { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' });
  const schedule = () => {
    // A couple of minutes after the reset; five hours when the error did not say.
    const at = reset && reset.getTime() > Date.now() ? new Date(reset.getTime() + 2 * 60_000) : new Date(Date.now() + 5 * 3600_000);
    api
      .createSchedule({
        name: t('limit.scheduleName', { title: (session.title || session.id).slice(0, 60) }),
        provider: session.provider === 'codex' ? 'codex' : 'claude',
        cwd: session.cwd ?? '~',
        prompt: CONTINUE,
        when: { kind: 'once', at: at.toISOString() },
        enabled: true,
        resume: { session_id: session.id },
      })
      .then(
        () => setDone(fmt.format(at)),
        (e: unknown) => setError(scheduleError(t, e)),
      );
  };
  const continueNow = async () => {
    setContinuing(true);
    setError(null);
    try {
      const r = await api.handoffSession({ provider: session.provider, session_id: session.id });
      if (r.session_id) onSwitch({ provider: session.provider, id: r.session_id });
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      setError(msg.includes('no_ready_account') ? t('profile.noReady') : msg);
    } finally {
      setContinuing(false);
    }
  };
  return (
    <div className="limit-banner" role="status">
      <Clock size={14} aria-hidden="true" />
      <span className="limit-text">
        {reset ? t('limit.stoppedUntil', { at: fmt.format(reset) }) : t('limit.stopped')}
      </span>
      <span className="grow" />
      {done ? (
        <span className="muted small">{t('limit.scheduled', { at: done })}</span>
      ) : (
        <button type="button" className="btn btn-primary" onClick={schedule}>
          {t('limit.continueLater')}
        </button>
      )}
      {session.provider === 'claude' && <button type="button" className="btn btn-small" disabled={continuing} onClick={continueNow}>{t('profile.continue')}</button>}
      <a className="link-btn small" href="#/accounts">
        {t('limit.otherAccount')}
      </a>
      {error && <span className="inline-error small">{error}</span>}
    </div>
  );
}
