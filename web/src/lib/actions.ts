// Small pure helpers behind the chat's convenience buttons (copy, resume, recall).

export function downloadBlob(blob: Blob, filename: string) {
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = filename;
  try { a.click(); } finally { URL.revokeObjectURL(a.href); }
}

/** Quote a path for a POSIX shell (single quotes, inner quotes escaped). */
export function shellQuote(s: string): string {
  return /^[\w@%+=:,./-]+$/.test(s) ? s : `'${s.replace(/'/g, `'\\''`)}'`;
}

/** The terminal command that resumes this session in its own CLI, or null when there is none. */
export function resumeCommand(provider: string, id: string, cwd?: string | null): string | null {
  const cmd =
    provider === 'claude'
      ? `claude --resume ${id}`
      : provider === 'codex'
        ? `codex resume ${id}`
        : provider === 'antigravity'
          ? `agy --conversation ${id}`
          : null;
  if (!cmd) return null;
  if (!cwd) return cmd;
  // A Windows folder is pasted into PowerShell (the default terminal), where 5.1 has
  // no `&&` and only single quotes are literal. `Stop` ends the line when the folder is gone.
  if (/^([A-Za-z]:[\\/]|\\\\)/.test(cwd)) return `Set-Location -LiteralPath ${powershellQuote(cwd)} -ErrorAction Stop; ${cmd}`;
  return `cd ${shellQuote(cwd)} && ${cmd}`;
}

/** Quote a path for PowerShell (single quotes, inner quotes doubled). */
function powershellQuote(s: string): string {
  return /^[\w:,.\\/-]+$/.test(s) ? s : `'${s.replace(/['‘’‚‛]/g, '$&$&')}'`;
}

/** The fence language of a Markdown code block (`language-ts` → `ts`). */
export function codeLanguage(className: string | undefined): string | null {
  const m = /(?:^|\s)language-([\w+#.-]+)/.exec(className ?? '');
  return m ? m[1] : null;
}

/**
 * Step through earlier messages with ↑/↓ in an empty composer.
 * `at` is the current position (-1 = not recalling); returns the new one and its text.
 */
export function recallStep(history: string[], at: number, dir: 'back' | 'forward'): { at: number; text: string } {
  if (history.length === 0) return { at: -1, text: '' };
  if (dir === 'back') {
    const next = at < 0 ? history.length - 1 : Math.max(0, at - 1);
    return { at: next, text: history[next] };
  }
  if (at < 0 || at >= history.length - 1) return { at: -1, text: '' };
  return { at: at + 1, text: history[at + 1] };
}

/** Distinct sent messages, oldest first, newest last (repeats keep their latest place). */
export function sentHistory(texts: string[], max = 50): string[] {
  const out: string[] = [];
  for (const raw of texts) {
    const t = raw.trim();
    if (!t) continue;
    const i = out.indexOf(t);
    if (i >= 0) out.splice(i, 1);
    out.push(t);
  }
  return out.slice(-max);
}

/** Copy text; falls back to a hidden textarea where the async clipboard is unavailable. */
export async function copyText(text: string): Promise<void> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return;
    }
  } catch {
    // fall through
  }
  const ta = document.createElement('textarea');
  ta.value = text;
  ta.setAttribute('readonly', '');
  ta.style.position = 'fixed';
  ta.style.opacity = '0';
  document.body.appendChild(ta);
  ta.select();
  const ok = document.execCommand('copy');
  ta.remove();
  if (!ok) throw new Error('copy failed');
}
