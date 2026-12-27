import { useT } from '../i18n';
import { tallySubagents } from '../lib/status';
import type { SubagentSummary } from '../types';
import { StatusDot } from './ui';

const PARTS = [
  ['running', 'dock.running'],
  ['done', 'dock.done'],
  ['needs', 'dock.waiting'],
  ['failed', 'dock.failed'],
] as const;

/** "2 running · 1 done · 1 waiting": empty states left out, each with its status dot. */
export function SubagentTally({ subs }: { subs: Pick<SubagentSummary, 'status'>[] }) {
  const { t } = useT();
  const tally = tallySubagents(subs);
  const parts = PARTS.filter(([k]) => tally[k] > 0);
  return (
    <span className="tally">
      {parts.map(([k, key], i) => (
        <span key={k} className={`tally-part tally-${k}`}>
          {i > 0 && (
            <span className="tally-sep" aria-hidden="true">
              ·
            </span>
          )}
          {k !== 'done' && <StatusDot status={k} size={6} />}
          {t(key, { n: tally[k] })}
        </span>
      ))}
    </span>
  );
}
