import { Suspense, lazy, memo, useCallback, type CSSProperties } from 'react';
import { Terminal as TerminalIcon, X } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { folderName, type TerminalState } from '../lib/terminals';
import { phoneMode } from '../lib/phone';
import type { TerminalRef } from '../types';
import { DropTarget, type DropZone } from './Pane';
import { Skeleton, StateCard } from './ui';
import './tabs.css';

// The terminal brings xterm: loaded with the first terminal.
const TerminalPanel = lazy(() => import('./TerminalPanel').then((m) => ({ default: m.TerminalPanel })));

/** A terminal tab of its own: a shell in a folder, in a pane of the workspace. */
export const TerminalPane = memo(function TerminalPane({
  term,
  index,
  count,
  focused,
  drag,
  onFocus,
  onClose,
  onState,
  style,
}: {
  term: TerminalRef;
  index: number;
  count: number;
  focused: boolean;
  drag: { canSplit: boolean; canReplace: boolean; hover: DropZone | null; onHover: (zone: DropZone | null) => void } | null;
  onFocus: (index: number) => void;
  onClose: (index: number) => void;
  onState?: (id: string, state: TerminalState) => void;
  style?: CSSProperties;
}) {
  const { t } = useT();
  const n = index + 1;
  const name = folderName(term.cwd);
  const focusHere = () => onFocus(index);
  const reportState = useCallback((state: TerminalState) => onState?.(term.id, state), [onState, term.id]);
  return (
    <section
      className={`pane terminal-pane${focused ? ' focused' : ''}`}
      aria-label={t('pane.label', { n })}
      aria-current={focused && count > 1 ? 'true' : undefined}
      data-pane={index}
      style={style}
      tabIndex={-1}
      onMouseDownCapture={focused ? undefined : focusHere}
      onFocusCapture={focused ? undefined : focusHere}
    >
      {drag && <DropTarget canSplit={drag.canSplit} canReplace={drag.canReplace} hover={drag.hover} onHover={drag.onHover} />}
      <header className="pane-head">
        <div className="terminal-pane-title" title={term.cwd}>
          <TerminalIcon size={15} aria-hidden="true" />
          <span className="pane-title-text">{name}</span>
          <span className="terminal-pane-path muted small">{term.cwd}</span>
        </div>
        <button type="button" className="icon-btn" aria-label={t('tabs.closeTerminal', { name })} title={t('tabs.closeTerminal', { name })} onClick={() => onClose(index)}>
          <X size={16} aria-hidden="true" />
        </button>
      </header>
      {phoneMode() ? (
        <div className="tx-wrap">
          <StateCard title={t('tabs.phoneNoTerminal')} />
        </div>
      ) : (
        <Suspense fallback={<div className="tx-wrap"><Skeleton lines={3} /></div>}>
          <TerminalPanel connect={() => api.folderTerminalTicket(term.id, term.cwd)} connKey={`${term.id}\n${term.cwd}`} onState={reportState} />
        </Suspense>
      )}
    </section>
  );
});
