import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, expect, it, vi } from 'vitest';
import { translate, type TKey } from '../i18n';
import { pair } from '../lib/phone';
import { PhoneGate } from './Phone';

vi.mock('../lib/phone', async (original) => ({
  ...(await original<typeof import('../lib/phone')>()),
  isPhoneOrigin: () => true,
  loadCreds: () => null,
  pairingFromHash: () => ({ secret: new Uint8Array(32), desktop: 'd', relay: null }),
  pair: vi.fn(),
}));

let view: ReactTestRenderer;
afterEach(async () => {
  await act(async () => view?.unmount());
  vi.unstubAllGlobals();
});

async function failWith(message: string): Promise<string> {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('window', new EventTarget());
  vi.stubGlobal('location', { hash: '#p=x' });
  vi.mocked(pair).mockRejectedValue(new Error(message));
  await act(async () => { view = create(<PhoneGate>{null}</PhoneGate>); });
  return JSON.stringify(view.toJSON());
}

// A new QR does not help with any of these: the one just scanned is still good.
it.each<[string, TKey]>([
  ['too_many_devices', 'phone.errors.tooMany'],
  ['remote_storage_error', 'apiError.server'],
  ['remote_closed', 'apiError.network'],
  ['Service Unavailable', 'apiError.network'],
  ['HTTP 503', 'apiError.network'],
  ['Gateway Timeout', 'apiError.timeout'],
  ['Too Many Requests', 'apiError.rateLimited'],
  ['Failed to fetch', 'apiError.network'],
  ['Load failed', 'apiError.network'],
])('says what helps when pairing fails with %s', async (message, key) => {
  const shown = await failWith(message);
  expect(shown).toContain(translate('en', key));
  expect(shown).not.toContain(message);
  expect(shown).not.toContain('new QR');
});

it.each(['bad_pairing_code', 'pairing_code_expired', 'bad_pairing_answer'])('asks for a new QR after %s', async (message) => {
  expect(await failWith(message)).toContain(translate('en', 'phoneApp.pairFailedBody', { msg: message }));
});
