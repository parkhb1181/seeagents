/** Position a popover against its trigger, clamped to the viewport. */
export function popoverPosition(
  anchor: { left: number; right: number; top: number; bottom: number },
  size: { width: number; height: number },
  viewport: { width: number; height: number },
  align: 'left' | 'right',
  up: boolean,
) {
  const margin = 8;
  const gap = 4;
  const width = Math.min(size.width, Math.max(0, viewport.width - margin * 2));
  // An anchor can be at the very edge (a context click) or partly offscreen
  // after a scroll. Bound its vertical edges before measuring available space.
  const topEdge = Math.max(margin, Math.min(anchor.top, viewport.height - margin));
  const bottomEdge = Math.max(margin, Math.min(anchor.bottom, viewport.height - margin));
  const above = Math.max(0, topEdge - gap - margin);
  const below = Math.max(0, viewport.height - bottomEdge - gap - margin);
  const preferred = up ? above : below;
  const other = up ? below : above;
  const openUp = preferred < size.height && other > preferred ? !up : up;
  const maxHeight = openUp ? above : below;
  const height = Math.min(size.height, maxHeight);
  const left = Math.max(margin, Math.min(align === 'right' ? anchor.right - width : anchor.left, viewport.width - margin - width));
  const top = openUp ? topEdge - gap - height : bottomEdge + gap;
  return { left, top: Math.max(margin, Math.min(top, viewport.height - margin - height)), maxHeight, width };
}
