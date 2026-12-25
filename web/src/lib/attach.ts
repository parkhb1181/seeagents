import { fromMarkdown } from 'mdast-util-from-markdown';
import { SKIP, visit } from 'unist-util-visit';

/** Images attached to a message: shrunk in the browser, then saved on the computer. */

// Both the data URL and the sealed RPC are base64-encoded. Reserve 1 KiB of the
// 256 KiB wire limit for the two JSON wrappers, the nonce and the secretbox tag.
export const PHONE_MAX_BYTES = Math.floor((256 * 1024 - 1024) * 9 / 16);
const MAX_SIDE = 1920;

function readAsDataUrl(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const r = new FileReader();
    r.onload = () => resolve(String(r.result));
    r.onerror = () => reject(r.error ?? new Error('read failed'));
    r.readAsDataURL(blob);
  });
}

function loadImage(url: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error('not an image'));
    img.src = url;
  });
}

/**
 * The image as a data URL, re-encoded as JPEG (smaller each try) when it is bigger than
 * `maxBytes` or larger than ~1920 px. PNG / GIF / WebP under the limit pass unchanged.
 */
export async function imageForUpload(file: Blob, maxBytes: number): Promise<string> {
  const original = await readAsDataUrl(file);
  const url = URL.createObjectURL(file);
  try {
    const img = await loadImage(url);
    const big = Math.max(img.naturalWidth, img.naturalHeight) > MAX_SIDE;
    if (file.size <= maxBytes && !big && /^image\/(png|jpeg|gif|webp)$/i.test(file.type)) return original;
    let side = Math.min(MAX_SIDE, Math.max(img.naturalWidth, img.naturalHeight));
    for (let quality = 0.85; ; ) {
      const scale = side / Math.max(img.naturalWidth, img.naturalHeight);
      const canvas = document.createElement('canvas');
      canvas.width = Math.max(1, Math.round(img.naturalWidth * scale));
      canvas.height = Math.max(1, Math.round(img.naturalHeight * scale));
      const ctx = canvas.getContext('2d');
      if (!ctx) throw new Error('Cannot resize image');
      ctx.fillStyle = '#fff'; // transparent PNGs on white, not black
      ctx.fillRect(0, 0, canvas.width, canvas.height);
      ctx.drawImage(img, 0, 0, canvas.width, canvas.height);
      const data = canvas.toDataURL('image/jpeg', quality);
      // base64 is 4/3 of the bytes.
      if (!data.startsWith('data:image/jpeg;base64,')) throw new Error('Cannot encode image');
      if ((data.length - data.indexOf(',') - 1) * 0.75 <= maxBytes) return data;
      if (side === 1) throw new Error('Image exceeds the upload limit');
      if (quality > 0.55) quality -= 0.15;
      else side = Math.max(1, Math.floor(side * 0.75));
    }
  } finally {
    URL.revokeObjectURL(url);
  }
}

export const MAX_FILE_BYTES = 10 * 1024 * 1024;
const uuid = '[a-f\\d]{8}-[a-f\\d]{4}-4[a-f\\d]{3}-[89ab][a-f\\d]{3}-[a-f\\d]{12}';
const documentPattern = new RegExp('^' + uuid + '--(.+)$');
const raster = new RegExp('^' + uuid + '\\.(?:jpg|png|gif|webp)$');

export function attachedFilename(path: string): string | undefined {
  return documentPattern.exec(path.split(/[\\/]/).at(-1) ?? '')?.[1];
}

export function attachmentLines(paths: string[]): string {
  return paths.map(p => `[Attached ${attachedFilename(p) ? 'file' : 'image'}: ${p}]`).join('\n');
}

export function messageAttachments(text: string) {
  const names: string[] = [];
  const body: string[] = [];
  for (const line of text.split(/\r?\n/)) {
    const match = /^\[Attached (image|file): [^\r\n]*[\\/]attachments[\\/]([^\\/\r\n]+)\]$/.exec(line.trim());
    if (match && (match[1] === 'file' ? documentPattern : raster).test(match[2])) names.push(match[2]);
    else body.push(line);
  }
  return { text: names.length ? body.join('\n').trimEnd() : text, names };
}

/** A path on this computer that can have a preview. */
export function isLocalImage(path: string): boolean {
  return /[^/\\]\.(?:png|jpe?g|gif|webp)$/i.test(path)
    && (/^[a-z]:[/\\]/i.test(path) || !/^(?:[a-z][\w+.-]*:|[/\\]{2})/i.test(path));
}

/** Local paths in prose, inline code and Markdown destinations, in mention order. */
export function messageImagePaths(text: string): string[] {
  const paths = new Set<string>();
  const tokens = /(?:^|[\s([<*，。、「])(?:`([^`\r\n]+)`|"([^"\r\n]+)"|'([^'\r\n]+)'|((?:[a-z][\w+.-]*:)?\/\/[^\s<>]+|[^\s<>"'`()\[\]*，。、」]+))/giu;
  function add(path: string) {
    if (paths.size < 4 && isLocalImage(path)) paths.add(path);
  }
  function prose(value: string) {
    for (const [, code, double, single, bare] of value.matchAll(tokens)) {
      add(code ?? double ?? single ?? bare.replace(/[.,;:!?…]+$/, ''));
      if (paths.size === 4) break;
    }
  }
  // Keep labels, titles and remote URLs out of the prose matcher. Resolve
  // references at the mention, even when their definitions come later.
  let offset = 0;
  if (text.includes(']') && /\.(?:png|jpe?g|gif|webp)/i.test(text)) {
    const tree = fromMarkdown(text);
    const refs = new Map<string, string>();
    visit(tree, 'definition', node => { if (!refs.has(node.identifier)) refs.set(node.identifier, node.url); });
    visit(tree, node => {
      if (node.type !== 'link' && node.type !== 'image' && node.type !== 'definition'
        && node.type !== 'linkReference' && node.type !== 'imageReference') return;
      prose(text.slice(offset, node.position!.start.offset));
      if (node.type !== 'definition') add('url' in node ? node.url : refs.get(node.identifier) ?? '');
      offset = node.position!.end.offset!;
      return SKIP;
    });
  }
  prose(text.slice(offset));
  return [...paths];
}
