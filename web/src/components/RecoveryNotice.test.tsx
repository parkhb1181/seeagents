import { act, create } from 'react-test-renderer';
import { afterEach, expect, it, vi } from 'vitest';
import * as poll from '../lib/poll';
import { RecoveryNotice } from './RecoveryNotice';

afterEach(() => { vi.unstubAllGlobals(); vi.restoreAllMocks(); });

it('says once that the recovery file was replaced, and again for a later one', () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const rows = new Map<string, string>();
  vi.stubGlobal('localStorage', {
    getItem: (k: string) => rows.get(k) ?? null,
    setItem: (k: string, v: string) => rows.set(k, v),
  });
  const read = vi.spyOn(poll, 'usePoll');
  const show = (recoveryRenewed: number | null) => {
    read.mockReturnValue({ data: { recoveryRenewed }, error: null, loading: false, refresh: vi.fn(), set: vi.fn() });
    let view!: ReturnType<typeof create>;
    act(() => { view = create(<RecoveryNotice />); });
    return view;
  };
  expect(show(null).toJSON()).toBeNull();
  const view = show(1000);
  act(() => view.root.findByType('button').props.onClick());
  expect(view.toJSON()).toBeNull();
  expect(show(1000).toJSON()).toBeNull();
  expect(show(2000).toJSON()).not.toBeNull();
});
