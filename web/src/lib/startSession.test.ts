import { afterEach, expect, it, vi } from 'vitest';
import { api, ApiError } from '../api';
import { startSession } from './startSession';

afterEach(() => vi.restoreAllMocks());

it('keeps the request while only the relay or a check in front refuses it', async () => {
  const relayed = (status: number) => Object.assign(new ApiError(status, `HTTP ${status}`), { undelivered: true });
  const answers = [new ApiError(0, 'network error'), new ApiError(409, 'HTTP 409'), new ApiError(409, 'folder_missing'), relayed(429), relayed(413), new ApiError(429, 'x'), new ApiError(401, 'x'), new ApiError(409, 'start_pending'), null];
  const receipts: (string | undefined)[] = [];
  vi.spyOn(api, 'newSession').mockImplementation(async (payload) => {
    receipts.push(payload.receipt);
    const error = answers.shift();
    if (error) throw error;
    return { ok: true, provider: 'claude', cwd: '/w', hint: null, session_id: 's' };
  });
  const start = () => startSession('phone', { provider: 'claude', prompt: 'hi', permission: {} });
  for (let i = 0; i < 8; i++) await expect(start()).rejects.toThrow();
  await start();
  expect(receipts).toHaveLength(9);
  expect(new Set(receipts).size).toBe(1);
});

it('takes an empty or garbled success for no answer', async () => {
  const receipts: (string | undefined)[] = [];
  vi.spyOn(api, 'newSession').mockImplementation(async (payload) => { receipts.push(payload.receipt); return undefined as never; });
  const start = () => startSession('garbled', { provider: 'claude', prompt: 'hi', permission: {} });
  for (let i = 0; i < 2; i++) await expect(start()).rejects.toThrow('network error');
  expect(new Set(receipts).size).toBe(1);
});

it('repeats the same request after a lost answer, and a new one after any answer', async () => {
  const receipts: (string | undefined)[] = [];
  const answers = [new ApiError(0, 'network error'), new ApiError(503, 'x'), new ApiError(409, 'start_unconfirmed'), null, null];
  vi.spyOn(api, 'newSession').mockImplementation(async (payload) => {
    receipts.push(payload.receipt);
    const error = answers.shift();
    if (error) throw error;
    return { ok: true, provider: 'claude', cwd: '/w', hint: null, session_id: 's' };
  });
  const start = () => startSession('draft', { provider: 'claude', prompt: 'hi', permission: {} });
  for (let i = 0; i < 3; i++) await expect(start()).rejects.toThrow();
  await start();
  await start();
  expect(receipts[0]).toBeTruthy();
  expect(receipts.slice(0, 3)).toEqual([receipts[0], receipts[0], receipts[0]]);
  expect(new Set(receipts).size).toBe(3);
});
