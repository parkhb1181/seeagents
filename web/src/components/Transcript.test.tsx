import { act, create, type ReactTestRenderer } from 'react-test-renderer';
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
  expect(html).not.toMatch(/class="btn btn-small tx-earlier"[^>]* disabled/);
});

it('keeps the localized earlier-loading indicator and the retry control', () => {
  const loading = renderToStaticMarkup(<Transcript state={{ ...state, older: 'loading' }} live={false} changesOnly={false} />);
  expect(loading).toMatch(/class="btn btn-small tx-earlier"[^>]* disabled="" aria-busy="true"/);
  const failed = renderToStaticMarkup(<Transcript state={{ ...state, older: 'error' }} live={false} changesOnly={false} />);
  expect(failed).toContain('tx-earlier');
  expect(failed).not.toMatch(/class="btn btn-small tx-earlier"[^>]* disabled/);
  expect(failed).toContain('role="alert"');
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
  expect(html).toMatch(/class="tx-inner".*First prompt.*class="tx-live".*<span>Thinking<\/span>/);
});

it('labels an unfinished tool and stops naming it after a result or a new prompt', () => {
  const command = { offset: 1, index: 0, kind: 'command', text: 'Read src/main.rs', file: '', failed: false, timestamp: '' };
  const render = (events: typeof command[], pending: Parameters<typeof Transcript>[0]['pending'] = []) =>
    renderToStaticMarkup(<Transcript state={{ ...state, events }} live pending={pending} changesOnly={false} />);
  expect(render([command])).toContain('<span>Reading a file</span>');
  expect(render([command, { ...command, offset: 2, kind: 'result', text: 'done' }])).toContain('<span>Thinking</span>');
  expect(render([command], [{ id: 1, key: 'codex:test', text: 'Next prompt', at: 1, state: 'sending' }]))
    .toContain('<span>Thinking</span>');
});

it('shows the matching call and latest progress even when parallel tools are folded', async () => {
  const { createLiveStore } = await import('../lib/useLive');
  const feed = createLiveStore('codex:progress');
  const events = ['a', 'b'].map((tool_use_id, offset) => ({
    tool_use_id, offset, index: 0, kind: 'command', text: 'lookup ' + tool_use_id, file: '', failed: false, timestamp: '',
  }));
  const render = () => renderToStaticMarkup(<Transcript state={{ ...state, events }} live changesOnly={false} feed={feed} />);
  const snap = { version: 1, segment: 1, running: true, done: false, user: null, text: '',
    running_tools: [{ item_id: 'a', name: 'lookup', message: 'Page <2> [REDACTED]' }] };
  feed.set(snap);
  expect(render()).toContain('lookup a</span> · <span>Page &lt;2&gt; <span class="chip-hidden">hidden</span>');
  expect(render()).not.toContain('lookup b</span> ·');
  feed.set({ ...snap, version: 2, running_tools: [{ item_id: 'a', name: 'lookup', message: 'Page 3' }] });
  expect(render()).toContain('lookup a</span> · <span>Page 3');
  events.push({ ...events[0], kind: 'result', offset: 2, text: 'done' });
  expect(render()).not.toContain('Page 3');
  feed.set({ ...snap, version: 3, running: false, done: true });
  expect(render()).not.toContain('tx-tool-progress');
});

it('keeps progress beside an async question until a blocking question arrives', async () => {
  const { createLiveStore } = await import('../lib/useLive');
  const feed = createLiveStore('codex:questions');
  const ask = { id: 'a', provider: 'codex', session_id: 'questions', tool: 'request_user_input_async',
    detail: '', project: null, created_at: '', questions: [{ question: 'Color?', header: '', options: [], multiSelect: false }] };
  const snap = { version: 1, segment: 1, running: true, done: false, user: null, text: '',
    running_tools: [{ item_id: 'b', name: 'lookup', message: 'Page 3' }] };
  const render = () => renderToStaticMarkup(<Transcript state={state} live changesOnly={false} feed={feed} />);
  feed.set({ ...snap, approvals: [ask] });
  expect(render()).toContain('An agent is asking you');
  expect(render()).toContain('Page 3');
  feed.set({ ...snap, version: 2, approvals: [ask, { ...ask, id: 'c', tool: 'request_user_input' }] });
  expect(render()).toContain('An agent is asking you');
  expect(render()).not.toContain('Page 3');
});

it('shows Claude elapsed time once before the tool reaches the transcript', async () => {
  const { createLiveStore } = await import('../lib/useLive');
  const feed = createLiveStore('claude:progress');
  const snap = { version: 1, segment: 1, running: true, done: false, user: null, text: '' };
  const render = () => renderToStaticMarkup(<Transcript state={state} live changesOnly={false} feed={feed} />);
  feed.set({ ...snap, running_tools: [{ item_id: 'a', name: 'lookup', elapsed_seconds: 72 }] });
  expect(render().match(/1m 12s elapsed/g)).toHaveLength(1);
  feed.set({ ...snap, version: 2 });
  expect(render()).not.toContain('elapsed');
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
  expect(running).toContain('class="tx-cmds tx-web" data-block-key="1:0"');
  expect(running).toContain('aria-expanded="false"');
  expect(running).toContain('title="실행 중"');
  expect(running).not.toContain('example.com');
  expect(running).not.toContain('tx-web-list');
  const done = render(false);
  expect(done).toContain('웹 검색 1회 · 페이지 1개');
  expect(done).toContain('title="완료"');
  expect(done).not.toContain('title="실행 중"');
});

