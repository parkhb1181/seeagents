/**
 * A small line highlighter for the diff view: comments, strings, numbers and keywords
 * for the common languages, by file extension. It works line by line (a block comment
 * that spans lines is only coloured where its markers are), which is enough to read a
 * diff and keeps this module a few kilobytes. Loaded on demand.
 */

export type Token = { text: string; kind: 'kw' | 'str' | 'com' | 'num' | null };

interface Lang {
  line: string[];
  block?: [string, string];
  quotes: string;
  keywords: Set<string>;
}

const words = (s: string) => new Set(s.split(' '));

const C_LIKE = 'if else for while do return break continue switch case default try catch finally throw new delete typeof instanceof in of class extends super this null true false void const let var function async await yield import export from as static public private protected interface type enum implements package';
const LANGS: Record<string, Lang> = {
  js: { line: ['//'], block: ['/*', '*/'], quotes: '\'"`', keywords: words(`${C_LIKE} undefined readonly declare namespace keyof satisfies`) },
  rust: { line: ['//'], block: ['/*', '*/'], quotes: '"', keywords: words('as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait true type unsafe use where while Some None Ok Err') },
  go: { line: ['//'], block: ['/*', '*/'], quotes: '"`', keywords: words('break case chan const continue default defer else fallthrough for func go goto if import interface map package range return select struct switch type var nil true false') },
  c: { line: ['//'], block: ['/*', '*/'], quotes: '\'"', keywords: words(`${C_LIKE} int char long short float double bool unsigned signed struct union sizeof auto void fn val var fun override when is object data sealed internal open lateinit func let guard self nil`) },
  py: { line: ['#'], quotes: '\'"', keywords: words('and as assert async await break class continue def del elif else except False finally for from global if import in is lambda None nonlocal not or pass raise return True try while with yield self') },
  sh: { line: ['#'], quotes: '\'"', keywords: words('if then else elif fi for while do done case esac function in return local export set unset echo exit') },
  rb: { line: ['#'], quotes: '\'"', keywords: words('def end if elsif else unless while until for in do return class module self nil true false require yield begin rescue ensure') },
  sql: { line: ['--'], block: ['/*', '*/'], quotes: '\'"', keywords: words('select from where and or not insert into values update set delete create table index drop alter join left right inner outer on group by order having limit as null primary key references SELECT FROM WHERE AND OR NOT INSERT INTO VALUES UPDATE SET DELETE CREATE TABLE INDEX DROP ALTER JOIN LEFT RIGHT INNER OUTER ON GROUP BY ORDER HAVING LIMIT AS NULL PRIMARY KEY REFERENCES') },
  css: { line: [], block: ['/*', '*/'], quotes: '\'"', keywords: words('important media import keyframes from to') },
  toml: { line: ['#'], quotes: '\'"', keywords: words('true false') },
};

const EXT: Record<string, string> = {
  js: 'js', jsx: 'js', mjs: 'js', cjs: 'js', ts: 'js', tsx: 'js', mts: 'js', json: 'js',
  rs: 'rust', go: 'go',
  c: 'c', h: 'c', cc: 'c', cpp: 'c', hpp: 'c', java: 'c', kt: 'c', kts: 'c', swift: 'c', cs: 'c', scala: 'c', dart: 'c',
  py: 'py', sh: 'sh', bash: 'sh', zsh: 'sh', rb: 'rb', sql: 'sql', css: 'css', scss: 'css', toml: 'toml', yaml: 'toml', yml: 'toml',
};

export function langOf(path: string): string | null {
  const ext = path.split('.').pop()?.toLowerCase() ?? '';
  return EXT[ext] ?? null;
}

const isWord = (c: string) => /[\p{L}\p{N}_$]/u.test(c);

/** One line as coloured pieces (plain text when the language is unknown). */
export function highlightLine(text: string, lang: string | null): Token[] {
  const l = lang ? LANGS[lang] : undefined;
  if (!l || text.length > 2000) return [{ text, kind: null }];
  const out: Token[] = [];
  const push = (t: string, kind: Token['kind']) => {
    if (!t) return;
    const last = out[out.length - 1];
    if (last && last.kind === kind) last.text += t;
    else out.push({ text: t, kind });
  };
  let i = 0;
  while (i < text.length) {
    const rest = text.slice(i);
    if (l.line.some((m) => rest.startsWith(m))) {
      push(rest, 'com');
      break;
    }
    if (l.block && rest.startsWith(l.block[0])) {
      const end = rest.indexOf(l.block[1], l.block[0].length);
      const len = end < 0 ? rest.length : end + l.block[1].length;
      push(rest.slice(0, len), 'com');
      i += len;
      continue;
    }
    const c = text[i];
    if (l.quotes.includes(c)) {
      let j = i + 1;
      while (j < text.length && text[j] !== c) j += text[j] === '\\' ? 2 : 1;
      push(text.slice(i, j + 1), 'str');
      i = j + 1;
      continue;
    }
    if (/\d/.test(c) && (i === 0 || !isWord(text[i - 1]))) {
      const m = /^(0x[\da-fA-F_]+|[\d_]+(\.[\d_]+)?([eE][+-]?\d+)?)[a-zA-Z\d]*/.exec(rest);
      const len = m ? m[0].length : 1;
      push(text.slice(i, i + len), 'num');
      i += len;
      continue;
    }
    if (isWord(c)) {
      let j = i;
      while (j < text.length && isWord(text[j])) j++;
      const w = text.slice(i, j);
      push(w, l.keywords.has(w) ? 'kw' : null);
      i = j;
      continue;
    }
    push(c, null);
    i++;
  }
  return out;
}
