import { renderToStaticMarkup } from 'react-dom/server';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, expect, it, vi } from 'vitest';
import { api } from '../api';
import type { Approval } from '../types';
import { ApprovalsBar } from './Approvals';

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const ask = (more: Partial<Approval>) => ({
  id: 'a', source: 'owned', provider: 'claude', session_id: 's', tool: 'Bash', detail: 'ls', project: 'app', created_at: '',
  allow_always: true, ...more,
}) as Approval;
const buttons = (a: Approval) => [...renderToStaticMarkup(<ApprovalsBar initial={[a]} />).matchAll(/<button[^>]*>([^<]*)</g)].map(m => m[1]);

it('lets a request that is not shown in full only be denied', () => {
  expect(buttons(ask({}))).toEqual(['Deny', 'Always allow in this session', 'Allow']);
  expect(buttons(ask({ truncated: true }))).toEqual(['Deny']);
  const questions = [{ question: 'Which?', options: [{ label: 'A' }], multiSelect: false }] as unknown as Approval['questions'];
  expect(buttons(ask({ truncated: true, questions }))).toEqual(['Deny']);
});

it('asks for requests only while the page is on screen, and at once when it is shown again', async () => {
  vi.useFakeTimers();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('location', new URL('http://localhost/'));
  vi.stubGlobal('window', new EventTarget());
  vi.stubGlobal('document', Object.assign(new EventTarget(), { hidden: false }));
  const get = vi.spyOn(api, 'getApprovals').mockResolvedValue([]);
  const show = (hidden: boolean) => act(async () => {
    Object.assign(document, { hidden });
    document.dispatchEvent(new Event('visibilitychange'));
  });
  let bar!: ReactTestRenderer;
  await act(async () => { bar = create(<ApprovalsBar />); });
  expect(get).toHaveBeenCalledTimes(1);
  await act(async () => { await vi.advanceTimersByTimeAsync(3000); });
  expect(get).toHaveBeenCalledTimes(2);
  await show(true);
  await act(async () => { await vi.advanceTimersByTimeAsync(60_000); });
  expect(get).toHaveBeenCalledTimes(2);
  await show(false);
  expect(get).toHaveBeenCalledTimes(3);
  await act(async () => { await vi.advanceTimersByTimeAsync(3000); });
  expect(get).toHaveBeenCalledTimes(4);
  await act(async () => bar.unmount());
  await show(false);
  expect(get).toHaveBeenCalledTimes(4);
});
