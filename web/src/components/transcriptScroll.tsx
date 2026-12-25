import { Component, type ReactNode, type RefObject } from 'react';
import type { Block } from '../lib/blocks';

/** Prefetch just before the user reaches the first loaded block. */
export const EARLIER_THRESHOLD = 160;

export function shouldLoadEarlier(
  view: Pick<HTMLElement, 'scrollTop' | 'clientHeight'>,
  state: { hasOlder: boolean; older: string; synced: boolean; loading: boolean },
  jumping: boolean,
): boolean {
  return !jumping && view.clientHeight > 0 && view.scrollTop <= EARLIER_THRESHOLD &&
    state.hasOlder && state.synced && !state.loading && state.older === 'idle';
}

type VisibleAnchor = { key: string; /** The row it is listed in, for an item. */ item?: string; top: number };
type Snapshot = { anchors: VisibleAnchor[]; height: number; top: number };

function blockElements(inner: HTMLElement) {
  return Array.from(inner.querySelectorAll<HTMLElement>(':scope > [data-block-key]'));
}

/** The commands and searches listed in the open blocks of one row. */
function itemElements(inner: HTMLElement, row: string) {
  const el = blockElements(inner).find(el => el.dataset.blockKey === row);
  return Array.from(el?.querySelectorAll<HTMLElement>('[data-recap-item]') ?? []);
}

/** The single activity that gets a group heading above it in this update. */
export function newlyGrouped(before: (Block | Block[])[], after: (Block | Block[])[]): string | undefined {
  if (before === after) return;
  const groups = new Set(after.flatMap(row => Array.isArray(row) && row.length > 1 ? [row[0].key] : []));
  for (const row of before) if (Array.isArray(row) && row.length === 1 && groups.has(row[0].key)) return row[0].key;
}

/** Measure actual visible blocks rather than the total height, which includes
 * live replies, expanded bodies, and estimates for offscreen content. In the row
 * `grouped` the items move, not the row itself, so they count first. */
export function captureEarlierAnchor(box: HTMLElement, inner: HTMLElement, grouped?: string): Snapshot | null {
  if (!box.clientHeight) return null;
  const top = box.getBoundingClientRect().top;
  const anchors: VisibleAnchor[] = [];
  if (grouped) for (const el of itemElements(inner, grouped)) {
    const rect = el.getBoundingClientRect();
    if (rect.bottom > top && rect.top < top + box.clientHeight) anchors.push({ key: el.dataset.recapItem!, item: grouped, top: rect.top - top });
  }
  let before: VisibleAnchor | undefined;
  let after: VisibleAnchor | undefined;
  for (const el of blockElements(inner)) {
    const rect = el.getBoundingClientRect();
    const anchor = { key: el.dataset.blockKey!, top: rect.top - top };
    if (rect.bottom <= top) before = anchor;
    else if (rect.top >= top + box.clientHeight) {
      after = anchor;
      break;
    } else anchors.push(anchor);
  }
  if (!anchors.length) return null;
  // If a visible command/file group is re-keyed as older events join it,
  // prefer a nearby retained block over the total height delta.
  if (after) anchors.push(after);
  if (before) anchors.push(before);
  return { anchors, height: box.scrollHeight, top: box.scrollTop };
}

export function restoreEarlierAnchor(box: HTMLElement, inner: HTMLElement, snapshot: Snapshot): void {
  if (!box.clientHeight) return;
  const elements = new Map(blockElements(inner).map(el => [el.dataset.blockKey, el]));
  for (const anchor of snapshot.anchors) {
    const el = anchor.item ? itemElements(inner, anchor.item).find(el => el.dataset.recapItem === anchor.key) : elements.get(anchor.key);
    if (!el) continue;
    const top = el.getBoundingClientRect().top - box.getBoundingClientRect().top;
    // Relative correction: if native browser anchoring already did the work
    // this is zero. Concurrent tail growth does not affect the measurement.
    box.scrollTop += top - anchor.top;
    return;
  }
  // The first loaded group can merge with its older command/file group and
  // change key. Fall back to the height delta only if no visible key survived.
  box.scrollTop = snapshot.top + box.scrollHeight - snapshot.height;
}

interface Props {
  box: RefObject<HTMLDivElement | null>;
  inner: RefObject<HTMLDivElement | null>;
  stick: RefObject<boolean>;
  revision?: number;
  rows: (Block | Block[])[];
  onRestored?: () => void;
  children: ReactNode;
}

/** React's pre-mutation snapshot captures the user's position at the instant an
 * earlier page commits, not at request time (the user/live tail may have moved
 * during the fetch). No wrapper DOM, so transcript layout stays unchanged. The same
 * goes for a group heading that appears above an activity being read. */
export class EarlierScrollAnchor extends Component<Props, object, Snapshot | null> {
  getSnapshotBeforeUpdate(previous: Props): Snapshot | null {
    const { box, inner, revision, rows, stick } = this.props;
    if (stick.current || !box.current || !inner.current) return null;
    const grouped = newlyGrouped(previous.rows, rows);
    return previous.revision === revision && !grouped ? null : captureEarlierAnchor(box.current, inner.current, grouped);
  }

  componentDidUpdate(_previous: Props, _state: object, snapshot: Snapshot | null) {
    const { box, inner } = this.props;
    if (snapshot && box.current && inner.current) {
      restoreEarlierAnchor(box.current, inner.current, snapshot);
      this.props.onRestored?.();
    }
  }

  render() { return this.props.children; }
}
