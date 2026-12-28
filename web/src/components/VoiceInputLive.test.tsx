// @vitest-environment jsdom
import { act, createRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { api } from '../api';
import { VoiceInput } from './VoiceInput';

class Speech {
  static made: Speech[] = [];
  continuous = false;
  interimResults = false;
  onresult: ((e: unknown) => void) | null = null;
  onend: (() => void) | null = null;
  onerror: ((e: { error: string }) => void) | null = null;
  start = vi.fn();
  stop = vi.fn();
  abort = vi.fn();
  constructor() { Speech.made.push(this); }
  say(text: string, isFinal: boolean) { this.onresult?.({ resultIndex: 0, results: [{ isFinal, 0: { transcript: text } }] }); }
}

let root: Root;
let host: HTMLElement;
const onText = vi.fn();
const field = createRef<HTMLTextAreaElement>();
const show = (disabled = false) => act(() => root.render(<><textarea ref={field} /><VoiceInput field={field} disabled={disabled} onText={onText} /></>));
const button = () => host.querySelector('button')!;
const status = () => host.querySelector('.voice-live')?.textContent ?? '';

beforeEach(() => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  vi.useFakeTimers();
  Speech.made = [];
  onText.mockReset();
  vi.stubGlobal('webkitSpeechRecognition', Speech);
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
});
afterEach(() => { act(() => root.unmount()); host.remove(); vi.useRealTimers(); vi.unstubAllGlobals(); vi.restoreAllMocks(); });

it('keeps listening through pauses until it is stopped, and shows words before they are final', () => {
  show();
  act(() => button().click());
  const [s] = Speech.made;
  expect([s.continuous, s.interimResults]).toEqual([true, true]);
  act(() => s.say('고쳐', false));
  expect(status()).toContain('고쳐');
  expect(onText).not.toHaveBeenCalled();
  act(() => s.say('고쳐 줘', true));
  expect(onText.mock.calls).toEqual([['고쳐 줘']]);
  // The browser stops at a pause.
  act(() => { vi.advanceTimersByTime(5000); s.onerror?.({ error: 'no-speech' }); s.onend?.(); });
  expect(s.start).toHaveBeenCalledTimes(2);
  expect(button().getAttribute('aria-pressed')).toBe('true');
  // Two open results, of which only the second changed.
  act(() => s.onresult?.({ resultIndex: 1, results: [{ isFinal: false, 0: { transcript: '앞' } }, { isFinal: false, 0: { transcript: '뒤' } }] }));
  expect(status()).toContain('앞 뒤');
  const stop = vi.spyOn(s, 'stop');
  act(() => button().click());
  expect(stop).toHaveBeenCalled();
  act(() => { s.say('끝', true); s.onend?.(); });
  expect(onText).toHaveBeenLastCalledWith('끝');
  expect(s.start).toHaveBeenCalledTimes(2);
  expect(status()).toBe('');
});

it('says why it failed, and gives up on a browser that ends at once', () => {
  show();
  act(() => button().click());
  act(() => { Speech.made[0].onerror?.({ error: 'not-allowed' }); Speech.made[0].onend?.(); });
  expect(status()).toContain('blocked');
  act(() => button().click());
  act(() => { for (let i = 0; i < 5; i++) Speech.made[1].onend?.(); });
  expect(Speech.made[1].start.mock.calls.length).toBeLessThan(5);
  expect(button().getAttribute('aria-pressed')).toBe('false');
});

it('starts from the message box with the shortcut, and a locked box ends it', () => {
  show();
  const press = () => act(() => { field.current!.dispatchEvent(new KeyboardEvent('keydown', { code: 'KeyD', key: 'D', shiftKey: true, ctrlKey: true, bubbles: true, cancelable: true })); });
  press();
  expect(Speech.made).toHaveLength(1);
  show(true);
  expect(Speech.made[0].abort).toHaveBeenCalled();
  press();
  expect(Speech.made).toHaveLength(1);
});

it('asks the desktop app for the system dictation, with the box focused', async () => {
  vi.stubGlobal('__seeagentsDictation', true);
  const dictate = vi.spyOn(api, 'dictate').mockResolvedValue({ ok: false });
  show();
  await act(async () => { button().click(); });
  expect(dictate).toHaveBeenCalled();
  expect(document.activeElement).toBe(field.current);
  expect(Speech.made).toHaveLength(0);
  expect(status()).not.toBe('');
});

it('lets go of the microphone when its box goes out of sight', () => {
  show();
  act(() => button().click());
  const [s] = Speech.made;
  let seen = true;
  field.current!.checkVisibility = () => seen;
  act(() => { vi.advanceTimersByTime(1000); });
  expect(s.abort).not.toHaveBeenCalled();
  seen = false;
  act(() => { vi.advanceTimersByTime(1000); });
  expect(s.abort).toHaveBeenCalled();
  expect(button().getAttribute('aria-pressed')).toBe('false');
});
