import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { SplitLine } from './Review';
import { Transcript, type SessionEventsState } from './Transcript';
import { translate } from '../i18n';

let view: ReactTestRenderer;
beforeEach(() => vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true));
afterEach(async () => {
  await act(async () => view?.unmount());
  vi.unstubAllGlobals();
});

// Escape that cancels a conversion in an input method, as browsers report it.
const composing = [{ isComposing: true, keyCode: 27 }, { isComposing: false, keyCode: 229 }];
const press = (tag: 'textarea' | 'input', nativeEvent: object, key = 'Escape') => act(async () => {
  view.root.findByType(tag).props.onKeyDown({ key, ctrlKey: true, nativeEvent });
});

it('keeps a review note open while its text is being composed', async () => {
  const line = { kind: 'add', text: 'x', old: null, new: 1 } as never;
  const onCancel = vi.fn();
  const onSave = vi.fn();
  await act(async () => {
    view = create(<table><tbody><SplitLine left={line} right={line} render={() => 'x'} editing={() => true}
      onStart={vi.fn()} onSave={onSave} onCancel={onCancel} /></tbody></table>);
  });
  for (const event of composing) {
    await press('textarea', event);
    await press('textarea', event, 'Enter');
  }
  expect(onCancel).not.toHaveBeenCalled();
  expect(onSave).not.toHaveBeenCalled();
  await press('textarea', { isComposing: false, keyCode: 27 });
  expect(onCancel).toHaveBeenCalledOnce();
});

it('keeps a bookmark name open while it is being composed', async () => {
  vi.stubGlobal('window', new EventTarget());
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} });
  const state: SessionEventsState = {
    events: [{ offset: 1, index: 0, kind: 'user', text: 'Question', file: '', failed: false, timestamp: '' }],
    hasOlder: false, older: 'idle', loading: false, error: null, partial: false, activeRun: false, synced: true,
    loadEarlier: vi.fn(), refresh: vi.fn(),
  };
  await act(async () => {
    view = create(<Transcript state={state} live={false} changesOnly={false} onChapter={vi.fn()} chapters={{ '1:0': 'First' }} />);
  });
  await act(async () => view.root.findAll((n) => n.type === 'button' && String(n.props.className).includes('chapter-toggle'))[0].props.onClick());
  const rename = `${translate('en', 'chapter.rename')} · First`;
  await act(async () => view.root.findAll((n) => n.type === 'button' && n.props['aria-label'] === rename)[0].props.onClick());
  for (const event of composing) await press('input', event);
  expect(view.root.findAllByType('input')).toHaveLength(1);
  await press('input', { isComposing: false, keyCode: 27 });
  expect(view.root.findAllByType('input')).toHaveLength(0);
});
