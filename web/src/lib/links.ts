/** Web addresses an agent mentions in a message, for the "open" buttons under it. */

export interface FoundLink {
  url: string;
  /** Short label: `localhost:3000`, `example.com/docs`. */
  label: string;
  /** Points at this computer (`localhost`, `127.0.0.1`, `0.0.0.0`, `[::1]`). */
  local: boolean;
}

const URL_RE = /\bhttps?:\/\/(?:\[[0-9a-f:.]+\])?(?:[^\s<>"'`()\]]|\([^\s<>"'`()]*\))*/gi;
// A bare `localhost:3000/path` (no scheme), common in dev-server output.
const BARE_LOCAL_RE = /(?<![\w/.:-])(?:localhost|127\.0\.0\.1|0\.0\.0\.0):\d{2,5}(?:\/[^\s<>"'`)\]]*)?/gi;
const LOCAL_HOSTS = new Set(['localhost', '127.0.0.1', '0.0.0.0', '[::1]', '::1']);
/** Placeholders in docs and examples, never worth a button. */
const SKIP_HOSTS = /(^|\.)(example\.(com|org|net)|example)$/i;

function clean(raw: string): string {
  // Trailing punctuation belongs to the sentence, not the address.
  let u = raw.replace(/[.,;:!?…]+$/, '');
  // Unbalanced closing parenthesis from "(see https://x.y/z)".
  while (u.endsWith(')') && (u.match(/\(/g)?.length ?? 0) < (u.match(/\)/g)?.length ?? 0)) u = u.slice(0, -1);
  return u;
}

/** Links in `text`, in order, without duplicates; at most `max`. */
export function findLinks(text: string, max = 4): FoundLink[] {
  const out: FoundLink[] = [];
  const seen = new Set<string>();
  const add = (raw: string) => {
    const candidate = clean(raw);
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
  const hits: { at: number; raw: string }[] = [];
  for (const m of text.matchAll(URL_RE)) hits.push({ at: m.index ?? 0, raw: m[0] });
  for (const m of text.matchAll(BARE_LOCAL_RE)) hits.push({ at: m.index ?? 0, raw: `http://${m[0]}` });
  hits.sort((a, b) => a.at - b.at);
  for (const h of hits) {
    if (out.length >= max) break;
    add(h.raw);
  }
  return out;
}
