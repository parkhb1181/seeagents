import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { Transcript, type SessionEventsState } from './Transcript';

const state: SessionEventsState = {
  events: [], hasOlder: true, older: 'idle', loading: false, error: null,
  partial: false, activeRun: false, synced: true, loadEarlier: vi.fn(), refresh: vi.fn(),
};

it('keeps the earlier-page control available on a page with no visible events', () => {
  const html = renderToStaticMarkup(<Transcript state={state} live={false} changesOnly={false} />);
  expect(html).toContain('tx-earlier');
  expect(html).not.toMatch(/class="btn btn-small tx-earlier" disabled/);
});

it('renders a non-shell tool event without claiming that its command ran successfully', () => {
  const events = [{ offset: 1, index: 0, kind: 'tool', text: 'read_file', file: '', failed: false, timestamp: '' }];
  const html = renderToStaticMarkup(<Transcript state={{ ...state, events }} live={false} changesOnly={false} />);
  expect(html).toContain('tx-tool');
  expect(html).toContain('read_file');
  expect(html).not.toContain('tx-cmds');
});

it('offers chapter actions on both message roles and forks only assistant replies', () => {
  const events = [
    { offset: 1, index: 0, kind: 'user', text: 'Question', file: '', failed: false, timestamp: '' },
    { offset: 2, index: 0, kind: 'assistant', text: 'Answer', file: '', failed: false, timestamp: '' },
  ];
  const html = renderToStaticMarkup(<Transcript state={{ ...state, events }} live={false} changesOnly={false}
    fork={vi.fn()} onChapter={vi.fn()} chapters={{ '1:0': 'First', '3:0': null }} />);
  expect(html).toContain('Chapters (1)');
  expect(html).toContain('aria-label="Remove chapter"');
  expect(html).toContain('aria-label="Pin chapter"');
  expect(html.match(/aria-label="Fork from here"/g)).toHaveLength(1);
  expect(html).toContain('data-message-key="2:0"');
});
