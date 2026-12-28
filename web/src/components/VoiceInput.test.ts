import { afterEach, expect, it, vi } from 'vitest';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { VoiceInput, speechConstructor } from './VoiceInput';
import { HostSwitcher } from './Phone';

afterEach(() => vi.unstubAllGlobals());

it('keeps a disabled microphone where no browser recognition API exists', () => {
  vi.stubGlobal('window', {});
  const html = renderToStaticMarkup(createElement(VoiceInput, { disabled: false, field: { current: null }, onText: vi.fn() }));
  expect(html).toContain('disabled=""');
  expect(html).toContain('Voice input is not available in this browser.');
});

it('renders an accessible microphone for the prefixed browser API, disabled when the composer is locked', () => {
  class FakeRecognition {}
  vi.stubGlobal('window', { webkitSpeechRecognition: FakeRecognition });
  expect(speechConstructor(window)).toBe(FakeRecognition);
  const html = renderToStaticMarkup(createElement(VoiceInput, { disabled: true, field: { current: null }, onText: vi.fn() }));
  expect(html).toContain('aria-label="Start dictation"');
  expect(html).toContain('disabled=""');
});

it('renders both retained hosts, with the selected host marked', () => {
  vi.stubGlobal('localStorage', {
    getItem: () => JSON.stringify({ active: 'd_b', hosts: [
      { desktop: 'd_a', desktopName: 'Home' }, { desktop: 'd_b', desktopName: 'Office' },
    ] }),
  });
  const html = renderToStaticMarkup(createElement(HostSwitcher));
  expect(html).toContain('Home');
  expect(html).toContain('value="d_b" selected="">Office');
});
