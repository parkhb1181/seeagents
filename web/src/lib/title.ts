// Titles in the session list are often the first request, verbatim: a `[tag]` in
// front and absolute paths eat the little width there is. The list shows a shorter
// form; the full title stays in the row's tooltip.

const LEADING_TAGS = /^(?:\s*[[［【][^\]］】\n]{1,40}[\]］】])+\s*[:：·\-–—]?\s*/;
// An absolute path (POSIX, home-relative or Windows) with at least one folder in it.
const PATH = /(^|[\s(“"'`])((?:~|[A-Za-z]:)?[\\/](?:[^\s\\/"'`”)]+[\\/])+)([^\s\\/"'`”)]*)/g;

/** The title as shown in the list: leading `[tags]` dropped, paths cut to their last folder. */
export function displayTitle(raw: string): string {
  const text = raw.replace(/\s+/g, ' ').trim();
  const stripped = text.replace(LEADING_TAGS, '');
  const shortened = stripped.replace(PATH, (_m, lead: string, dirs: string, last: string) => {
    if (last) return `${lead}${last}`;
    const parts = dirs.split(/[\\/]/).filter(Boolean);
    return `${lead}${parts[parts.length - 1] ?? dirs}`;
  });
  const out = shortened.trim();
  return out || text;
}

/** Same words, ignoring case, spacing and punctuation: a subagent that only repeats its session's title. */
export function sameTitle(a: string, b: string): boolean {
  const norm = (s: string) => displayTitle(s).toLowerCase().replace(/[\s\p{P}\p{S}]+/gu, '');
  const x = norm(a);
  const y = norm(b);
  if (!x || !y) return false;
  if (x === y) return true;
  // A title cut short with an ellipsis still counts as the same.
  const shorter = x.length < y.length ? x : y;
  const longer = x.length < y.length ? y : x;
  return shorter.length >= 12 && longer.startsWith(shorter);
}
