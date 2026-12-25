import type { fromMarkdown } from 'mdast-util-from-markdown';
import { memo, useState } from 'react';
import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
import { visit } from 'unist-util-visit';
import { openWebLink } from '../lib/recentPrs';
import { useT } from '../i18n';
import { phoneMode } from '../lib/phone';
import { REDACTION } from '../lib/blocks';
import { trimAddress } from '../lib/links';
import { previewTarget } from '../lib/previews';
import { codeLanguage } from '../lib/actions';
import { CopyButton } from './ui';
import { ImageText, WithPreviews } from './MessageImages';
import { PhonePreviewDialog } from './Previews';

// Redaction markers travel through the Markdown parser as an inline-code sentinel,
// then come out as a localized "hidden" chip.
const SENTINEL = '⁣hidden⁣';
const SENTINEL_CODE = `\`${SENTINEL}\``;

/** Gives each image its target as written: `src` comes out escaped, or empty for `C:\…`. */
function imageTargets() {
  return (tree: ReturnType<typeof fromMarkdown>) => {
    const refs = new Map<string, string>();
    visit(tree, 'definition', node => { if (!refs.has(node.identifier)) refs.set(node.identifier, node.url); });
    visit(tree, node => {
      if (node.type !== 'image' && node.type !== 'imageReference') return;
      const target = node.type === 'image' ? node.url : refs.get(node.identifier) ?? '';
      node.data = { ...node.data, hProperties: { 'data-target': target } } as typeof node.data;
    });
  };
}

/** An address the parser found in the text runs up to the next space: ends it where the
 * sentence goes on (`http://localhost:3000에서`), as for the buttons under a message. */
function endAddresses() {
  return (tree: ReturnType<typeof fromMarkdown>) => {
    visit(tree, 'link', (node, index, parent) => {
      const label = node.children[0];
      if (!parent || index === undefined || node.children.length !== 1 || label.type !== 'text') return;
      const scheme = node.url === label.value ? '' : 'http://';
      if (node.url !== scheme + label.value || !/^https?:\/\//i.test(node.url)) return;
      // `[address](address)` and `<address>` take more room than the address.
      const { start, end } = node.position ?? {};
      if (start?.offset !== undefined && end?.offset !== undefined && end.offset - start.offset !== label.value.length) return;
      // Marks still in the text are the ones the parser could not pair; the rest of a line only takes its place.
      const before = parent.children.slice(0, index).map(n => n.type === 'text' ? n.value : n.type === 'break' ? '\n' : 'x').join('');
      const next = parent.children[index + 1];
      // The parser leaves marks at the end out (`/__tests__`); the same rule as for the buttons decides.
      const marks = next?.type === 'text' ? /^[*_~]+(?![^\s.,;:!?)])/.exec(next.value)?.[0] ?? '' : '';
      const address = trimAddress(node.url + marks, before).slice(scheme.length);
      if (next?.type === 'text' && address.length > label.value.length) {
        next.value = next.value.slice(address.length - label.value.length);
        label.value = address;
        node.url = scheme + address;
        return;
      }
      const rest = label.value.slice(address.length);
      if (!rest) return;
      if (/^(?:https?:\/*)?$/i.test(address)) {
        parent.children.splice(index, 1, label);
        return index + 1;
      }
      label.value = address;
      node.url = scheme + address;
      // The closing `**` was taken for a part of the address, so the text was not bold.
      if (rest.startsWith('**')) for (let at = index - 1; at >= 0; at--) {
        const opener = parent.children[at];
        const [, head, inside] = opener.type === 'text' && /^(.*)\*\*(?!\s)(.*)$/s.exec(opener.value) || [];
        if (head === undefined) continue;
        const bold = [...inside ? [{ type: 'text' as const, value: inside }] : [], ...parent.children.slice(at + 1, index), node];
        parent.children.splice(at, index - at + 1, { type: 'text', value: head },
          { type: 'strong', children: bold as typeof node.children }, { type: 'text', value: rest.slice(2) });
        return at + 3;
      }
      parent.children.splice(index, 1, node, { type: 'text', value: rest });
      return index + 2;
    });
  };
}

/** The last part of an image's path or address; nothing for embedded data. */
function imageName(target: string): string {
  if (/^data:/i.test(target)) return '';
  const path = /^(?:[a-z][\w+.-]+:)?\/\//i.test(target) ? target.replace(/[?#].*$/s, '') : target;
  const name = path.split(/[\\/]/).filter(Boolean).at(-1) ?? '';
  try { return decodeURIComponent(name); } catch { return name; }
}

/** Assistant text: GitHub-flavoured Markdown. Remote images are never loaded (local-first). */
export const Markdown = memo(function Markdown({ text, blockKey }: { text: string; blockKey?: string }) {
  const { t } = useT();
  const hidden = t('tx.hidden');
  const [preview, setPreview] = useState<string | null>(null);
  const body = (
      <ReactMarkdown
        remarkPlugins={[remarkGfm, endAddresses, imageTargets]}
        components={{
          // Never loaded here. One without a preview below is told in words.
          img: ({ alt, ...props }) => {
            const target = String((props as Record<string, unknown>)['data-target'] ?? '');
            const words = (alt?.trim() || imageName(target)).replaceAll(SENTINEL_CODE, `[${hidden}]`).replaceAll(SENTINEL, `[${hidden}]`);
            return <ImageText target={target} text={words} />;
          },
          // A relative link (a file in the agent's project, `#anchor`) would open this
          // app's own origin: show it as text with the target in its tooltip.
          a: ({ href, children }) => !href || !/^([a-z][a-z\d+.-]*:|\/\/)/i.test(href) ? (
            <span title={href}>{children}</span>
          ) : (
            <a
              href={href}
              target="_blank"
              rel="noreferrer noopener"
              onClick={(e) => {
                // The desktop app's window does not open new tabs: hand web links to the
                // default browser through the local server (a phone opens them itself).
                if (!/^https?:\/\//i.test(href)) return;
                if (phoneMode()) {
                  // The computer's localhost is not the phone's.
                  if (previewTarget(href)) { e.preventDefault(); setPreview(href); }
                  return;
                }
                e.preventDefault();
                openWebLink(href).catch(() => window.open(href, '_blank', 'noopener,noreferrer'));
              }}
            >
              {children}
            </a>
          ),
          pre: ({ children }) => <>{children}</>,
          code: ({ className, children }) => {
            const raw = String(children ?? '');
            if (raw === SENTINEL) return <span className="chip-hidden">{hidden}</span>;
            if (className || raw.includes('\n')) {
              const code = raw.replace(/\n$/, '').split(SENTINEL_CODE).join(`[${hidden}]`);
              const lang = codeLanguage(className);
              return (
                <div className="code-wrap">
                  <div className="code-head">
                    <span className="code-lang">{lang ?? ''}</span>
                    <CopyButton text={code} label={t('act.copyCode')} />
                  </div>
                  <pre className="code-block">
                    <code>{code}</code>
                  </pre>
                </div>
              );
            }
            return <code className="code-inline">{raw}</code>;
          },
          table: ({ children }) => (
            <div className="table-wrap">
              <table>{children}</table>
            </div>
          ),
        }}
      >
        {text.replace(REDACTION, SENTINEL_CODE)}
      </ReactMarkdown>
  );
  // Without a key the previews, if any, belong to what this is a part of.
  return <div className="md">
    {blockKey ? <WithPreviews text={text} blockKey={blockKey}>{body}</WithPreviews> : body}
    {preview && <PhonePreviewDialog url={preview} onClose={() => setPreview(null)} />}
  </div>;
});
