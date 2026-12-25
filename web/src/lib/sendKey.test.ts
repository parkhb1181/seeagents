import { describe, expect, it } from 'vitest';
import { enterAction } from './sendKey';

const enter = { key: 'Enter', keyCode: 13, isComposing: false, shiftKey: false, altKey: false, metaKey: false, ctrlKey: false };
const modes = ['enter', 'shiftEnter', 'modEnter'] as const;

describe.each([true, false])('message shortcuts (mac=%s)', mac => {
  it.each([
    // Modifiers, default, Shift+Enter, Cmd+Enter on Mac, Ctrl+Enter elsewhere.
    ['',                'send',    'newline', 'newline', 'newline'],
    ['Shift',           'newline', 'send',    'newline', 'newline'],
    ['Ctrl',            'send',    'newline', 'newline', 'send'],
    ['Meta',            'send',    'newline', 'send',    'newline'],
    ['Ctrl+Meta',       'send',    'newline', 'newline', 'newline'],
    ['Ctrl+Shift',      'newline', 'newline', 'newline', 'newline'],
    ['Meta+Shift',      'newline', 'newline', 'newline', 'newline'],
    ['Ctrl+Meta+Shift', 'newline', 'newline', 'newline', 'newline'],
  ])('handles Enter with %s', (mods, plain, shift, cmd, ctrl) => {
    const e = { ...enter, shiftKey: mods.includes('Shift'), ctrlKey: mods.includes('Ctrl'), metaKey: mods.includes('Meta') };
    expect(modes.map(mode => enterAction(e, mode, { mac }))).toEqual([plain, shift, mac ? cmd : ctrl]);
    const pane = !e.shiftKey && (e.ctrlKey || e.metaKey) ? null : plain;
    expect(enterAction(e, 'enter', { mac, newSession: true })).toBe(pane);
    for (const mode of modes) {
      expect(enterAction({ ...e, altKey: true }, mode, { mac })).toBe('newline');
      // Korean IMEs may report only 229 on the Enter that commits the last syllable.
      expect(enterAction({ ...e, keyCode: 229 }, mode, { mac })).toBeNull();
      expect(enterAction({ ...e, isComposing: true }, mode, { mac })).toBeNull();
      expect(enterAction({ ...e, key: 'Tab' }, mode, { mac })).toBeNull();
    }
  });
});
