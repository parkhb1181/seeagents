import { Component, type ReactNode, type RefObject } from 'react';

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

type VisibleAnchor = { key: string; top: number };
type Snapshot = { anchors: VisibleAnchor[]; height: number; top: number };

function blockElements(inner: HTMLElement) {
  return Array.from(inner.querySelectorAll<HTMLElement>(':scope > [data-block-key]'));
}

/** Measure actual visible blocks rather than the total height, which includes
 * live replies, expanded bodies, and estimates for offscreen content. */
export function captureEarlierAnchor(box: HTMLElement, inner: HTMLElement): Snapshot | null {
  if (!box.clientHeight) return null;
  const top = box.getBoundingClientRect().top;
  const anchors: VisibleAnchor[] = [];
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
    const el = elements.get(anchor.key);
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
  onRestored?: () => void;
  children: ReactNode;
}

/** React's pre-mutation snapshot captures the user's position at the instant an
 * earlier page commits, not at request time (the user/live tail may have moved
 * during the fetch). No wrapper DOM, so transcript layout stays unchanged. */
export class EarlierScrollAnchor extends Component<Props, object, Snapshot | null> {
  getSnapshotBeforeUpdate(previous: Props): Snapshot | null {
    const { box, inner, revision, stick } = this.props;
    if (previous.revision === revision || stick.current || !box.current || !inner.current) return null;
    return captureEarlierAnchor(box.current, inner.current);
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
