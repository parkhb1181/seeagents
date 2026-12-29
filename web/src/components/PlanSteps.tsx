import { memo, useLayoutEffect, useRef, useState } from 'react';
import { ChevronDown, ChevronRight, CircleCheck, CircleDashed, CircleEllipsis } from 'lucide-react';
import { useT } from '../i18n';
import { planDone, planFinished, type Plan } from '../lib/plan';
import type { PlanStep } from '../types';
import { MaskedContent } from './MaskedContent';
import './plan-steps.css';

const ICONS = { done: CircleCheck, running: CircleEllipsis, pending: CircleDashed };
const LABELS = { done: 'tx.cmdOk', running: 'tx.cmdRunning', pending: 'plan.pending' } as const;

function Steps({ steps }: { steps: PlanStep[] }) {
  const { t } = useT();
  const list = useRef<HTMLOListElement>(null);
  const [scrolls, setScrolls] = useState(false);
  useLayoutEffect(() => {
    const box = list.current;
    if (box) setScrolls(box.scrollHeight > box.clientHeight);
  }, [steps]);
  const at = steps.findIndex(s => s.status === 'running');
  // A long list scrolls by itself only when the work moves on.
  useLayoutEffect(() => {
    const box = list.current;
    const row = box?.children[at] as HTMLElement | undefined;
    if (!box || !row || box.scrollHeight <= box.clientHeight) return;
    const top = row.getBoundingClientRect().top - box.getBoundingClientRect().top;
    box.scrollTop += top - (box.clientHeight - row.offsetHeight) / 2;
  }, [at]);
  return <MaskedContent><ol ref={list} className="plan-steps" tabIndex={scrolls ? 0 : undefined} aria-label={t('plan.label')}>
    {steps.map((step, i) => {
      const Icon = ICONS[step.status];
      return <li key={step.id ?? i} className={`plan-${step.status}`} aria-current={step.status === 'running' ? 'step' : undefined}>
        <Icon size={16} aria-hidden="true" />
        <span className="sr-only">{t(LABELS[step.status])}: </span>
        <span>{step.text}</span>
      </li>;
    })}
  </ol></MaskedContent>;
}

/** The steps the agent works through. Folded to a line once they are over. */
export const PlanBox = memo(function PlanBox({ plan, past = false, working = false }: { plan: Plan; past?: boolean; working?: boolean }) {
  const { t } = useT();
  const [open, setOpen] = useState(false);
  const { steps } = plan;
  if (!past && (working || !planFinished(steps))) return <div className="plan"><Steps steps={steps} /></div>;
  const done = planDone(steps);
  return <div className="plan plan-over">
    <button type="button" className="tx-cmds-toggle" aria-expanded={open} onClick={() => setOpen(v => !v)}>
      {open ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />}
      {done === steps.length ? t('plan.finished', { n: done }) : t('plan.part', { n: done, total: steps.length })}
    </button>
    {open && <Steps steps={steps} />}
  </div>;
});
