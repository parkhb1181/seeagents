import { IconButton } from './common';
import { Suspense, lazy, memo, useCallback, type CSSProperties } from 'react';
import { Terminal as TerminalIcon, X } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { folderName, type TerminalState } from '../lib/terminals';
import { phoneMode } from '../lib/phone';
import type { TerminalRef } from '../types';
import type { PaneMoves } from './Pane';
import { startsHeaderDrag } from './PaneHeader';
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
  moves,
  onFocus,
  onClose,
  onState,
  style,
}: {
  term: TerminalRef;
  index: number;
  count: number;
  focused: boolean;
  /** Header drag onto another pane (none on the phone). */
  moves?: PaneMoves;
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
      <header
        className="pane-head"
        data-draggable={moves ? '' : undefined}
        onMouseDown={moves ? (e) => { if (e.button === 0 && startsHeaderDrag(e.target)) moves.onDragHead(index, e); } : undefined}
      >
        <div className="terminal-pane-title" title={term.cwd}>
          <TerminalIcon size={15} aria-hidden="true" />
          <span className="pane-title-text">{name}</span>
          <span className="terminal-pane-path muted small">{term.cwd}</span>
        </div>
        <IconButton label={t('tabs.closeTerminal', { name })} onClick={() => onClose(index)}>
          <X size={16} aria-hidden="true" />
        </IconButton>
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
