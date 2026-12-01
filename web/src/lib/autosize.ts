/**
 * What the message box needs after an edit, without field-sizing: a full re-measure
 * (shrinking needs height `auto`, a second layout) only when the line count changed
 * or the text was cleared or cut; growing only reads the height once.
 */
export function autosizeStep(prev: { lines: number; len: number }, text: string): { lines: number; len: number; action: 'full' | 'grow' | 'none' } {
  let lines = 1;
  for (let i = text.indexOf('\n'); i >= 0; i = text.indexOf('\n', i + 1)) lines++;
  const len = text.length;
  const action =
    lines !== prev.lines || (len < prev.len && (len === 0 || prev.len - len > 20)) ? 'full' : len > prev.len ? 'grow' : 'none';
  return { lines, len, action };
}
