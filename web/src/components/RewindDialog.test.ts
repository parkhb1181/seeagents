import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { hasUndo, RewindAction, RewindPreview } from './RewindDialog';
import { matchingCheckpoint, promptHash, type Checkpoint } from '../lib/checkpoints';

const at = Date.parse('2026-12-01T00:00:00Z');
const target = { offset: 100, text: 'fix   this\nplease', at: new Date(at).toISOString() };
const cp: Checkpoint = { n: 1, kind: 'turn', at: at - 100, prompt_hash: promptHash(target.text), partial: false, skipped: 0 };

describe('rewind', () => {
  it('matches only the unique complete pre-turn checkpoint', () => {
    expect(matchingCheckpoint([cp], target)).toEqual(cp);
    expect(matchingCheckpoint([cp], target, [{ ...target, offset: 1 }, target])).toBeUndefined();
    expect(matchingCheckpoint([cp, { ...cp, n: 2 }], target)).toBeUndefined();
    expect(matchingCheckpoint([{ ...cp, at: at + 1 }], target)).toBeUndefined();
    expect(matchingCheckpoint([{ ...cp, at: at - 31_000 }], target)).toBeUndefined();
    expect(matchingCheckpoint([{ ...cp, partial: true }], target)).toBeUndefined();
    expect(matchingCheckpoint([{ ...cp, kind: 'rewind' }], target)).toBeUndefined();
    expect(matchingCheckpoint([cp], { ...target, editOnly: true })).toBeUndefined();
    expect(matchingCheckpoint([cp], { ...target, after: true })).toBeUndefined();
  });
  it('renders an accessible message action and all preview change labels', () => {
    const button = renderToStaticMarkup(createElement(RewindAction, { onClick: () => {}, disabled: true }));
    expect(button).toContain('aria-label="Rewind to here"');
    expect(button).toContain('disabled');
    const html = renderToStaticMarkup(createElement(RewindPreview, { preview: { tree: 'tree', total: 4, files: [
      { path: 'changed.ts', change: 'modify' }, { path: 'new.ts', change: 'remove' }, { path: 'old.ts', change: 'restore' },
    ] } }));
    for (const s of ['4 affected files', 'Modify', 'Remove', 'Restore', 'changed.ts', 'new.ts', 'old.ts', '1 more file']) expect(html).toContain(s);
  });
});


it('allows only subsecond rounding for a second-precision timestamp', () => {
  const rounded = { ...target, at: '2026-12-01T00:00:00Z' };
  const later = { ...cp, at: at + 400 };
  expect(matchingCheckpoint([later], rounded)).toEqual(later);
  expect(matchingCheckpoint([later], target)).toBeUndefined();
  expect(matchingCheckpoint([later], rounded, [{ ...rounded, offset: 1 }, rounded])).toBeUndefined();
  expect(matchingCheckpoint([{ ...later, at: at + 1000 }], rounded)).toBeUndefined();
});

describe('undo file restore link', () => {
  it('is offered only when a saved pre-rewind state exists', () => {
    expect(hasUndo(undefined)).toBe(false);
    expect(hasUndo({ repo: true, conversation: true, checkpoints: [] })).toBe(false);
    expect(hasUndo({ repo: true, conversation: true, checkpoints: [cp] })).toBe(false);
    expect(hasUndo({ repo: true, conversation: true, checkpoints: [cp, { ...cp, n: 2, kind: 'rewind' }] })).toBe(true);
  });
});
