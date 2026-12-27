type ScrollGeometry = Pick<HTMLElement, 'scrollTop' | 'scrollHeight' | 'clientHeight' | 'clientWidth'>;

export function readScrollGeometry(el: ScrollGeometry): ScrollGeometry {
  return { scrollTop: el.scrollTop, scrollHeight: el.scrollHeight, clientHeight: el.clientHeight, clientWidth: el.clientWidth };
}

export function nearBottom({ scrollTop, scrollHeight, clientHeight }: ScrollGeometry) {
  return scrollHeight - scrollTop - clientHeight < 48;
}

export function scrollToEnd(el: ScrollGeometry): ScrollGeometry {
  // Let the browser clamp to the actual maximum, including end padding.
  el.scrollTop = el.scrollHeight;
  return readScrollGeometry(el);
}

export function scrollLayoutChanged(current: ScrollGeometry, previous: ScrollGeometry | null) {
  return !previous || current.scrollHeight !== previous.scrollHeight ||
    current.clientHeight !== previous.clientHeight || current.clientWidth !== previous.clientWidth;
}

/**
 * Content growth or a smaller viewport can put the bottom farther away without
 * the reader having scrolled up. A viewport resize can even reset scrollTop
 * (e.g. when the scrollbar changes on a phone). Only an upward movement with
 * the same viewport suspends an existing follow; getting back near the bottom
 * resumes it.
 */
export function followsScroll(el: ScrollGeometry, previous: ScrollGeometry | null, following: boolean) {
  return nearBottom(el) || (following && (!previous || el.scrollTop >= previous.scrollTop ||
    el.clientHeight !== previous.clientHeight || el.clientWidth !== previous.clientWidth));
}

/** Remembers where everything inside `host` is scrolled to. The browser forgets that when
 * `host` moves to another place in the page; the returned function puts it back. */
export function keepScroll(host: HTMLElement): () => void {
  const at = new Map<HTMLElement, [number, number]>();
  host.addEventListener('scroll', e => {
    const el = e.target as HTMLElement;
    if (el.clientHeight) at.set(el, [el.scrollTop, el.scrollLeft]);
  }, { capture: true, passive: true });
  return () => {
    for (const el of at.keys()) if (!host.contains(el)) at.delete(el);
    const places = [...at];
    const apply = () => { for (const [el, [top, left]] of places) { el.scrollTop = top; el.scrollLeft = left; } };
    apply();
    // Rows skipped by content-visibility get their real height a frame later; until then
    // the end is nearer than it was.
    if (places.length) requestAnimationFrame(() => requestAnimationFrame(apply));
  };
}
