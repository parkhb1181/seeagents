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
  expect(html).toContain('Conversation bookmarks (1)');
  expect(html).toContain('aria-label="Remove bookmark"');
  expect(html).toContain('aria-label="Bookmark this message"');
  expect(html.match(/aria-label="Branch after this reply"/g)).toHaveLength(1);
  expect(html).toContain('data-message-key="2:0"');
});

it('keeps a prompt and its actions visible when its timestamp is malformed', () => {
  const events = [{ offset: 12, index: 0, kind: 'user', text: 'Retain this prompt', file: '', failed: false, timestamp: 'bad-time' }];
  const html = renderToStaticMarkup(<Transcript state={{ ...state, events }} live={false} changesOnly={false}
    prompt={{ onEdit: vi.fn(), onResend: vi.fn() }} />);
  expect(html).toContain('Retain this prompt');
  expect(html).toContain('aria-label="Send again"');
  expect(html).not.toContain('<time');
});

it('offers earlier pages when loaded events contain no file changes', () => {
  const html = renderToStaticMarkup(<Transcript state={state} live={false} changesOnly />);
  expect(html).toContain('tx-earlier');
  expect(html).toContain('No file changes in the loaded history');
});
