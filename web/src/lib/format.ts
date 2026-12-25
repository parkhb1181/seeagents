import type { BurnRecommendation, PublicAccount, QuotaWindow } from '../types';
import { accountHeadline, currentWindows, isExhausted, isScopedWindow, poolKey } from './quota';

export type Lang = 'ko' | 'en' | 'ja' | 'zh-CN';

// Building an Intl formatter is far slower than using one: keep one per language and options.
const formatters = new Map<string, unknown>();
function cached<F>(kind: string, lang: string, opts: object, make: () => F): F {
  const key = `${kind}|${lang}|${JSON.stringify(opts)}`;
  let f = formatters.get(key) as F | undefined;
  if (!f) {
    f = make();
    formatters.set(key, f);
  }
  return f;
}
export const numberFormat = (lang: string, opts: Intl.NumberFormatOptions = {}) =>
  cached('n', lang, opts, () => new Intl.NumberFormat(lang, opts));
export const dateFormat = (lang: string, opts: Intl.DateTimeFormatOptions = {}) =>
  cached('d', lang, opts, () => new Intl.DateTimeFormat(lang, opts));
const relativeFormat = (lang: string, opts: Intl.RelativeTimeFormatOptions) =>
  cached('r', lang, opts, () => new Intl.RelativeTimeFormat(lang, opts));

const unit = (lang: Lang, value: number, u: 'day' | 'hour' | 'minute' | 'second') =>
  numberFormat(lang, { style: 'unit', unit: u, unitDisplay: 'narrow' }).format(value);

/** "1m 12s", "3h 4m", "2d 3h" — the two most significant units. */
export function fmtDuration(totalSeconds: number, lang: Lang): string {
  const s = Math.max(0, Math.floor(totalSeconds));
  const d = Math.floor(s / 86400);
  const h = Math.floor((s % 86400) / 3600);
  const m = Math.floor((s % 3600) / 60);
  if (d > 0) return h > 0 ? `${unit(lang, d, 'day')} ${unit(lang, h, 'hour')}` : unit(lang, d, 'day');
  if (h > 0) return m > 0 ? `${unit(lang, h, 'hour')} ${unit(lang, m, 'minute')}` : unit(lang, h, 'hour');
  if (m > 0) return `${unit(lang, m, 'minute')} ${unit(lang, s % 60, 'second')}`;
  return unit(lang, s, 'second');
}

export function secondsUntil(iso: string | null | undefined, now = Date.now()): number | null {
  if (!iso) return null;
  const t = new Date(iso).getTime();
  return Number.isNaN(t) ? null : Math.round((t - now) / 1000);
}

export function fmtRelative(iso: string | null | undefined, lang: Lang, now = Date.now()): string {
  const diff = secondsUntil(iso, now);
  if (diff === null) return '—';
  const rtf = relativeFormat(lang, { numeric: 'auto', style: 'short' });
  const abs = Math.abs(diff);
  if (abs < 60) return rtf.format(0, 'second');
  if (abs < 3600) return rtf.format(Math.trunc(diff / 60), 'minute');
  if (abs < 86400) return rtf.format(Math.trunc(diff / 3600), 'hour');
  return rtf.format(Math.trunc(diff / 86400), 'day');
}

export function fmtTime(iso: string | null | undefined, lang: Lang, clock: '24h' | '12h'): string {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '—';
  return dateFormat(lang, { hour: 'numeric', minute: '2-digit', hour12: clock === '12h' }).format(d);
}

/** A message's time: the clock alone today, with the day before it on other days
 * (and the year when it is not this year), so an old time is never read as today's. */
export function fmtMessageTime(time: number, lang: Lang, clock: '24h' | '12h', now = Date.now()): string {
  const d = new Date(time);
  const today = new Date(now);
  const opts: Intl.DateTimeFormatOptions = { hour: 'numeric', minute: '2-digit', hour12: clock === '12h' };
  if (d.toDateString() === today.toDateString()) return dateFormat(lang, opts).format(d);
  if (d.getFullYear() !== today.getFullYear()) opts.year = 'numeric';
  return dateFormat(lang, { ...opts, month: 'short', day: 'numeric' }).format(d);
}

export function fmtDate(iso: string | null | undefined, lang: Lang): string {
  if (!iso) return '—';
  // Date-only strings are calendar days, not UTC instants.
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(iso);
  const d = m ? new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3])) : new Date(iso);
  if (Number.isNaN(d.getTime())) return '—';
  return dateFormat(lang, { month: 'short', day: 'numeric' }).format(d);
}

export function fmtCompact(n: number, lang: Lang): string {
  return numberFormat(lang, { notation: 'compact', maximumFractionDigits: 1 }).format(n);
}

export function fmtPercent(value: number | null | undefined): string {
  return value === null || value === undefined || Number.isNaN(value) ? '—' : `${Math.round(value)}%`;
}

export type Level = 'ok' | 'low' | 'critical' | 'unknown';

/** Quota bars are grey; below 20% amber, below 5% red. */
export function quotaLevel(remaining: number | null | undefined): Level {
  if (remaining === null || remaining === undefined || Number.isNaN(remaining)) return 'unknown';
  if (remaining < 5) return 'critical';
  if (remaining < 20) return 'low';
  return 'ok';
}

const SIX_HOURS = 6 * 3600;
const SIX_DAYS = 6 * 86400;

