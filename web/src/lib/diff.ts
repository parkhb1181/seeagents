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
}

export interface DiffFile {
  path: string;
  status: 'added' | 'deleted' | 'modified' | 'renamed';
  added: number;
  removed: number;
  hunks: DiffHunk[];
  binary: boolean;
}

const HUNK = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@(.*)$/;

export function parseDiff(text: string): DiffFile[] {
  const files: DiffFile[] = [];
  let file: DiffFile | null = null;
  let hunk: DiffHunk | null = null;
  let oldNo = 0;
  let newNo = 0;
  for (const line of text.split('\n')) {
    if (line.startsWith('diff --git ')) {
      const m = /^diff --git a\/(.+?) b\/(.+)$/.exec(line);
      file = { path: m ? m[2] : line.slice(11), status: 'modified', added: 0, removed: 0, hunks: [], binary: false };
      files.push(file);
      hunk = null;
      continue;
    }
    if (!file) continue;
    if (!hunk) {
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
      hunk = { header: line, lines: [] };
      file.hunks.push(hunk);
      continue;
    }
    if (!hunk) continue;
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
  return files;
}

export interface LineNote {
  path: string;
  /** New-side line number (old-side for a removed line, marked with `removed`). */
  line: number;
  removed: boolean;
  code: string;
  note: string;
}

/** The message that hands line notes to the agent. */
export function notesPrompt(notes: LineNote[], intro: string): string {
  const body = notes
    .map((n) => {
      const where = `${n.path}:${n.line}${n.removed ? ' (removed line)' : ''}`;
      const code = n.code.trim() ? `\n  \`${n.code.trim().slice(0, 200)}\`` : '';
      return `- ${where}${code}\n  ${n.note.trim()}`;
    })
    .join('\n');
  return `${intro}\n\n${body}`;
}