it('keeps the new prompt visible without a duplicate previous answer during ACP tool work', async () => {
  const { createLiveStore } = await import('../lib/useLive');
  const { addPending, observeNewestPage } = await import('../lib/live');
  const { findReplayRecord } = await import('./LiveTail');
  const key = 'antigravity:replayed-answer';
  const oldAnswer = 'Previous complete answer. '.repeat(20).trim();
  const prior = [
    { offset: 1, index: 0, kind: 'user', text: 'First prompt', file: '', failed: false, timestamp: '' },
    { offset: 2, index: 0, kind: 'assistant', text: oldAnswer, file: '', failed: false, timestamp: '' },
  ];
  const next = { offset: 3, index: 0, kind: 'user', text: 'New prompt', file: '', failed: false, timestamp: '' };
  const tool = { offset: 4, index: 0, kind: 'tool', text: 'read_file', file: '', failed: false, timestamp: '' };
  observeNewestPage(key, prior);
  const pending = addPending([], { id: 1, key, text: next.text, state: 'sending', at: 2000 }, []);
  const feed = createLiveStore(key);
  const snap = { generation: 'test', version: 5, segment: 2, user: { text: next.text, at: 2010 },
    text: '', running: true, done: false };
  feed.set(snap);
  // The provider replays the preceding full answer, even though we're in a new segment.
  feed.set({ ...snap, segment: 3, text: oldAnswer, version: 6 });
  const render = (events = prior, hasPending = true, synced = true) => renderToStaticMarkup(
    <Transcript state={{ ...state, events, synced }} feed={feed} live changesOnly={false} pending={hasPending ? pending : []} />);
  let html = render();
  expect(html).toContain('data-pending-id="1"');
  expect(html).toContain('New prompt');
  expect(html).not.toContain('class="md tx-stream');
  expect(html.split(oldAnswer)).toHaveLength(2);
  expect(render(prior, true, false)).not.toContain('class="md tx-stream');
  // The prompt and tool have now reached the transcript; the clone is still hidden.
  observeNewestPage(key, [...prior, next, tool]);
  html = render([...prior, next, tool], false);
  expect(html).toContain('read_file');
  expect(html).toContain('New prompt');
  expect(html).not.toContain('class="md tx-stream');
  expect(html.split(oldAnswer)).toHaveLength(2);
  const blocks = [
    { kind: 'user', key: '1:0', text: 'First prompt' },
    { kind: 'say', key: '2:0', text: oldAnswer },
    { kind: 'user', key: '3:0', text: next.text },
  ] as const;
  // Similar or growing text is not treated as an old full copy.
  feed.set({ ...snap, segment: 4, version: 7, text: oldAnswer + ' New content.' });
  expect(findReplayRecord(feed.replies().at(-1)!, [...blocks])).toBeUndefined();
  // An actual new message ID overrides the content-only heuristic.
  feed.set({ ...snap, segment: 5, version: 8, text: oldAnswer, message_id: 'new' });
  expect(findReplayRecord(feed.replies().at(-1)!, [
    blocks[0], { ...blocks[1], message_id: 'old' }, blocks[2],
  ])).toBeUndefined();
});

it('a pending next prompt does not prevent reconciliation of a late previous reply', async () => {
  const { createLiveStore } = await import('../lib/useLive');
  const { observeNewestPage, addPending } = await import('../lib/live');
  const key = 'antigravity:late-previous';
  const prior = [
    { offset: 1, index: 0, kind: 'user', text: 'First prompt', file: '', failed: false, timestamp: '' },
    { offset: 2, index: 0, kind: 'assistant', text: 'Previous answer', file: '', failed: false, timestamp: '' },
  ];
  observeNewestPage(key, prior);
  const pending = addPending([], { id: 1, key, text: 'Next prompt', state: 'sending', at: 2000 }, []);
  const feed = createLiveStore(key);
  const now = vi.spyOn(Date, 'now').mockReturnValue(2010);
  try {
    // This snapshot belongs to the first turn, although it arrived after the send.
    feed.set({ generation: 'test', version: 4, segment: 1, text: 'Previous answer',
      user: { text: 'First prompt', at: 1000 }, done: false, running: true });
  } finally { now.mockRestore(); }
  const html = renderToStaticMarkup(<Transcript state={{ ...state, events: prior }} feed={feed}
    live changesOnly={false} pending={pending} />);
  expect(html).toContain('Next prompt');
  expect(html).not.toContain('class="md tx-stream');
});

