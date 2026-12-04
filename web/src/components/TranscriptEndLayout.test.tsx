import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { Transcript, type SessionEventsState } from './Transcript';

it('keeps copy and fork on the final recorded assistant reply just as on previous replies', () => {
  const events = [
    { offset: 1, kind: 'user', text: 'First prompt' },
    { offset: 2, kind: 'assistant', text: 'First reply' },
    { offset: 3, kind: 'user', text: 'Next prompt' },
    { offset: 4, kind: 'assistant', text: 'Last reply' },
  ].map(event => ({ ...event, index: 0, file: '', failed: false, timestamp: '' }));
  const state: SessionEventsState = {
    events, hasOlder: false, older: 'idle', loading: false, error: null,
    partial: false, activeRun: false, synced: true, loadEarlier: vi.fn(), refresh: vi.fn(),
  };
  const html = renderToStaticMarkup(<Transcript state={state} live={false} changesOnly={false} fork={vi.fn()} />);
  const fork = 'aria-label="Branch after this reply"';
  const copy = 'aria-label="Copy message"';
  expect(html.match(/aria-label="Branch after this reply"/g)).toHaveLength(2);
  const last = html.slice(html.indexOf('data-message-key="4:0"'));
  expect(last).toContain('Last reply');
  expect(last).toContain(copy);
  expect(last).toContain(fork);
  const readOnly = renderToStaticMarkup(<Transcript state={state} live={false} changesOnly={false} />);
  expect(readOnly).not.toContain(fork);
  expect(readOnly.slice(readOnly.indexOf('data-message-key="4:0"'))).toContain(copy);
});
