/** Unified diff → files → hunks → lines, with the line numbers on each side. */

export interface DiffLine {
  kind: 'add' | 'del' | 'ctx';
  text: string;
  /** Line number in the old file (`del`, `ctx`). */
  old: number | null;
  /** Line number in the new file (`add`, `ctx`). */
  new: number | null;
}

export interface DiffHunk {
  header: string;
  lines: DiffLine[];
  /** The hunk as git wrote it (header and every line), for staging just this hunk. */
  raw: string;
}

export interface DiffFile {
  path: string;
  status: 'added' | 'deleted' | 'modified' | 'renamed';
  added: number;
  removed: number;
  hunks: DiffHunk[];
  binary: boolean;
  /** Not all of its lines are here: the diff was cut at it, or its content was left out. */
  partial?: boolean;
  /** Its part of the diff as sent, if it has one. */
  raw?: string;
}

/** The server's stand-in for the lines of a new file it does not send. */
const OMITTED = '@@ -0,0 +0,0 @@ ';

const HUNK = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@(.*)$/;

/** Git quotes paths with tabs, newlines or literal quotes even with core.quotePath=false. */
function diffPath(raw: string): string {
  const text = raw.replace(/\t$/, '');
  if (!text.startsWith('"')) return text.slice(2);
  const quoted = text.slice(1, -1).replace(/\\([\\"tnr])/g, (_, c: string) => ({ t: '\t', n: '\n', r: '\r' }[c] ?? c));
  return quoted.slice(2);
}

/** `cut`: the text ends too early, so its last file and block may not be whole. */
export function parseDiff(text: string, cut = false): DiffFile[] {
  const files: DiffFile[] = [];
  let file: DiffFile | null = null;
  let hunk: DiffHunk | null = null;
  let oldNo = 0;
  let newNo = 0;
  let from = 0;
  let next = 0;
  for (const line of text.split('\n')) {
    const at = next;
    next += line.length + 1;
    if (line.startsWith('diff --git ')) {
      if (file) file.raw = text.slice(from, at);
      from = at;
      const m = /^diff --git a\/(.+?) b\/(.+)$/.exec(line);
      const quoted = /^diff --git "(?:[^"\\]|\\.)*" ("(?:[^"\\]|\\.)*")$/.exec(line);
      file = { path: m ? m[2] : quoted ? diffPath(quoted[1]) : line.slice(11), status: 'modified', added: 0, removed: 0, hunks: [], binary: false };
      files.push(file);
      hunk = null;
      continue;
    }
    if (!file) continue;
    if (!hunk) {
      if (line.startsWith('+++ ') && line !== '+++ /dev/null') file.path = diffPath(line.slice(4));
      if (line.startsWith('--- ') && line !== '--- /dev/null') file.path = diffPath(line.slice(4));
      if (line.startsWith('new file')) file.status = 'added';
      else if (line.startsWith('deleted file')) file.status = 'deleted';
      else if (line.startsWith('rename to ')) {
        file.status = 'renamed';
        file.path = line.slice(10);
      } else if (line.startsWith('Binary files')) file.binary = true;
    }
    const h = HUNK.exec(line);
    if (h) {
      oldNo = Number(h[1]);
      newNo = Number(h[2]);
      hunk = { header: line, lines: [], raw: `${line}\n` };
      file.hunks.push(hunk);
      if (line.startsWith(OMITTED)) file.partial = true;
      continue;
    }
    if (!hunk) continue;
    if (line.startsWith('+') || line.startsWith('-') || line.startsWith(' ') || line.startsWith('\\')) hunk.raw += `${line}\n`;
    if (line.startsWith('+')) {
      hunk.lines.push({ kind: 'add', text: line.slice(1), old: null, new: newNo++ });
      file.added++;
    } else if (line.startsWith('-')) {
      hunk.lines.push({ kind: 'del', text: line.slice(1), old: oldNo++, new: null });
      file.removed++;
    } else if (line.startsWith(' ')) {
      hunk.lines.push({ kind: 'ctx', text: line.slice(1), old: oldNo++, new: newNo++ });
    }
    // "\ No newline at end of file" and blank trailing lines are skipped.
  }
  if (file) file.raw = text.slice(from);
  if (cut && file) file.partial = true;
  return files;
}

export interface LineNote {
  path: string;
  /** New-side line number (old-side for a removed line, marked with `removed`). */
  line: number;
  removed: boolean;
  code: string;
  note: string;
  /** The line is no longer in the diff as it was when the note was written. */
  outdated?: boolean;
}

/** The message that hands line notes to the agent. */
export function notesPrompt(notes: LineNote[], intro: string): string {
  const body = notes
    .map((n) => {
      const where = `${n.path}:${n.line}${n.removed ? ' (removed line)' : ''}${n.outdated ? ' (line changed since this note)' : ''}`;
      const code = n.code.trim() ? `\n  \`${n.code.trim().slice(0, 200)}\`` : '';
      return `- ${where}${code}\n  ${n.note.trim()}`;
    })
    .join('\n');
  return `${intro}\n\n${body}`;
}

/** One row of the side-by-side view: the old line on the left, the new on the right. */
export interface SplitRow {
  left: DiffLine | null;
  right: DiffLine | null;
}

/** Pairs each run of removed lines with the added lines that follow it. */
export function splitRows(lines: DiffLine[]): SplitRow[] {
  const rows: SplitRow[] = [];
  let i = 0;
  while (i < lines.length) {
    const l = lines[i];
    if (l.kind === 'ctx') {
      rows.push({ left: l, right: l });
      i++;
      continue;
    }
    const dels: DiffLine[] = [];
    const adds: DiffLine[] = [];
    while (i < lines.length && lines[i].kind === 'del') dels.push(lines[i++]);
    while (i < lines.length && lines[i].kind === 'add') adds.push(lines[i++]);
    for (let k = 0; k < Math.max(dels.length, adds.length); k++) rows.push({ left: dels[k] ?? null, right: adds[k] ?? null });
  }
  return rows;
}

/** The fenced block tagged `tag` in an agent's reply (the last one), trimmed. */
export function fencedBlock(text: string, tag: string): string | null {
  const re = new RegExp('```' + tag + '[^\\n]*\\n([\\s\\S]*?)\\n?```', 'g');
  let found: string | null = null;
  for (const m of text.matchAll(re)) found = m[1].trim();
  return found || null;
}

/** A PR draft: the first line is the title, the rest the body. */
export function splitDraft(draft: string): { title: string; body: string } {
  const [first, ...rest] = draft.split('\n');
  return { title: first.replace(/^#+\s*/, '').replace(/^title:\s*/i, '').trim(), body: rest.join('\n').trim() };
}