it('keeps an optimistic prompt between the older live reply and the new live reply', async () => {
  const { createLiveStore } = await import('../lib/useLive');
  const feed = createLiveStore('antigravity:queued');
  const first = { generation: 'test', version: 1, segment: 1, text: 'Older reply not yet saved', user: null, done: true, running: false };
  feed.set(first);
  const sentAt = feed.replies()[0].startedAt + 1;
  const now = vi.spyOn(Date, 'now').mockReturnValue(sentAt + 1);
  try {
    feed.set({ ...first, version: 2, segment: 2, text: 'New answer', done: true, user: { at: sentAt, text: 'Queued prompt' } });
  } finally { now.mockRestore(); }
  const html = renderToStaticMarkup(<Transcript state={state} feed={feed} live changesOnly={false}
    pending={[{ id: 1, key: 'antigravity:queued', text: 'Queued prompt', at: sentAt, state: 'sent' }]} />);
  expect(html.indexOf('Older reply not yet saved')).toBeLessThan(html.indexOf('Queued prompt'));
  expect(html.indexOf('Queued prompt')).toBeLessThan(html.indexOf('New answer'));
});

it.each(['Next request', 'First request'])('keeps a send-now message in place when the file records %s before the old reply', async next => {
  const { createLiveStore } = await import('../lib/useLive');
  const { addPending, observeNewestPage } = await import('../lib/live');
  const key = 'codex:steer-' + next;
  const event = (offset: number, kind: string, text: string) => ({
    offset, index: 0, kind, text, file: '', failed: false, timestamp: '',
  });
  const prior = [event(1, 'user', 'First request')];
  observeNewestPage(key, prior);
  const feed = createLiveStore(key);
  const first = { generation: 'stream', turn_id: 'turn', message_id: 'reply-1', version: 1,
    segment: 1, text: 'Earlier live reply', running: true, done: false, awaiting_record: true,
    user: { at: 1000, text: 'First request' } };
  feed.set(first);
  const at = feed.replies()[0].startedAt + 1;
  const pending = addPending([], { key, id: 1, text: next, at, state: 'sent' }, prior);
  const render = (events: typeof prior, sends = pending) => renderToStaticMarkup(
    <Transcript state={{ ...state, events }} feed={feed} pending={sends} live changesOnly={false} />);
  const check = (html: string) => {
    expect(html).toContain('Earlier live reply');
    expect(html.lastIndexOf(next)).toBeGreaterThan(html.indexOf('Earlier live reply'));
    expect(html.split(next).length - 1).toBe(next === 'First request' ? 2 : 1);
  };
  check(render(prior));
  // Codex updates the latest sent prompt without starting another reply segment.
  feed.set({ ...first, version: 2, user: { text: next, at } });
  const written = [...prior, event(3, 'user', next)];
  observeNewestPage(key, written);
  check(render(written));
  check(render(written, []));
  feed.set({ ...first, version: 3, segment: 2, message_id: 'reply-2', text: 'Following reply', user: { text: next, at } });
  const html = render(written, []);
  check(html);
  expect(html.indexOf('Following reply')).toBeGreaterThan(html.lastIndexOf(next));
  const caughtUp = [prior[0], event(2, 'assistant', first.text), written[1], event(4, 'assistant', 'Following reply')];
  check(render(caughtUp, []));
  expect(render(caughtUp, []).split(first.text)).toHaveLength(2);
});

it('renders one bubble per sent prompt while the file catches up with identical consecutive sends', async () => {
  const { addPending, observeNewestPage } = await import('../lib/live');
  const key = 'antigravity:repeat-input';
  const event = (offset: number, text: string) => ({
    offset, index: 0, kind: 'user', text, file: '', failed: false, timestamp: '',
  });
  const same = '전부 맞음 승인';
  const prior = [event(1, same)];
  observeNewestPage(key, prior);
  let pending = addPending([], { key, id: 1, text: same, at: 1000, state: 'sending' }, prior);
  pending = addPending(pending, { key, id: 2, text: same, at: 2000, state: 'sent' }, prior);
  const render = (events: typeof prior) => renderToStaticMarkup(
    <Transcript state={{ ...state, events }} live changesOnly={false} pending={pending} />);
  expect(render(prior).split(same)).toHaveLength(4);
  const one = render([...prior, event(2, same)]);
  expect(one.split(same)).toHaveLength(4);
  expect(one).not.toContain('data-pending-id="1"');
  expect(one).toContain('data-pending-id="2"');
  const both = render([...prior, event(2, same), event(3, same)]);
  expect(both.split(same)).toHaveLength(4);
  expect(both).not.toContain('data-pending-id');
});

