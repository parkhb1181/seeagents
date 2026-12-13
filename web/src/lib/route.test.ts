import { describe, expect, it } from 'vitest';
import { openHash, soloHash, parseHash, parseOpenKey } from './route';

describe('parseHash', () => {
  it('maps hashes to routes', () => {
    expect(parseHash('')).toEqual({ name: 'workspace', open: null, solo: null });
    expect(parseHash('#/')).toEqual({ name: 'workspace', open: null, solo: null });
    expect(parseHash('#/accounts')).toEqual({ name: 'accounts', open: null, solo: null });
    expect(parseHash('#/settings')).toEqual({ name: 'settings', open: null, solo: null });
    expect(parseHash('#/tray')).toEqual({ name: 'tray', open: null, solo: null });
    expect(parseHash('#/temporary')).toEqual({ name: 'temporary', open: null, solo: null });
    expect(parseHash('#/nope')).toEqual({ name: 'workspace', open: null, solo: null });
  });

  it('reads the session deep link on the workspace only', () => {
    expect(parseHash('#/?open=claude:abc-123').open).toBe('claude:abc-123');
    expect(parseHash('#/?open=codex%3A0199-x').open).toBe('codex:0199-x');
    expect(parseHash('#/?open=').open).toBeNull();
    expect(parseHash('#/settings?open=claude:abc').open).toBeNull();
  });

  it('round-trips with openHash', () => {
    const hash = openHash('codex', 'id with space&x=1');
    expect(parseHash(hash)).toEqual({ name: 'workspace', open: 'codex:id with space&x=1', solo: null });
  });

  it('reads a solo window', () => {
    expect(parseHash('#/?solo=claude%3Aabc')).toEqual({ name: 'workspace', open: null, solo: 'claude:abc' });
    expect(parseHash(soloHash('codex', 'x-1')).solo).toBe('codex:x-1');
  });
});

describe('parseOpenKey', () => {
  it('accepts claude and codex sessions', () => {
    expect(parseOpenKey('claude:abc')).toEqual({ provider: 'claude', id: 'abc' });
    expect(parseOpenKey('codex:a:b')).toEqual({ provider: 'codex', id: 'a:b' });
  });

  it('rejects anything else', () => {
    for (const bad of [null, '', 'claude', 'claude:', ':abc', 'gemini:abc', 'javascript:alert(1)']) {
      expect(parseOpenKey(bad)).toBeNull();
    }
  });
});
