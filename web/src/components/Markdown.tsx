import { memo } from 'react';
import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
import { openWebLink } from '../lib/recentPrs';
import { useT } from '../i18n';
import { phoneMode } from '../lib/phone';
import { REDACTION } from '../lib/blocks';
import { codeLanguage } from '../lib/actions';
import { CopyButton } from './ui';
import { AgentImages } from './MessageImages';

// Redaction markers travel through the Markdown parser as an inline-code sentinel,
// then come out as a localized "hidden" chip.
const SENTINEL = '⁣hidden⁣';
const SENTINEL_CODE = `\`${SENTINEL}\``;

/** Assistant text: GitHub-flavoured Markdown. Remote images are never loaded (local-first). */
export const Markdown = memo(function Markdown({ text, blockKey }: { text: string; blockKey?: string }) {
  const { t } = useT();
  const hidden = t('tx.hidden');
  return (
    <div className="md">
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        disallowedElements={['img']}
        unwrapDisallowed
        components={{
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
                if (!href || !/^https?:\/\//i.test(href) || phoneMode()) return;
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
      {blockKey && <AgentImages text={text} blockKey={blockKey} />}
    </div>
  );
});