it.each(['antigravity', 'claude', 'codex'])('retains %s prompts through delayed records, live transitions and repeated newest pages', async provider => {
  const { createPendingOutbox, observeNewestPage } = await import('../lib/live');
  const { createLiveStore } = await import('../lib/useLive');
  const { applyNewestPage, prependEarlierPage } = await import('../lib/blocks');
  const key = `${provider}:late-records`;
  const event = (offset: number, kind: string, text: string) => ({
    offset, index: 0, kind, text, file: '', failed: false, timestamp: '',
    ...(provider === 'antigravity' ? { step_index: offset } : {}),
  });
  const initial = [event(20, 'user', 'Earlier prompt'), event(30, 'assistant', 'Earlier answer')];
  let window = { events: initial, cursor: 20 as number | undefined };
  const page = (events: typeof initial, cursor: number) => ({events, has_older: true, next_before: cursor});
  observeNewestPage(key, initial, true);
  const outbox = createPendingOutbox();
  const feed = createLiveStore(key);
  const now = vi.spyOn(Date, 'now').mockReturnValue(1000);
  try {
    const text = '전부 맞음 승인';
    const id1 = outbox.add(key, text, text, window.events);
    outbox.sent(id1, key);
    const first = { generation: 'test', version: 1, segment: 1, user: { text, at: 1000 }, text: '', running: true, done: false };
    feed.set(first);
    now.mockReturnValue(15_000);
    const id2 = outbox.add(key, text, text, window.events);
    outbox.sent(id2, key);
    const render = () => renderToStaticMarkup(<Transcript state={{ ...state, events: window.events }}
      live={Boolean(feed.get()?.running)} changesOnly={false} pending={outbox.get()} feed={feed} />);
    const expectTwo = () => expect(render().split(text)).toHaveLength(3);
    expectTwo();

    // An earlier page, a replay of the previous AI answer, the next turn
    // boundary and a long provider write delay must not remove either send.
    window = prependEarlierPage(window, 20, page([event(10, 'user', 'Older prompt')], 10)) as typeof window;
    feed.set({ ...first, version: 2, text: 'Earlier answer' });
    expect(render().split('Earlier answer')).toHaveLength(2);
    feed.set({ ...first, version: 3, running: false, done: true });
    feed.set({ ...first, version: 4, segment: 2, user: { text, at: 15_000 } });
    now.mockReturnValue(250_000);
    outbox.reconcile(key, window.events);
    expectTwo();

    const one = [...initial, event(40, 'user', text)];
    observeNewestPage(key, one, true);
    // API has the record but its page has not yet been committed.
    outbox.reconcile(key, window.events);
    expect(outbox.get().map(p => p.id)).toEqual([id1, id2]);
    expectTwo();
    window = applyNewestPage(window, page(one, 20)) as typeof window;
    expectTwo(); // no duplicate in the very first render of the new page
    outbox.reconcile(key, window.events);
    expect(outbox.get().map(p => p.id)).toEqual([id2]);
    window = applyNewestPage(window, page(one, 20)) as typeof window; // unchanged/304
    outbox.reconcile(key, window.events);
    expectTwo();

    const both = [...one, event(50, 'user', text)];
    observeNewestPage(key, both, true);
    window = applyNewestPage(window, page(both, 20)) as typeof window;
    expectTwo();
    outbox.reconcile(key, window.events);
    expect(outbox.get()).toEqual([]);
    expectTwo();
  } finally { now.mockRestore(); }
});

it('keeps only one previous agy answer across a repeated send and transcript offset rewrite', async () => {
  const { addPending, observeNewestPage } = await import('../lib/live');
  const { createLiveStore } = await import('../lib/useLive');
  const key = 'antigravity:rewritten-replay';
  const event = (step_index: number, offset: number, kind: string, text: string) => ({
    step_index, offset, index: 0, kind, text, file: '', failed: false, timestamp: '',
  });
  const prior = [
    event(0, 0, 'assistant', 'AI first answer'),
    event(1, 100, 'user', 'Repeat prompt'),
    event(2, 200, 'assistant', 'AI previous answer'),
  ];
  observeNewestPage(key, prior);
  const pending = addPending([], { id: 1, key, text: 'Repeat prompt', state: 'sent', at: 2000 }, prior);
  const feed = createLiveStore(key);
  const next = { generation: 'test', version: 2, segment: 2, user: { text: 'Repeat prompt', at: 2010 },
    text: '', running: true, done: false };
  feed.set(next);
  const rewritten = prior.map(e => ({ ...e, offset: e.offset + 50 }));
  observeNewestPage(key, rewritten);
  feed.set({ ...next, version: 3, segment: 3, text: 'AI previous answer' });
  const render = (events = rewritten) => renderToStaticMarkup(
    <Transcript state={{ ...state, events }} feed={feed} live changesOnly={false} pending={pending} />);
  const html = render();
  expect(html.split('AI previous answer')).toHaveLength(2);
  expect(html).not.toContain('class="md tx-stream');
  expect(html.split('Repeat prompt')).toHaveLength(3);
  expect(html).toContain('data-pending-id="1"');
  const recorded = [...rewritten, event(3, 350, 'user', 'Repeat prompt')];
  observeNewestPage(key, recorded);
  expect(render(recorded).split('AI previous answer')).toHaveLength(2);
  expect(render(recorded).split('Repeat prompt')).toHaveLength(3);
  feed.set({ ...next, version: 4, segment: 3, text: 'AI new answer', done: true, running: false });
  const final = render(recorded);
  expect(final.split('AI previous answer')).toHaveLength(2);
  expect(final.split('AI new answer')).toHaveLength(2);
  expect(final).toContain('class="md tx-stream');
});

