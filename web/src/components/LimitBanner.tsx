import { InlineError, Button } from './common';
import { useEffect, useRef, useState } from 'react';
import { Clock } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { profileError } from './AccountProfile';
import { phoneMode } from '../lib/phone';
import { dateFormat } from '../lib/format';
import { SCHEDULES_CHANGED, scheduleError } from '../lib/schedule';
import type { BoardSession, PaneRef } from '../types';

/** The prompt that picks the work up again (agents read English best). */
const CONTINUE = 'Continue where you left off before the usage limit stopped you.';

/**
 * A session stopped on a usage limit: continue it by itself when the limit resets (a
 * one-time schedule that resumes this session), or look for another account.
 */
type LimitBannerProps = { session: BoardSession; onSwitch: (ref: PaneRef) => void };
export function LimitBanner(props: LimitBannerProps) {
  return <SessionLimitBanner key={`${props.session.provider}:${props.session.id}`} {...props} />;
}

function SessionLimitBanner({ session, onSwitch }: LimitBannerProps) {
  const { t, lang } = useT();
  const [continuing, setContinuing] = useState(false);
  const scheduleLock = useRef(false);
  const [scheduling, setScheduling] = useState(false);
  const [scheduleLoading, setScheduleLoading] = useState(!phoneMode());
  const [lookupError, setLookupError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [done, setDone] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const resetMs = Date.parse(session.limit?.reset_at ?? '');
  const reset = Number.isFinite(resetMs) ? new Date(resetMs) : null;
  const fmt = dateFormat(lang, { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' });
  useEffect(() => {
    if (phoneMode()) return;
    let active = true;
    api.getSchedules().then(list => {
      if (!active) return;
      const match = list.find(s => s.enabled && s.provider === session.provider && s.resume?.session_id === session.id && s.prompt === CONTINUE && s.when.kind === 'once' && s.next_run);
      setDone(match?.next_run ?? null);
    }, e => { if (active) setLookupError(e instanceof Error ? e.message : String(e)); }).finally(() => { if (active) setScheduleLoading(false); });
    return () => { active = false; };
  }, [session.id, session.provider, attempt]);
  useEffect(() => {
    const again = () => setAttempt(n => n + 1);
    window.addEventListener(SCHEDULES_CHANGED, again);
    return () => window.removeEventListener(SCHEDULES_CHANGED, again);
  }, []);
  const schedule = () => {
    if (scheduleLock.current || scheduleLoading || lookupError !== null || done) return;
    scheduleLock.current = true;
    setScheduling(true);
    setError(null);
    // A couple of minutes after the reset; five hours when the error did not say.
    const at = reset ? new Date(Math.max(Date.now() + 60_000, resetMs + 2 * 60_000)) : new Date(Date.now() + 5 * 3600_000);
    api
      .createSchedule({
        name: t('limit.scheduleName', { title: (session.title || session.id).slice(0, 60) }),
        provider: session.provider,
        cwd: session.cwd ?? '~',
        prompt: CONTINUE,
        when: { kind: 'once', at: at.toISOString() },
        enabled: true,
        resume: { session_id: session.id },
      })
      .then(
        (saved) => setDone(saved.next_run ?? at.toISOString()),
        (e: unknown) => setError(scheduleError(t, e)),
      ).finally(() => { scheduleLock.current = false; setScheduling(false); });
  };
  const continueNow = async () => {
    setContinuing(true);
    setError(null);
    try {
      const r = await api.handoffSession({ provider: session.provider, session_id: session.id });
      if (r.session_id) onSwitch({ provider: session.provider, id: r.session_id });
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      setError(msg.includes('no_ready_account') ? t('profile.noReady') : profileError(t, msg));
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
        <span className="muted small">{t('limit.scheduled', { at: fmt.format(new Date(done)) })}</span>
      ) : lookupError !== null ? (
        <>
          <InlineError as="span" className="small" announce={false}>{scheduleError(t, lookupError)}</InlineError>
          <Button type="button" onClick={() => {
            setLookupError(null);
            setScheduleLoading(true);
            setAttempt(n => n + 1);
          }}>{t('common.retry')}</Button>
        </>
      ) : !phoneMode() && (
        <Button type="button" variant="primary" disabled={scheduling || scheduleLoading} onClick={schedule}>
          {t('limit.continueLater')}
        </Button>
      )}
      {!phoneMode() && session.provider === 'claude' && <Button type="button" small disabled={continuing} onClick={continueNow}>{t('profile.continue')}</Button>}
      <a className="link-btn small" href="#/accounts">
        {t('limit.otherAccount')}
      </a>
      {error && <InlineError as="span" className="small" announce={false}>{error}</InlineError>}
    </div>
  );
}
