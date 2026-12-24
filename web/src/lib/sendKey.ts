import type { KeyboardEvent as ReactKeyboardEvent } from 'react';
import type { Settings } from '../types';

const platform = typeof navigator === 'undefined' ? '' : navigator.platform || navigator.userAgent;
const MAC = /Mac/.test(platform);
export const MOD = MAC || /iPhone|iPad/.test(platform) ? '⌘' : 'Ctrl';
export const SEND_KEYS = {
  enter: ['Enter'],
  shiftEnter: ['Shift', 'Enter'],
  modEnter: [MAC ? '⌘' : 'Ctrl', 'Enter'],
};

type Key = Pick<KeyboardEvent, 'key' | 'shiftKey' | 'altKey' | 'ctrlKey' | 'metaKey' | 'isComposing' | 'keyCode'>;

export function hasWorkspaceModifier(e: Pick<KeyboardEvent, 'metaKey' | 'ctrlKey'>, mac = MOD === '⌘') {
  return mac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
}

export function enterAction(e: Key, sendKey: Settings['sendKey'], { mac = MAC, newSession = false } = {}): 'send' | 'newline' | null {
  if (e.key !== 'Enter' || e.isComposing || e.keyCode === 229) return null;
  if (e.altKey) return 'newline';
  if (sendKey === 'enter') {
    // The new-session pane historically leaves Ctrl/Cmd+Enter to the browser.
    if (newSession && !e.shiftKey && (e.ctrlKey || e.metaKey)) return null;
    return e.shiftKey ? 'newline' : 'send';
  }
  if (sendKey === 'shiftEnter') return e.shiftKey && !e.ctrlKey && !e.metaKey ? 'send' : 'newline';
  return !e.shiftKey && hasWorkspaceModifier(e, mac) ? 'send' : 'newline';
}

export function handleMessageEnter(
  e: ReactKeyboardEvent<HTMLTextAreaElement>, sendKey: Settings['sendKey'], send: () => void, options?: { newSession: boolean },
) {
  const action = enterAction(e.nativeEvent, sendKey, options);
  if (action === 'send') {
    e.preventDefault();
    if (!e.repeat) send();
  } else if (action === 'newline' && (e.altKey || e.ctrlKey || e.metaKey)) {
    // Plain and Shift+Enter already have native editing and undo.
    e.preventDefault();
    const field = e.currentTarget;
    if (field.readOnly || field.disabled) return;
    try {
      if (document.execCommand?.('insertText', false, '\n')) return;
    } catch { /* Fall back to a range edit when insertText is unavailable. */ }
    field.setRangeText('\n', field.selectionStart, field.selectionEnd, 'end');
    field.dispatchEvent(new Event('input', { bubbles: true }));
  }
}