it('shows the latest agy prompt, hides its exact replay, and streams the next answer', async () => {
  const { addPending, observeNewestPage } = await import('../lib/live');
  const { createLiveStore } = await import('../lib/useLive');
  const key = 'antigravity:distinct-next-prompt';
  const event = (offset: number, kind: string, text: string) => ({
    offset, step_index: offset, index: 0, kind, text, file: '', failed: false, timestamp: '',
  });
  const prior = [
    event(1, 'assistant', 'AI1'),
    event(2, 'user', 'USER1'),
    event(3, 'assistant', 'AI2'),
  ];
  observeNewestPage(key, prior);
  const pending = addPending([], { id: 1, key, text: 'USER2', state: 'sent', at: 2000 }, prior);
  const feed = createLiveStore(key);
  const next = { generation: 'test', turn_id: 'acp:4:new', version: 2, segment: 2,
    user: { text: 'USER2', at: 2010 }, text: '', running: true, done: false };
  feed.set(next);
  feed.set({ ...next, version: 3, segment: 3, text: 'AI2' });
  const render = (events = prior) => renderToStaticMarkup(
    <Transcript state={{ ...state, events }} feed={feed} live changesOnly={false} pending={pending} />);
  const expectSingle = (html: string) => {
    expect(html.split('AI2')).toHaveLength(2);
    expect(html.split('USER2')).toHaveLength(2);
    expect(html.indexOf('AI2')).toBeLessThan(html.indexOf('USER2'));
  };
  expectSingle(render());
  expect(render()).toContain('data-pending-id="1"');
  expect(render()).not.toContain('class="md tx-stream');
  const recorded = [...prior, event(4, 'user', 'USER2')];
  observeNewestPage(key, recorded);
  expectSingle(render(recorded));
  expect(render(recorded)).not.toContain('data-pending-id');
  expect(render(recorded)).not.toContain('class="md tx-stream');

  feed.set({ ...next, version: 4, segment: 3, text: 'AI3' });
  const streaming = render(recorded);
  expectSingle(streaming);
  expect(streaming).toContain('class="md tx-stream tx-typing"');
  feed.set({ ...next, version: 5, segment: 3, text: 'AI3', running: false, done: true });
  const final = render(recorded);
  expectSingle(final);
  expect(final.split('AI3')).toHaveLength(2);
  expect(final.indexOf('USER2')).toBeLessThan(final.indexOf('AI3'));
});

it('hides the preceding agy answer even when it reaches the file after the next send', async () => {
  const { addPending, observeNewestPage } = await import('../lib/live');
  const { createLiveStore } = await import('../lib/useLive');
  const key = 'antigravity:late-answer-replay';
  const event = (step_index: number, kind: string, text: string) => ({
    offset: step_index * 100, step_index, index: 0, kind, text, file: '', failed: false, timestamp: '',
  });
  const before = [event(1, 'assistant', 'First reply'), event(2, 'user', 'First request')];
  observeNewestPage(key, before);
  const feed = createLiveStore(key);
  feed.set({ generation: 'test', turn_id: 'acp:3:old', version: 1, segment: 1,
    user: { at: 1000, text: 'First request' }, text: 'Completed reply', running: false, done: true });
  // The user saw the previous answer via live, but its file write is late.
  const pending = addPending([], { id: 1, key, text: 'Next request', state: 'sent', at: 2000 }, before);
  const next = { generation: 'test', turn_id: 'acp:4:new', version: 2, segment: 2,
    user: { at: 2010, text: 'Next request' }, text: '', running: true, done: false };
  feed.set(next);
  const prior = [...before, event(3, 'assistant', 'Completed reply')];
  observeNewestPage(key, prior);
  feed.set({ ...next, version: 3, segment: 3, text: 'Completed reply' });
  const render = (events = prior) => renderToStaticMarkup(
    <Transcript state={{ ...state, events }} feed={feed} live changesOnly={false} pending={pending} />);
  expect(render()).toContain('data-pending-id="1"');
  expect(render()).not.toContain('class="md tx-stream');
  expect(render().split('Completed reply')).toHaveLength(2);
  const recorded = [...prior, event(4, 'user', 'Next request')];
  observeNewestPage(key, recorded);
  expect(render(recorded)).not.toContain('class="md tx-stream');
  expect(render(recorded).split('Next request')).toHaveLength(2);
  feed.set({ ...next, version: 4, segment: 3, text: 'Next reply', done: true, running: false });
  expect(render(recorded).split('Next reply')).toHaveLength(2);
});

it('collapses interleaved exec and command rows without folding the next reply', () => {
  const events = ['exec', 'pwd', 'exec', 'exec', 'Reply', 'exec', 'exec'].map((text, offset) => ({
    text, offset, index: 0, kind: text === 'pwd' ? 'command' : text === 'Reply' ? 'assistant' : 'tool',
    file: '', failed: false, timestamp: '',
  }));
  const html = renderToStaticMarkup(<Transcript state={{ ...state, events }} live changesOnly={false} />);
  expect(html.match(/class="tx-cmds tx-activity"/g)).toHaveLength(2);
  expect(html).toMatch(/Activity \(4\).*Reply.*Activity \(2\)/);
  expect(html).not.toContain('class="muted small tx-tool"');
});

