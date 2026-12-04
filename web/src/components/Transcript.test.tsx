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

it('shows typing dots in the transcript immediately on send, even before the first recorded message', () => {
  const pending = [{ id: 1, key: 'codex:test', text: 'First prompt', at: 1, state: 'sending' as const }];
  const html = renderToStaticMarkup(<Transcript state={state} pending={pending} live={false} changesOnly={false} />);
  expect(html).toMatch(/class="tx-inner".*First prompt.*class="tx-live"/);
});

it('keeps typing dots while awaiting the record after delivery or while running', () => {
  const pending = [{ id: 1, key: 'codex:test', text: 'Prompt', at: 1, state: 'sent' as const }];
  expect(renderToStaticMarkup(<Transcript state={state} pending={pending} live={false} changesOnly={false} />)).toContain('class="tx-live"');
  expect(renderToStaticMarkup(<Transcript state={state} live changesOnly={false} />)).toContain('class="tx-live"');
});

it('does not show typing dots for failed sends, idle history or the changes-only view', () => {
  const pending = [{ id: 1, key: 'codex:test', text: 'Prompt', at: 1, state: 'failed' as const }];
  expect(renderToStaticMarkup(<Transcript state={state} pending={pending} live={false} changesOnly={false} />)).not.toContain('class="tx-live"');
  expect(renderToStaticMarkup(<Transcript state={state} live={false} changesOnly={false} />)).not.toContain('class="tx-live"');
  expect(renderToStaticMarkup(<Transcript state={state} live changesOnly />)).not.toContain('class="tx-live"');
});

it('keeps the status row across disconnect and recovery and renders the confirmed final answer once', async () => {
  const { createLiveStore } = await import('../lib/useLive');
  const { I18nContext, translate } = await import('../i18n');
  const feed = createLiveStore('fake');
  feed.set({ generation: 'test', version: 4, segment: 1, text: '최종 문장', user: null, done: true, running: false });
  const events = [{ offset: 42, index: 0, kind: 'assistant', text: '최종 문장', file: '', failed: false, timestamp: '' }];
  const render = () => renderToStaticMarkup(<I18nContext.Provider value={{ lang: 'ko', t: (key, args) => translate('ko', key, args) }}>
    <Transcript state={{ ...state, events }} feed={feed} live={false} changesOnly={false} />
  </I18nContext.Provider>);
  const now = vi.spyOn(Date, 'now');
  try {
    now.mockReturnValue(1000);
    feed.setConnection('disconnected');
    expect(render()).toContain('연결 끊김 · 다시 연결 중…');
    expect(render()).not.toContain('>다시 연결</button>');
    now.mockReturnValue(11_001);
    const prolonged = render();
    expect(prolonged).toContain('>다시 연결</button>');
    expect(prolonged).toContain('>기록 다시 불러오기</button>');
  } finally {
    now.mockRestore();
  }
  feed.setConnection('auth');
  const expired = render();
  expect(expired).toContain('다시 인증');
  expect(expired).toContain('>다시 연결</button>');
  expect(expired).toContain('>기록 다시 불러오기</button>');
  feed.setConnection('receiving');
  const restored = render();
  expect(restored).toContain('class="tx-connection"');
  expect(restored).not.toContain('다시 연결');
  expect(restored).toContain('data-message-key="42:0"');
  expect(restored).not.toContain('class="md tx-stream');
});

it('shows web searches and page reads in one collapsed row with stable status', async () => {
  const { I18nContext, translate } = await import('../i18n');
  const events = [
    { offset: 1, index: 0, kind: 'tool', text: 'query', file: '', failed: false, timestamp: '', tool_use_id: 's', web: { kind: 'search', status: 'running' } as const },
    { offset: 2, index: 0, kind: 'tool', text: 'query', file: '', failed: false, timestamp: '', tool_use_id: 's', web: { kind: 'search', status: 'done' } as const },
    { offset: 3, index: 0, kind: 'tool', text: 'https://example.com/path', file: '', failed: false, timestamp: '', tool_use_id: 'p', web: { kind: 'fetch', status: 'running' } as const },
  ];
  const render = (live: boolean) => renderToStaticMarkup(
    <I18nContext.Provider value={{ lang: 'ko', t: (key, args) => translate('ko', key, args) }}>
      <Transcript state={{ ...state, events }} live={live} changesOnly={false} />
    </I18nContext.Provider>,
  );
  const running = render(true);
  expect(running.match(/class="tx-cmds tx-web"/g)).toHaveLength(1);
  expect(running).toContain('웹 검색 1회 · 페이지 1개');
  expect(running).toContain('aria-expanded="false"');
  expect(running).toContain('title="실행 중"');
  expect(running).not.toContain('example.com');
  expect(running).not.toContain('tx-web-list');
  const done = render(false);
  expect(done).toContain('웹 검색 1회 · 페이지 1개');
  expect(done).toContain('title="완료"');
  expect(done).not.toContain('title="실행 중"');
});
