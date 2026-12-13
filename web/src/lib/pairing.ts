import type { TFn, TKey } from '../i18n';

/** Pairing failures the desktop reports by code, each with what to do about it. */
const PAIRING_ERRORS: Record<string, TKey> = {
  lan_http_off: 'phone.errors.lanOff',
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