it('shows the same image attachment in a pending and a recorded message', () => {
  const note = '[Attached image: /path with spaces/attachments/20d002a2-e6a8-44c5-b9b1-b57b02ee42fb.png]';
  const recordText = 'My picture\n\n' + note;
  const pending = [{ id: 1, key: 'codex:test', text: 'My picture', recordText, at: 1, state: 'sending' as const }];
  const stored = [{ text: recordText, offset: 1, index: 0, kind: 'user', file: '', failed: false, timestamp: '' }];
  for (const html of [
    renderToStaticMarkup(<Transcript state={state} live pending={pending} changesOnly={false} />),
    renderToStaticMarkup(<Transcript state={{ ...state, events: stored }} live={false} changesOnly={false} />),
  ]) {
    expect(html).toContain('tx-thumbnail');
    expect(html).toContain('My picture');
    expect(html).not.toContain(note);
  }
});

it('opens the enclosing activity, command group and exact failed item for a recap jump', () => {
  const events = ['command', 'command', 'result', 'tool'].map((kind, offset) => ({
    offset, index: 0, timestamp: '', text: ['pwd', 'cargo test', 'failed line\nsecond detail', 'exec'][offset],
    kind, file: '', failed: kind === 'result', tool_use_id: ['a', 'b', 'b', 'c'][offset],
  }));
  const html = renderToStaticMarkup(<Transcript state={{ ...state, events }} live={false} changesOnly={false}
    reveal={{ block: '0:0', item: '1:0' }} />);
  expect(html).toMatch(/data-recap-item="1:0".*?aria-expanded="true"/s);
  expect(html).toContain('second detail');
  expect(html).toMatch(/data-recap-item="0:0".*?aria-expanded="false"/s);
});

it('keeps a history read error distinct from a disconnected live stream', async () => {
  const { ApiError } = await import('../api');
  const { createLiveStore } = await import('../lib/useLive');
  const { I18nContext, translate } = await import('../i18n');
  const feed = createLiveStore('history-retry');
  feed.setConnection('receiving');
  const html = renderToStaticMarkup(<I18nContext.Provider value={{ lang: 'en', t: (key, args) => translate('en', key, args) }}>
    <Transcript state={{ ...state, error: new ApiError(500, 'read failed') }} feed={feed} live={false} changesOnly={false} />
  </I18nContext.Provider>);
  expect(html).toContain('Could not load the transcript.');
  expect(html).toContain('Reload history');
  expect(html).not.toContain('Disconnected');
});

it('distinguishes an unconfirmed quiet turn from provider-confirmed activity', async () => {
  const { createLiveStore } = await import('../lib/useLive');
  const feed = createLiveStore('codex:health');
  for (const provider_active of [false, true]) {
    feed.set({ generation: 'g', version: provider_active ? 2 : 1, segment: 1, running: true,
      user: null, done: false, text: '', turn_health: { last_progress_at: 1700000000000, provider_active } });
    const html = renderToStaticMarkup(<Transcript state={state} live changesOnly={false} feed={feed} />);
    expect(html).toContain(provider_active ? 'Agent active · last activity' : 'Progress unconfirmed · last activity');
  }
});

it('reopens repeated prompts in their original turns and keeps an interrupted reply with its question', async () => {
  const { createLiveStore } = await import('../lib/useLive');
  const { observeNewestPage } = await import('../lib/live');
  const key = 'codex:cold-start-order';
  const event = (offset: number, kind: string, text: string) => ({
    offset, index: 0, kind, text, file: '', failed: false, timestamp: new Date(offset * 1000).toISOString(),
  });
  const events = [event(1, 'user', 'Repeated question'), event(2, 'assistant', 'Earlier reply'),
    event(4, 'user', 'Repeated question'), event(5, 'assistant', 'Latest reply')];
  observeNewestPage(key, events);
  const restore = (text: string, synced = true, error: Error | null = null) => {
    const feed = createLiveStore(key);
    const saved = { generation: 'saved', version: 1, segment: 1, text, user: { text: 'Repeated question', at: 1000 },
      recovered_at: 3000, done: true, running: false };
    feed.set(saved);
    return renderToStaticMarkup(<Transcript state={{ ...state, events, synced, error }} feed={feed} live={false} changesOnly={false} />);
  };
  expect(restore('Earlier reply').split('Earlier reply')).toHaveLength(2);
  const partial = restore('Unrecorded partial answer');
  expect(partial.indexOf('Unrecorded partial answer')).toBeGreaterThan(partial.indexOf('Earlier reply'));
  expect(partial.indexOf('Unrecorded partial answer')).toBeLessThan(partial.lastIndexOf('Repeated question'));
  expect(restore('Unrecorded partial answer', false)).not.toContain('Unrecorded partial answer');
  expect(restore('Unrecorded partial answer', false, new Error('offline'))).toContain('Unrecorded partial answer');
});