export function pickWindows(windows: QuotaWindow[]): {
  five: QuotaWindow | null;
  week: QuotaWindow | null;
} {
  // Scoped Spark/Opus/Sonnet limits belong in the details, not the main plan columns.
  let primary = windows.filter((w) => !/^(codex-add-|claude-limit-|agy-m-)/.test(w.id) && !/^seven_day_/.test(w.id));
  // Separate model pools (Antigravity's Gemini and Claude/GPT): the columns follow the pool
  // the account headline shows, rather than mixing a 5h limit of one pool with a weekly of another.
  const head = accountHeadline(windows);
  if (head.pooled && head.win && isScopedWindow(head.win)) {
    const key = poolKey(head.win);
    primary = primary.filter((w) => poolKey(w) === key);
  }
  const timed = primary.filter(
    (w): w is QuotaWindow & { window_seconds: number } =>
      w.window_seconds !== null && w.remaining_percent !== null,
  );
  const five =
    timed.filter((w) => w.window_seconds <= SIX_HOURS).sort((a, b) => a.window_seconds - b.window_seconds)[0] ??
    primary.find((w) => /5\s*h|session/i.test(`${w.id} ${w.label}`) && w.remaining_percent !== null) ??
    null;
  const week =
    timed.filter((w) => w.window_seconds >= SIX_DAYS)[0] ??
    primary.find((w) => /week/i.test(`${w.id} ${w.label}`) && w.remaining_percent !== null) ??
    null;
  return { five, week };
}

export function maskEmail(email: string | null | undefined, mask: boolean): string {
  if (!email) return '';
  if (!mask) return email;
  const [user, domain] = email.split('@');
  return `${user.slice(0, 1)}•••@${domain ? domain.replace(/^[^.]+/, '•••') : '•••'}`;
}

/** Mask addresses embedded in labels, paths and tooltips as well as standalone addresses. */
export function maskEmails(text: string, mask: boolean): string {
  return mask ? text.replace(/[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}/gi, (address) => maskEmail(address, true)) : text;
}

export function accountName(a: Pick<PublicAccount, 'label' | 'plan' | 'provider_name'>): string {
  return a.label?.trim() || [a.provider_name, a.plan].filter(Boolean).join(' ');
}

/**
 * Short name for quota rows: which service/model it is ("Claude Max"), and only when the
 * same service has two or more accounts, which one: "Claude Max (me@example.com)".
 */
export function modelName(
  a: Pick<PublicAccount, 'id' | 'label' | 'plan' | 'provider' | 'provider_name' | 'email'>,
  all: Pick<PublicAccount, 'id' | 'provider' | 'enabled'>[],
  mask = false,
): string {
  const base = [a.provider_name, a.plan].filter(Boolean).join(' ') || a.label;
  const siblings = all.filter((x) => x.provider === a.provider && x.enabled).length;
  if (siblings < 2) return maskEmails(base, mask);
  const who = a.email?.trim() || a.label?.trim();
  return maskEmails(who && who !== base ? `${base} (${who})` : base, mask);
}

/** On, and its provider is on in Settings. Older dashboards omit the provider's switch. */
export function accountInUse(a: PublicAccount): boolean {
  return a.enabled && a.provider_enabled !== false;
}

/** Older dashboards omit the advisor's decision. */
export function quotaEligible(a: PublicAccount): boolean {
  return accountInUse(a) && (a.quota_eligible ?? !a.last_error);
}

export function allQuotaFailed(accounts: PublicAccount[]): boolean {
  return accounts.some(accountInUse) && !accounts.some(quotaEligible);
}

export function topRecommendation(accounts: PublicAccount[], recs: BurnRecommendation[]): BurnRecommendation | undefined {
  return recs.find(r => accounts.some(a => a.id === r.account_id && quotaEligible(a)));
}

/** Keep previous readings visible below the advisor's list. */
export function displayAccounts(accounts: PublicAccount[], recs: BurnRecommendation[]): PublicAccount[] {
  return [...rankedAccounts(accounts, recs), ...accounts.filter(a => accountInUse(a) && !quotaEligible(a))];
}

export function rankedAccounts(accounts: PublicAccount[], recs: BurnRecommendation[]): PublicAccount[] {
  const rank = new Map(recs.map((r) => [r.account_id, r.rank]));
  return accounts
    .filter(quotaEligible)
    .sort((a, b) => (rank.get(a.id) ?? 999) - (rank.get(b.id) ?? 999));
}

/** The window shown where one number stands for an account: the 5-hour one, or the weekly
 *  one when that is used up (nothing runs then) or the plan has no 5-hour limit (Codex above $100). */
export function headlineWindow(windows: QuotaWindow[]): { win: QuotaWindow | null; weekly: boolean } {
  const { five, week } = pickWindows(windows);
  if (five && !(week && isExhausted(week))) return { win: five, weekly: false };
  return { win: week, weekly: week !== null };
}

/** Mean headline remaining (see headlineWindow) across eligible accounts. */
export function overallQuota(accounts: PublicAccount[]): number | null {
  const values = accounts
    .filter(quotaEligible)
    .map((a) => headlineWindow(currentWindows(a)).win?.remaining_percent)
    .filter((v): v is number => typeof v === 'number');
  if (values.length === 0) return null;
  return Math.round(values.reduce((s, v) => s + v, 0) / values.length);
}
