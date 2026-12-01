import { expect, it, vi } from 'vitest';
import { unreadNotices } from './Phone';

it('retrieves notices from zero immediately after desktop sequence numbers restart', async () => {
  const first = { last: 2, notices: [] };
  const second = { last: 2, notices: [{ seq: 2 }] };
  const load = vi.fn().mockResolvedValueOnce(first).mockResolvedValueOnce(second);
  await expect(unreadNotices(90, load)).resolves.toEqual({ reset: true, page: second });
  expect(load.mock.calls).toEqual([[90], [0]]);
});

it('keeps the cursor and uses only one request when no newer notices exist', async () => {
  const page = { last: 90, notices: [] };
  const load = vi.fn().mockResolvedValue(page);
  await expect(unreadNotices(90, load)).resolves.toEqual({ reset: false, page });
  expect(load.mock.calls).toEqual([[90]]);
});
