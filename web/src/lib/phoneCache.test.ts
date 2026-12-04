import { describe, expect, it } from 'vitest';
import { b64, type PhoneCreds } from './phone';
import { readSnapshot, snapshotKey, writeSnapshot } from './phoneCache';
import { viewportBox } from './phoneViewport';

const pairing = (desktop = 'desktop-a', device = 'phone-a', key = 1): PhoneCreds => ({
  desktop, device, key: b64(new Uint8Array(32).fill(key)), name: 'Fixture', via: 'lan',
});
function storage() {
  const entries = new Map<string, string>();
  return {
    getItem: (key: string) => entries.get(key) ?? null,
    setItem: (key: string, value: string) => { entries.set(key, value); },
    removeItem: (key: string) => { entries.delete(key); },
  };
}

describe('phone startup snapshot', () => {
  it('restores an encrypted cache only for the same desktop/device and slot', () => {
    const store = storage();
    const host = pairing();
    const value = { events: [{ text: 'Fixture conversation' }] };
    writeSnapshot(host, 'chat', value, store, 1000);
    expect(store.getItem(snapshotKey(host, 'chat'))).not.toContain('Fixture conversation');
    expect(readSnapshot(host, 'chat', store, 2000)).toEqual(value);
    expect(readSnapshot(pairing('desktop-b'), 'chat', store, 2000)).toBeUndefined();
    expect(readSnapshot(pairing('desktop-a', 'phone-b'), 'chat', store, 2000)).toBeUndefined();
    store.setItem(snapshotKey(host, 'board'), store.getItem(snapshotKey(host, 'chat'))!);
    expect(readSnapshot(host, 'board', store, 2000)).toBeUndefined();
    expect(readSnapshot(pairing('desktop-a', 'phone-a', 2), 'chat', store, 2000)).toBeUndefined();
  });

  it('drops expired, oversized and invalid snapshots without preventing a fresh read', () => {
    const host = pairing();
    const store = storage();
    writeSnapshot(host, 'board', { groups: {} }, store, 1000);
    expect(readSnapshot(host, 'board', store, 1000 + 24 * 3600 * 1000 + 1)).toBeUndefined();
    expect(store.getItem(snapshotKey(host, 'board'))).toBeNull();
    writeSnapshot(host, 'board', { content: 'x'.repeat(600_000) }, store, 2000);
    expect(store.getItem(snapshotKey(host, 'board'))).toBeNull();
    store.setItem(snapshotKey(host, 'board'), 'bad JSON');
    expect(readSnapshot(host, 'board', store, 3000)).toBeUndefined();
  });
});

describe('phone viewport', () => {
  it.each([[667, 365], [844, 502], [932, 590]])('uses the visual height when the keyboard shrinks a %ipx-tall viewport', (height, keyboardHeight) => {
    expect(viewportBox(height, { height: keyboardHeight + .4, offsetTop: 34, scale: 1 })).toEqual({
      height: keyboardHeight, top: 34, keyboard: true,
    });
    expect(viewportBox(height, { height: height - 24, offsetTop: 0, scale: 1 })).toEqual({
      height: height - 24, top: 0, keyboard: false,
    });
  });
  it('leaves pinch zoom and unsupported visualViewport alone', () => {
    expect(viewportBox(844, { height: 422, offsetTop: 0, scale: 2 })).toBeNull();
    expect(viewportBox(844, undefined)).toBeNull();
  });
});