it('matches a restored answer without provider IDs even when it is clipped and several turns old', async () => {
  const { createLiveStore } = await import('../lib/useLive');
  const { sha256 } = await import('@noble/hashes/sha256');
  const { bytesToHex } = await import('@noble/hashes/utils');
  const text = 'Long original answer '.repeat(150).trim();
  const event = (offset: number, kind: string, body: string) => ({
    offset, kind, text: body, index: 0, timestamp: new Date(offset * 1000).toISOString(), failed: false, file: '',
  });
  const events = [event(1, 'user', 'First question'),
    { ...event(2, 'assistant', 'Long original …'), truncated: true, body_hash: bytesToHex(sha256(text)) },
    event(4, 'user', 'Second question'), event(5, 'assistant', 'Second reply'),
    event(6, 'user', 'Third question'), event(7, 'assistant', 'Third reply')];
  const feed = createLiveStore();
  feed.set({ version: 2, segment: 1, text, user: null, recovered_at: 3000, done: true, running: false });
  const html = renderToStaticMarkup(<Transcript state={{ ...state, events }} feed={feed} changesOnly={false} live={false} />);
  expect(html).toContain('Long original');
  expect(html).not.toContain('tx-stream');
});

it('reconciles a short checkpoint only when the identified preview already contains all its text', async () => {
  const { createLiveStore } = await import('../lib/useLive');
  const { sha256 } = await import('@noble/hashes/sha256');
  const { bytesToHex } = await import('@noble/hashes/utils');
  const partial = 'Initial progress.';
  const preview = partial + ' More progress.';
  const hash = bytesToHex(sha256(preview + ' Full output.'));
  const event = (offset: number, kind: string, text: string) => ({
    offset, kind, text, index: 0, file: '', failed: false, timestamp: new Date(offset * 1000).toISOString(),
  });
  const records = [event(1, 'user', 'First question'),
    { ...event(2, 'assistant', preview + '\n…'), truncated: true, body_hash: hash, turn_id: 'turn-1', message_id: 'reply-1' },
    event(4, 'user', 'Later question'), event(5, 'assistant', 'Another reply')];
  const restore = (text: string, message_id?: string) => {
    const feed = createLiveStore();
    feed.set({ version: 2, segment: 1, text, message_id, turn_id: 'turn-1', user: null,
      recovered_at: 3000, done: true, running: false, end_reason: 'interrupted' });
    return renderToStaticMarkup(<Transcript state={{ ...state, events: records }} feed={feed} changesOnly={false} live={false} />);
  };
  expect(restore(partial, 'reply-1').split(partial)).toHaveLength(2);
  expect(restore(partial, 'reply-2')).toContain('tx-stream');
  expect(restore(partial)).toContain('tx-stream');
  expect(restore('Independent wording', 'reply-1')).toContain('tx-stream');
  expect(restore(preview + ' More than the preview', 'reply-1')).toContain('tx-stream');
  expect(restore(preview + '\n…', 'reply-1')).toContain('tx-stream');
});

it('puts an unconfirmed restored send before a later recorded answer and preserves its recovery actions', () => {
  const text = 'Unconfirmed first question';
  const events = [{ offset: 2, index: 0, kind: 'assistant', text: 'Later recorded answer', file: '', failed: false,
    timestamp: new Date(2000).toISOString() }];
  const pending = [{ id: 3, key: 'codex:restore', at: 1000, text, state: 'unconfirmed' as const }];
  const html = renderToStaticMarkup(<Transcript state={{ ...state, events }} pending={pending} changesOnly={false} live={false} />);
  expect(html).toContain(text);
  expect(html.indexOf(text)).toBeLessThan(html.indexOf('Later recorded answer'));
  expect(html).toContain('tx-pending-fail');
});

it('offers a refused message that cannot be retried for the composer, with the reason', () => {
  const render = (copy?: boolean) => renderToStaticMarkup(<Transcript state={state} changesOnly={false} live={false}
    pending={[{ id: 4, key: 'codex:refused', at: 1000, text: 'look', state: 'failed', error: 'notes.txt is gone', copy }]} />);
  expect(render(true)).toContain('Not sent: notes.txt is gone');
  expect(render(true)).toContain('Copy to composer');
  expect(render(true)).not.toMatch(/Send again|Delivery unconfirmed/);
  expect(render()).toContain('Send again');
  expect(render()).not.toContain('Copy to composer');
});

