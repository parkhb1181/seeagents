import { afterEach, expect, it, vi } from 'vitest';

vi.mock('./phone', () => ({
  phoneMode: () => true,
  phoneRequest: vi.fn(),
}));
vi.mock('./auth', () => ({ currentToken: () => null }));

afterEach(() => vi.resetModules());

it('reads the board and approvals together and retains approvals if the board is still building', async () => {
  const { phoneRequest } = await import('./phone');
  const { api } = await import('../api');
  const board = { groups: { running: [] } };
  const approvals = [{ id: 'fixture' }];
  const transport = vi.mocked(phoneRequest);
  transport.mockResolvedValueOnce({ status: 200, body: { board_status: 200, board, approvals } });
  await expect(api.getPhoneBoard()).resolves.toEqual({ board, error: null, approvals });
  expect(transport).toHaveBeenCalledTimes(1);
  transport.mockResolvedValueOnce({ status: 200, body: { board_status: 503, board: { error: 'building' }, approvals } });
  const result = await api.getPhoneBoard();
  expect(result.board).toBeNull();
  expect(result.error).toMatchObject({ status: 503 });
  expect(result.approvals).toEqual(approvals);
});

it('falls back once for older desktops, then reads in parallel without probing again', async () => {
  const { phoneRequest } = await import('./phone');
  const { api } = await import('../api');
  const transport = vi.mocked(phoneRequest);
  transport.mockReset();
  transport.mockImplementation(async (_method, path) => path === '/api/phone/board' ? { status: 403, body: {} }
    : { status: 200, body: path === '/api/board' ? { groups: {} } : [] });
  await api.getPhoneBoard();
  await api.getPhoneBoard();
  expect(transport.mock.calls.map(call => call[1])).toEqual([
    '/api/phone/board', '/api/board', '/api/approvals', '/api/board', '/api/approvals',
  ]);
});
