import { expect, it } from 'vitest';
import { translate, type TKey, type TParams } from '../i18n';
import { pairingError } from './pairing';

it('explains pairing failures the desktop reports by code', () => {
  const t = (k: TKey, p?: TParams) => translate('ko', k, p);
  const text = pairingError(t, new Error('lan_http_off'));
  expect(text).not.toContain('lan_http_off');
  expect(text).toContain(translate('ko', 'phone.errors.lanOff'));
  expect(pairingError(t, new Error('something_else'))).toContain('something_else');
});

it('tells how to get the QR back when local session mode blocks phones', () => {
  const t = (k: TKey, p?: TParams) => translate('ko', k, p);
  const text = pairingError(t, new Error('local_sessions_only'));
  expect(text).not.toContain('local_sessions_only');
  expect(text).toContain('로컬 세션 모드');
});
