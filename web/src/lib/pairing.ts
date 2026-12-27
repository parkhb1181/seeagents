import type { TFn, TKey } from '../i18n';
import { errorText } from './apiError';

/** Pairing failures the desktop reports by code, each with what to do about it. */
const PAIRING_ERRORS: Record<string, TKey> = {
  phone_lab_off: 'phone.errors.labOff',
  lan_http_off: 'phone.errors.lanOff',
  direct_not_ready: 'phone.errors.directNotReady',
  no_lan_address: 'phone.errors.noLan',
  lan_bind_failed: 'phone.errors.noLan',
  too_many_devices: 'phone.errors.tooMany',
  bad_relay_url: 'phone.errors.badRelay',
  pairing_code_expired: 'phone.errors.expired',
  local_sessions_only: 'phone.errors.localOnly',
};

/** "Phone access could not start: …" with a known code put in words. */
export function pairingError(t: TFn, e: unknown): string {
  const code = e instanceof Error ? e.message : String(e);
  const key = PAIRING_ERRORS[code];
  return t('phone.error', { msg: key ? t(key) : code });
}

/** Refusals a phone gets (from the desktop or the relay) that no new QR would change. */
const PHONE_REFUSALS: Record<string, TKey> = {
  too_many_devices: 'phone.errors.tooMany',
  remote_storage_error: 'apiError.server',
  remote_closed: 'apiError.network',
  'HTTP 503': 'apiError.network',
  'Service Unavailable': 'apiError.network',
  'Bad Gateway': 'apiError.server',
  'Gateway Timeout': 'apiError.timeout',
  'Too Many Requests': 'apiError.rateLimited',
};

/** What the phone shows when pairing failed: what helps, which is not always a new QR. */
export function phonePairingError(t: TFn, e: unknown): string {
  const msg = e instanceof Error ? e.message : String(e);
  const key = PHONE_REFUSALS[msg];
  if (key) return t(key);
  const lost = errorText(t, e);
  return lost === msg ? t('phoneApp.pairFailedBody', { msg }) : lost;
}
