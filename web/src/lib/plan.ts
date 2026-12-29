import type { ChatEvent, PlanChange, PlanStep } from '../types';
import { eventKey } from './blocks';

/** The agent's step list as the conversation shows it. */
export interface Plan {
  /** The event that began it. */
  key: string;
  steps: PlanStep[];
}

export interface Plans {
  /** Lists of earlier turns, each shown above the prompt (its event key) that followed. */
  past: { before: string; plan: Plan; /** The turn was over when the prompt was sent. */ ended: boolean }[];
  /** The list of the newest turn. */
  current?: Plan;
  /** The agent emptied its list: none of an earlier turn goes on. */
  cleared?: boolean;
}

export const planDone = (steps: PlanStep[]) => steps.filter(s => s.status === 'done').length;
export const planFinished = (steps: PlanStep[]) => steps.every(s => s.status === 'done');

/** Whether one list grew out of the other: by task number, or by the words where there is none. */
function sameList(a: PlanStep[], b: PlanStep[]) {
  const name = (s: PlanStep) => s.id === undefined ? `=${s.text}` : `#${s.id}`;
  const names = new Set(a.map(name));
  // Two lists can have a common step such as "Run the tests" and still be two.
  return b.filter(s => names.has(name(s))).length * 2 > Math.min(a.length, b.length);
}

function change(steps: PlanStep[], c: PlanChange): PlanStep[] {
  switch (c.op) {
    case 'set': return c.steps;
    case 'add': return [...steps.filter(s => s.id !== c.step.id), c.step];
    case 'update':
      return steps.flatMap(s => s.id !== c.id ? [s] : c.status === 'removed' ? []
        : [{ ...s, text: c.text ?? s.text, status: c.status ?? s.status }]);
    case 'advance': {
      const at = steps.findIndex(s => s.status === 'running');
      const next = steps.findIndex((s, i) => i > at && s.status === 'pending');
      return steps.map((s, i) => i === at ? { ...s, status: 'done' } : i === next ? { ...s, status: 'running' } : s);
    }
    case 'mark':
      return steps.map((s, i) => i + 1 === c.start ? { ...s, status: 'running' }
        : c.done.includes(i + 1) ? { ...s, status: 'done' } : s);
  }
}

/** Fold the changes of the step list in order. `marks` are those above the loaded events. */
export function foldPlans(marks: ChatEvent[], events: ChatEvent[]): Plans {
  const first = events[0];
  const above = first ? marks.filter(e => e.offset < first.offset) : marks;
  const past: Plans['past'] = [];
  let plan: Plan | undefined;
  /** The list changed since the last prompt. */
  let touched = false;
  let cleared = false;
  let ended = false;
  for (const e of [...above, ...events]) {
    if (e.kind === 'user') {
      if (touched && plan) past.push({ before: eventKey(e), plan, ended: ended && !e.mid_turn });
      // A list left open during a turn is over once that turn was answered.
      else if (ended && !e.mid_turn && plan && past.at(-1)?.plan === plan) past[past.length - 1] = { ...past.at(-1)!, ended: true };
      touched = false;
      ended = false;
      continue;
    }
    ended = e.kind === 'assistant' || e.kind === 'interrupted';
    if (!e.plan) continue;
    const old = plan?.steps ?? [];
    // Claude keeps adding tasks to one list: after a finished one, a new turn begins anew.
    const anew = !touched && e.plan.op === 'add' && planFinished(old);
    const steps = change(anew ? [] : old, e.plan);
    const same = !anew && (steps.length === 0 || sameList(old, steps));
    // A list that goes on after a prompt moves down with the work, rather than show twice.
    if (!touched && same && past.at(-1)?.plan === plan) past.pop();
    if (steps.length === 0) {
      plan = undefined;
      touched = false;
      cleared = true;
      continue;
    }
    plan = { key: same && plan ? plan.key : eventKey(e), steps };
    touched = true;
    cleared = false;
  }
  return { past, current: touched ? plan : undefined, cleared };
}

/** What stands under the conversation, and what stays above later prompts. While the agent
 * works, an unfinished list goes on after a prompt sent in the middle of its turn. */
export function shownPlans(plans: Plans, working: boolean, live?: PlanStep[]): Plans {
  const last = plans.past.at(-1);
  if (live) {
    // The record can hold this very list above a prompt sent meanwhile.
    const shown = last && sameList(last.plan.steps, live);
    return { past: shown ? plans.past.slice(0, -1) : plans.past, current: live.length ? { key: 'live', steps: live } : undefined };
  }
  if (plans.current || plans.cleared || !working || !last || last.ended || planFinished(last.plan.steps)) return plans;
  return { past: plans.past.slice(0, -1), current: last.plan };
}
