import { describe, expect, it } from 'vitest';
import { notesPrompt, parseDiff } from './diff';

const SAMPLE = `diff --git a/src/a.rs b/src/a.rs
index 1..2 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -10,3 +10,4 @@ fn main() {
 keep
-old line
+new line
+added
 tail
\\ No newline at end of file
diff --git a/new.md b/new.md
new file mode 100644
--- /dev/null
+++ b/new.md
@@ -0,0 +1,2 @@
+# Title
+body
diff --git a/img.png b/img.png
Binary files a/img.png and b/img.png differ
`;

describe('parseDiff', () => {
  it('splits files and hunks with line numbers on each side', () => {
    const [a, n, img] = parseDiff(SAMPLE);
    expect(a.path).toBe('src/a.rs');
    expect(a.status).toBe('modified');
    expect([a.added, a.removed]).toEqual([2, 1]);
    expect(a.hunks[0].lines).toEqual([
      { kind: 'ctx', text: 'keep', old: 10, new: 10 },
      { kind: 'del', text: 'old line', old: 11, new: null },
      { kind: 'add', text: 'new line', old: null, new: 11 },
      { kind: 'add', text: 'added', old: null, new: 12 },
      { kind: 'ctx', text: 'tail', old: 12, new: 13 },
    ]);
    expect(n).toMatchObject({ path: 'new.md', status: 'added', added: 2, removed: 0 });
    expect(n.hunks[0].lines[0]).toEqual({ kind: 'add', text: '# Title', old: null, new: 1 });
    expect(img.binary).toBe(true);
    expect(n.raw).toMatch(/^diff --git a\/new\.md [^]*\n\+body\n$/);
    expect([a, n, img].map((f) => f.raw).join('')).toBe(SAMPLE);
  });

  it('turns notes into one message for the agent', () => {
    const text = notesPrompt(
      [
        { path: 'src/a.rs', line: 11, removed: false, code: 'new line', note: 'Use a constant here.' },
        { path: 'src/a.rs', line: 11, removed: true, code: 'old line', note: 'Why remove this?' },
      ],
      'Review notes:',
    );
    expect(text).toBe(
      'Review notes:\n\n- src/a.rs:11\n  `new line`\n  Use a constant here.\n- src/a.rs:11 (removed line)\n  `old line`\n  Why remove this?',
    );
  });
});
