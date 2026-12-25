/** Web addresses an agent mentions in a message, for the "open" buttons under it. */

export interface FoundLink {
  url: string;
  /** Short label: `localhost:3000`, `example.com/docs`. */
  label: string;
  /** Points at this computer (`localhost`, `127.0.0.1`, `0.0.0.0`, `[::1]`). */
  local: boolean;
}

const URL_RE = /(?<![a-z0-9])https?:\/\/(?:\[[0-9a-f:.]+\])?(?:[^\s<>"'`()\]]|\([^\s<>"'`()]*\))*/gi;
// A bare `localhost:3000/path` (no scheme), common in dev-server output.
const BARE_LOCAL_RE = /(?<![\w/.:-])(?:localhost|127\.0\.0\.1|0\.0\.0\.0):\d{2,5}(?:\/[^\s<>"'`)\]]*)?/gi;
const LOCAL_HOSTS = new Set(['localhost', '127.0.0.1', '0.0.0.0', '[::1]', '::1']);
/** Placeholders in docs and examples, never worth a button. */
const SKIP_HOSTS = /(^|\.)(example\.(com|org|net)|example)$/i;

/** Letters of languages that write on right behind an address, and full-width punctuation. */
const LETTER = '[\\p{Script=Hangul}\\p{Script=Han}\\p{Script=Hiragana}\\p{Script=Katakana}ー]';
const WIDE = '[\\u3001-\\u3003\\u3008-\\u3011\\u3014-\\u301b\\uff01-\\uff0f\\uff1a-\\uff20\\uff3b-\\uff3d\\uff5b-\\uff65·…“”‘’]';
/** Full-width brackets and quotes, each opening one before its closing one. */
const PAIRS = '（）「」『』【】《》〈〉“”‘’';
/** Where a sentence may go on: bold or struck text closes, or such a letter or mark follows. */
const JOINT_RE = new RegExp(`[*_~]+(?=${LETTER}|${WIDE})|[*~]+(?=\\()|(?<=[A-Za-z0-9)]|__)(?=${LETTER})|(?<=[A-Za-z0-9/)]|__)(?=${WIDE})|(?<=${LETTER}|[）」』】》〉”’])(?=[、。，；）」』】》〉”’])`, 'gu');
const LETTER_RE = new RegExp(LETTER, 'u');
/** In a path, a query or behind `#…` only these end it: `/wiki/C언어` and `/wiki/Python入門` are
 * page names. Japanese and Chinese go on without a space, so what follows does not matter,
 * except behind `の`, `と` and `も` (`/wiki/Cの歴史`). */
const PARTICLE_RE = new RegExp(`^(?:を|で|に|は|が|へ|から|まで|的|了|是|请|查看|打开|进行|访问|即可|可以|(?:에서(?:는|도)?|에(?:는|도)?|으?로(?:는|도)?|까지|부터|을|를|은|는|이|가|와|과|의|도|입니다|이고|이며|の|と|も)(?:[^\\p{L}\\p{N}]*$|${WIDE}))`, 'u');
/** `test한국.kr` is a host name of its own. */
const HOST_GOES_ON_RE = new RegExp(`^${LETTER}+[^/?#:]*\\.[\\p{L}]`, 'u');

const count = (text: string, mark: string) => text.split(mark).length - 1;

/** `text` without the marks at its end that close some in `open`; those go from `open` too. */
function closeMarks(text: string, open: string[]): string {
  for (;;) {
    const run = /(?:\*+|_+|~+)$/.exec(text)?.[0] ?? '';
    const same = open.filter(m => m[0] === run[0]);
    // `***` closes both a `**` and a `*`.
    const mark = [same.join(''), ...same].sort((a, b) => b.length - a.length).find(m => m && run.endsWith(m));
    if (!mark) return text;
    if (same.includes(mark)) open.splice(open.lastIndexOf(mark), 1);
    else open.splice(0, open.length, ...open.filter(m => m[0] !== run[0]));
    text = text.slice(0, -mark.length);
  }
}

/** Marks of emphasis still open at the end of `before`, on its last line. Of a very long line
 * only the end is read, as this is asked for every address in it. */
function openMarks(before: string): string[] {
  const line = before.slice(Math.max(before.lastIndexOf('\n') + 1, before.length - 2000));
  const open: string[] = [];
  // Code and other addresses open nothing.
  const parts = /(`+).*?(?:\1|$)|https?:\/\/[^\s<>"'`)]+|\*+|_+|~+/gi;
  for (let m = parts.exec(line); m; m = parts.exec(line)) {
    if (/^h/i.test(m[0])) parts.lastIndex = m.index + (trim(m[0], [...open]).length || 4);
    if (!/^[*_~]/.test(m[0])) continue;
    const prev = line[m.index - 1] ?? ' ';
    const next = line[parts.lastIndex] ?? '';
    // Inside a word `_` is a part of it (`snake_case`).
    const word = m[0][0] === '_' ? /[\p{L}\p{N}]/u : /(?!)/;
    if (/\S/.test(prev) && !word.test(next) && closeMarks(m[0], open) !== m[0]) continue;
    if (!/\s/.test(next) && !word.test(prev)) open.push(m[0]);
  }
  return open;
}

/** The address at the start of `raw` (no spaces), without what belongs to the sentence:
 * punctuation, closing emphasis, and letters such as the Korean `에서` right behind it.
 * `before` is the text in front of it: closing marks go only when they are open there. */
export function trimAddress(raw: string, before = ''): string {
  return trim(raw, /[*_~]/.test(raw) ? openMarks(before) : []);
}

function trim(raw: string, open: string[]): string {
  let u = raw;
  const host = /^https?:\/\//i.exec(raw)?.[0].length ?? 0;
  const inPath = (head: string) => /[/?#]/.test(head.slice(host));
  for (const m of raw.matchAll(JOINT_RE)) {
    let head = raw.slice(0, m.index);
    const rest = raw.slice(m.index);
    if (m[0]) {
      // No mark is a part of a host or a port; in a path it is, unless it closes one before the address.
      if (inPath(head)) {
        const next = rest.slice(m[0].length);
        // `/한국_역사`: a `_` closes only in front of a particle.
        if (m[0].endsWith('_') && LETTER_RE.test(next[0]) && !PARTICLE_RE.test(next)) continue;
        const marked = head + m[0];
        head = closeMarks(marked, open);
        if (head === marked) continue;
      }
    } else if (LETTER_RE.test(rest[0])) {
      if (count(head, '(') > count(head, ')')) continue;
      if (inPath(head) ? !PARTICLE_RE.test(rest) : !/:\d+$/.test(head) && HOST_GOES_ON_RE.test(rest)) continue;
    } else {
      const pair = PAIRS.indexOf(rest[0]);
      if (pair % 2 === 1 && count(head, PAIRS[pair - 1]) > count(head, rest[0])) continue;
    }
    u = head;
    break;
  }
  for (;;) {
    const last = u;
    u = u.replace(inPath(u) ? /[.,;:!?…。、，．！？：；」』】》〉”’]+$/u : /[.,;:!?…*_~。、，．！？：；」』】》〉”’]+$/u, '');
    u = closeMarks(u, open);
    // Unbalanced closing parenthesis from "(see https://x.y/z)".
    for (const [open, close] of ['()', '（）']) if (u.endsWith(close) && count(u, open) < count(u, close)) u = u.slice(0, -1);
    if (u === last) break;
  }
  // "put http://를 in front": only a word follows the scheme.
  const name = u.slice(host).split(/[/?#:]/)[0];
  return LETTER_RE.test(name[0] ?? '') && !name.includes('.') ? '' : u;
}

/** Links in `text`, in order, without duplicates; at most `max`. */
export function findLinks(text: string, max = 4): FoundLink[] {
  const out: FoundLink[] = [];
  const seen = new Set<string>();
  const add = (raw: string, at: number, end: number) => {
    const before = text.slice(0, at);
    // `[text](address)` and `<address>` say where it ends.
    const written = before.endsWith('](') ? /[)\s]/.test(text[end] ?? '') : before.endsWith('<') && text[end] === '>';
    const candidate = written ? raw : trimAddress(raw, before);
    let parsed: URL;
    try {
      parsed = new URL(candidate);
    } catch {
      return;
    }
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return;
    const host = parsed.hostname.toLowerCase();
    if (!host || SKIP_HOSTS.test(host)) return;
    const local = LOCAL_HOSTS.has(host);
    // `0.0.0.0` is where a server listens, not an address a browser can open.
    if (host === '0.0.0.0') parsed.hostname = 'localhost';
    const url = parsed.toString();
    const key = url.replace(/\/$/, '');
    if (seen.has(key)) return;
    seen.add(key);
    const path = parsed.pathname === '/' ? '' : parsed.pathname;
    const label = `${parsed.host}${path}`.replace(/\/$/, '');
    out.push({ url, label: label.length > 48 ? `${label.slice(0, 47)}…` : label, local });
  };
  // Skip fenced code blocks' contents? No: dev servers print their address inside them.
  const hits: { at: number; end: number; raw: string }[] = [];
  for (const m of text.matchAll(URL_RE)) hits.push({ at: m.index, end: m.index + m[0].length, raw: m[0] });
  for (const m of text.matchAll(BARE_LOCAL_RE)) hits.push({ at: m.index, end: m.index + m[0].length, raw: `http://${m[0]}` });
  hits.sort((a, b) => a.at - b.at);
  for (const h of hits) {
    if (out.length >= max) break;
    add(h.raw, h.at, h.end);
  }
  return out;
}
