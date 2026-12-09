// The typewriter can lag behind the received text. Look ahead to the end of the
// header's separator so the first frame containing the table uses GFM markup.
const separator = /^ {0,3}\|?[ \t]*:?-+:?[ \t]*(?:\|[ \t]*:?-+:?[ \t]*)*\|?[ \t]*$/;
const pipe = /(?<!\\)\|/;
function columns(row: string) {
  return row.trim().replace(/^\||(?<!\\)\|$/g, '').split(pipe).length;
}

export function liveTableTail(source: string, visible: number): string | undefined {
  if (!source.includes('|')) return;
  let start = 0;
  let fence = '';
  let hasTable = false;
  while (start < visible) {
    const newline = source.indexOf('\n', start);
    const end = newline < 0 ? source.length : newline;
    const line = source.slice(start, end);
    const marker = /^ {0,3}(`{3,}|~{3,})/.exec(line)?.[1];
    if (marker) {
      if (!fence) fence = marker;
      else if (marker.startsWith(fence)) fence = '';
    } else if (!fence && pipe.test(line) && !/^(?: {4}|\t)/.test(line)) {
      const nextEnd = newline < 0 ? -1 : source.indexOf('\n', newline + 1);
      const next = newline < 0 ? '' : source.slice(newline + 1, nextEnd < 0 ? undefined : nextEnd);
      if (separator.test(next) && next.includes('|') && columns(next) === columns(line)) {
        hasTable = true;
        const separatorEnd = nextEnd < 0 ? source.length : nextEnd;
        if (visible <= separatorEnd) return source.slice(0, separatorEnd);
      } else if (!hasTable && nextEnd < 0 && /^[\s|:-]*$/.test(next)) {
        // A pipe in ordinary prose also waits until the next line or turn end
        // disambiguates it. Escaped pipes and fenced/indented code stay literal.
        return source.slice(0, start);
      }
    }
    start = end + 1;
  }
  return hasTable ? source.slice(0, visible) : undefined;
}