it('offers to send the last message again under a turn that ended on an error', async () => {
  const event = (offset: number, kind: string, text: string, failed = false) => ({ offset, index: 0, kind, text, file: '', failed, timestamp: '' });
  const onResend = vi.fn();
  const mount = async (end: ReturnType<typeof event>[], more: object = {}) => {
    let view!: ReactTestRenderer;
    await act(async () => { view = create(<Transcript state={{ ...state, events: [event(1, 'user', 'first'), event(2, 'assistant', 'ok'), event(3, 'user', 'last one'), ...end] }}
      provider="claude" prompt={{ onEdit: vi.fn(), onResend }} changesOnly={false} live={false} {...more} />); });
    return view;
  };
  const buttons = (view: ReactTestRenderer) => view.root.findAll(n => n.type === 'button' && String(n.props.className).includes('tx-resend'));
  const apiError = event(4, 'assistant', 'API Error: 529 Overloaded');
  const view = await mount([apiError]);
  expect(buttons(view)).toHaveLength(1);
  await act(async () => buttons(view)[0].props.onClick());
  expect(onResend).toHaveBeenCalledExactlyOnceWith('last one');
  // Not while something runs, where nothing can be sent, or once the conversation went on.
  expect(buttons(await mount([apiError], { live: true }))).toHaveLength(0);
  expect(buttons(await mount([apiError], { prompt: undefined }))).toHaveLength(0);
  expect(buttons(await mount([apiError, event(5, 'assistant', 'Done after all.')]))).toHaveLength(0);
  expect(buttons(await mount([event(4, 'assistant', 'An API error is a status code.')]))).toHaveLength(0);
});

it('keeps the interrupted turn visible after restart, including after its answer was recorded', async () => {
  const { createLiveStore } = await import('../lib/useLive');
  const event = (offset: number, kind: string, text: string) => ({
    offset, kind, text, index: 0, file: '', failed: false, turn_id: 'a', timestamp: new Date(offset * 1000).toISOString(),
  });
  const feed = createLiveStore();
  const render = (text: string) => {
    feed.set({ done: true, running: false, version: 2, segment: 1, text, turn_id: 'a', user: null,
      end_reason: 'interrupted', recovered_at: 2500 });
    const events = [event(1, 'user', 'Question'), event(2, 'assistant', 'Earlier answer'), event(3, 'interrupted', ''),
      event(4, 'user', 'Later question')];
    return renderToStaticMarkup(<Transcript state={{ ...state, events }} feed={feed} live={false} changesOnly={false} />);
  };
  for (const answer of ['Earlier answer', 'Unrecorded partial reply']) {
    const html = render(answer);
    expect(html.split('Reply interrupted.')).toHaveLength(2);
    expect(html.indexOf(answer)).toBeGreaterThan(-1);
    expect(html.indexOf(answer)).toBeLessThan(html.indexOf('Reply interrupted.'));
    expect(html.indexOf('Reply interrupted.')).toBeLessThan(html.indexOf('Later question'));
  }
});

it('previews only completed agent messages on desktop, even when a record arrives early', async () => {
  const { createLiveStore } = await import('../lib/useLive');
  const feed = createLiveStore('codex:fixture');
  const text = 'saved to out/chart.png';
  const events = ['user', 'tool', 'assistant'].map((kind, offset) => ({
    kind, offset, index: 0, text, file: '', failed: false, timestamp: '',
  }));
  const render = (recorded: boolean) => renderToStaticMarkup(
    <Transcript state={{ ...state, events: recorded ? events : events.slice(0, 2) }} feed={feed} live changesOnly={false} />);
  const snap = { version: 1, segment: 1, running: true, done: false, user: null, text };
  feed.set(snap);
  expect(render(false)).not.toContain('tx-preview');
  expect(render(true)).not.toContain('tx-preview');
  feed.set({ ...snap, version: 2, running: false, done: true });
  expect(render(false).match(/tx-preview/g)).toHaveLength(1);
  expect(render(true).match(/tx-preview/g)).toHaveLength(1);
  const phone = vi.spyOn(await import('../lib/phone'), 'phoneMode').mockReturnValue(true);
  try { expect(render(true)).not.toContain('tx-preview'); } finally { phone.mockRestore(); }
});

it('shows the steps while the agent works and folds them once they are over', () => {
  const at = (offset: number, kind: string, more = {}) => ({ offset, index: 0, kind, text: '', file: '', failed: false, timestamp: '', ...more });
  const steps = (first: string, second: string) => at(3, 'plan', { plan: { op: 'set', steps: [{ text: 'Read it', status: first }, { text: 'Fix it', status: second }] } });
  const events = [at(1, 'user', { text: 'Go' }), at(2, 'command', { text: 'ls -la', note: 'List the files' }), at(4, 'command', { text: 'pwd', note: 'Find the folder' })];
  const render = (plan: ReturnType<typeof steps>, live: boolean) => renderToStaticMarkup(<Transcript
    state={{ ...state, events: [...events.slice(0, 2), plan, events[2]] as SessionEventsState['events'] }} live={live} changesOnly={false} />);
  const working = render(steps('done', 'running'), true);
  expect(working).toMatch(/plan-done.*Read it.*plan-running" aria-current="step".*Fix it.*class="tx-live"/);
  expect(working).toContain('Find the folder and 1 more');
  expect(working).not.toContain('Ran 2 commands');
  const over = render(steps('done', 'done'), false);
  expect(over).toContain('2 steps done');
  expect(over).not.toContain('Read it');
});
