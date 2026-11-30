import { describe, expect, it } from 'vitest';
import nacl from 'tweetnacl';
import { b64, open, pairProof, pairWrap, pairingFromHash, relayToken, seal, unb64 } from './phone';

describe('phone envelope', () => {
  it('round-trips and rejects a wrong key or a tampered box', () => {
    const key = nacl.randomBytes(32);
    const env = seal(key, { a: 1, s: '한글' });
    expect(open(key, env)).toEqual({ a: 1, s: '한글' });
    expect(open(nacl.randomBytes(32), env)).toBeNull();
    const c = unb64(env.c);
    c[0] ^= 1;
    expect(open(key, { ...env, c: b64(c) })).toBeNull();
  });

  it('base64url has no padding and round-trips', () => {
    const bytes = Uint8Array.from([251, 255, 0, 62, 63]);
    const text = b64(bytes);
    expect(text).not.toMatch(/[+/=]/);
    expect(Array.from(unb64(text))).toEqual(Array.from(bytes));
  });

  // Same tags and hash as src/phone_crypto.rs (sha256(tag || secret)).
  it('proof and wrap key match the desktop derivation', () => {
    const secret = new Uint8Array(32).fill(7);
    expect(pairProof(secret)).toBe(pairProof(secret));
    expect(pairWrap(secret)).toHaveLength(32);
    expect(b64(pairWrap(secret))).not.toBe(pairProof(secret));
    // Same values as src/phone_crypto.rs.
    expect(pairProof(secret)).toBe('GT1MLUbD5LkhKTZ2MbI3SXZmTa5pLuVjvQgugSYetZQ');
    expect(relayToken(secret)).toBe('kBJNEa0B8sFLsxBF9S4qC2qTBIJZEnOLqRefjMBqSCI');
  });
});

describe('pairingFromHash', () => {
  const secret = b64(new Uint8Array(32).fill(1));
  const d = 'd_' + '0'.repeat(32);
  it('reads the QR fragment', () => {
    const p = pairingFromHash(`#p=${secret}&d=${d}&r=${encodeURIComponent('https://relay.example')}`, 'https://relay.example');
    expect(p?.desktop).toBe(d);
    expect(p?.relay).toBe('https://relay.example');
    expect(p?.secret).toHaveLength(32);
  });
  it('refuses bad ids, short secrets and plain-http relays', () => {
    expect(pairingFromHash(`#p=${secret}&d=d_xyz`)).toBeNull();
    expect(pairingFromHash(`#p=${b64(new Uint8Array(8))}&d=${d}`)).toBeNull();
    expect(pairingFromHash(`#p=${secret}&d=${d}&r=${encodeURIComponent('http://evil.example')}`, 'http://evil.example')).toBeNull();
    // A link served from one place can never point the phone at another relay.
    expect(pairingFromHash(`#p=${secret}&d=${d}&r=${encodeURIComponent('https://evil.example')}`, 'https://relay.example')).toBeNull();
    expect(pairingFromHash(`#p=${secret}&d=${d}`, 'http://192.168.0.2:4748')?.relay).toBeNull();
    expect(pairingFromHash('#/settings')).toBeNull();
  });
});
