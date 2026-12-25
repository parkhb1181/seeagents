import { InlineError, Button } from './common';
import { useEffect, useRef, useState } from 'react';
import { Clock } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { profileError } from './AccountProfile';
import { phoneMode } from '../lib/phone';
import { dateFormat } from '../lib/format';
import { SCHEDULES_CHANGED, scheduleError } from '../lib/schedule';
import { useSessionMeta } from '../state/app';
import type { BoardSession, PaneRef, Schedule } from '../types';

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
  /** Why what was scheduled for this stop is not sent any more. */
  const [ended, setEnded] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const choice = useSessionMeta().meta[`${session.provider}:${session.id}`];
  const resetMs = Date.parse(session.limit?.reset_at ?? '');
  const reset = Number.isFinite(resetMs) ? new Date(resetMs) : null;
  const [now, setNow] = useState(Date.now);
  const passed = resetMs <= now;
  useEffect(() => {
    if (!(resetMs > now)) return;
    // In steps: a long timer stands still while the computer sleeps.
    const timer = setTimeout(() => setNow(Date.now()), Math.min(resetMs - now + 50, 60_000));
    return () => clearTimeout(timer);
  }, [resetMs, now]);
  const fmt = dateFormat(lang, { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' });
  useEffect(() => {
    if (phoneMode()) return;
    let active = true;
    api.getSchedules().then(list => {
      if (!active) return;
      const mine = list.filter(s => s.provider === session.provider && s.resume?.session_id === session.id && s.prompt === CONTINUE && s.when.kind === 'once');
      // One being sent right now has no next run.
      const pending = mine.find(s => s.claimed_at || (s.enabled && s.next_run));
      setDone(pending ? pending.next_run ?? (pending.when.kind === 'once' ? pending.when.at : null) : null);
      const time = (s: Schedule) => Date.parse(s.failed_at ?? s.created_at);
      const last = pending ? undefined
        : mine.filter(s => s.last_error && !(time(s) < Date.parse(session.updated_at))).sort((a, b) => time(b) - time(a))[0];
      setEnded(last?.last_error ?? null);
      setLookupError(null);
    }, e => { if (active) setLookupError(e instanceof Error ? e.message : String(e)); }).finally(() => { if (active) setScheduleLoading(false); });
    return () => { active = false; };
  }, [session.id, session.provider, session.updated_at, attempt]);
  useEffect(() => {
    const again = () => setAttempt(n => n + 1);
    window.addEventListener(SCHEDULES_CHANGED, again);
    return () => window.removeEventListener(SCHEDULES_CHANGED, again);
  }, []);
  // The server may send it, or withdraw it when it continues the session by itself.
  useEffect(() => {
    if (!done) return;
    const timer = setInterval(() => setAttempt(n => n + 1), 30_000);
    return () => clearInterval(timer);
  }, [done]);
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
        model: choice?.model ?? undefined,
        effort: choice?.effort ?? undefined,
        fast: choice?.fast ?? undefined,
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
      window.dispatchEvent(new Event(SCHEDULES_CHANGED));
      if (r.session_id) onSwitch({ provider: session.provider, id: r.session_id });
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      setError(msg.includes('no_ready_account') ? t('profile.noReady') : profileError(t, msg));
    } finally {
      setContinuing(false);
    }
  };
  const note = error ?? (!done && ended ? scheduleError(t, ended) : null);
  return (
    <div className="limit-banner" role="status">
      <Clock size={14} aria-hidden="true" />
      <span className="limit-text">
        {reset ? t(passed ? 'limit.reset' : 'limit.stoppedUntil', { at: fmt.format(reset) }) : t('limit.stopped')}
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
          {t(passed ? 'limit.continueSoon' : 'limit.continueLater')}
        </Button>
      )}
      {!phoneMode() && session.provider === 'claude' && <>
        <Button type="button" small disabled={continuing} onClick={continueNow}>{t('profile.continue')}</Button>
        <span className="muted small">{t('profile.continueHint')}</span>
      </>}
      <a className="link-btn small" href="#/accounts">
        {t('limit.otherAccount')}
      </a>
      {note && <InlineError as="span" className="small" announce={false}>{note}</InlineError>}
    </div>
  );
}
