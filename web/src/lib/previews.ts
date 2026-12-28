/** Dev servers of the computer on a paired phone (src/previews.rs). */

/** The port and the rest of a localhost address, or null for any other. Only `http:`: a
 * server with a certificate of its own cannot be passed on. */
export function previewTarget(url: string): { port: number; path: string } | null {
  let u: URL;
  try { u = new URL(url); } catch { return null; }
  if (u.protocol !== 'http:' || !['localhost', '127.0.0.1', '0.0.0.0', '[::1]'].includes(u.hostname)) return null;
  return { port: Number(u.port) || 80, path: u.pathname + u.search + u.hash };
}

/** The link that spends `ticket` at one address of the preview and goes on to `path`. */
export const previewLink = (address: string, ticket: string, path: string): string =>
  `http://${address}/__seeagents_open?ticket=${encodeURIComponent(ticket)}&to=${encodeURIComponent(path)}`;

/** A port typed by hand: `4801`, `:4801` or the whole address. */
export function typedPort(text: string): number | null {
  const s = text.trim();
  const n = /^:?\d{1,5}$/.test(s) ? Number(s.replace(':', '')) : previewTarget(/^https?:/i.test(s) ? s : `http://${s}`)?.port ?? 0;
  return n > 0 && n < 65536 ? n : null;
}
