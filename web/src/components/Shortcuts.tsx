import { useT, type TKey } from '../i18n';
import { MOD, SEND_KEYS } from '../lib/sendKey';
import { isTextField } from '../lib/textField';
import { useSettings } from '../state/app';
import type { Settings } from '../types';
import { Dialog } from './ui';
import { voiceKeys } from './VoiceInput';

export { MOD, hasWorkspaceModifier } from '../lib/sendKey';

export const paletteKeys = [MOD, 'Shift', 'P'];

export const nextNeedsKeys = [MOD, 'Shift', 'J'];

/** Next session waiting for an answer: J as in the Claude app, U as before. */
export function isNextNeedsKey(e: Pick<KeyboardEvent, 'key' | 'shiftKey'>) {
  return e.shiftKey && /^[ju]$/i.test(e.key);
}

/** Every shortcut that exists, grouped; keys are shown as written on the keyboard. */
const groups = (sendKey: Settings['sendKey']): { title: TKey; rows: [TKey, string[]][] }[] => [
  {
    title: 'keys.workspace',
    rows: [
      ['set.scSearch', [MOD, 'K']],
      ['palette.title', paletteKeys],
      ['set.scSplit', [MOD, '\\']],
      ['set.scNeeds', nextNeedsKeys],
      ['set.scFocus', [MOD, '1–9']],
      ['set.scClose', [MOD, 'W']],
      ['keys.help', ['?']],
      ['set.scEsc', ['Esc']],
    ],
  },
  {
    title: 'keys.composer',
    rows: [
      ['keys.send', SEND_KEYS[sendKey]],
      ['keys.newline', sendKey === 'enter' ? SEND_KEYS.shiftEnter : SEND_KEYS.enter],
      ['composer.voiceStart', voiceKeys],
      ['keys.recall', ['↑', '↓']],
      ['keys.stop', ['Esc']],
      ['keys.slash', ['/']],
      ['keys.shell', ['!']],
      ['keys.paste', [MOD, 'V']],
    ],
  },
  {
    title: 'keys.list',
    rows: [
      ['keys.rowMenu', ['Shift', 'F10']],
      ['keys.rename', ['F2']],
    ],
  },
];

export function ShortcutsDialog({ onClose }: { onClose: () => void }) {
  const { t } = useT();
  const { settings } = useSettings();
  return (
    <Dialog title={t('keys.title')} onClose={onClose}>
      <div className="keys-help">
        {groups(settings.sendKey).map((g) => (
          <section key={g.title}>
            <h3>{t(g.title)}</h3>
            <dl>
              {g.rows.map(([label, keys]) => (
                <div key={label} className="keys-row">
                  <dt>{t(label)}</dt>
                  <dd>
                    {keys.map((k) => (
                      <kbd key={k}>{k}</kbd>
                    ))}
                  </dd>
                </div>
              ))}
            </dl>
          </section>
        ))}
      </div>
    </Dialog>
  );
}

/** `?` outside a text field opens the shortcut list. */
export function isHelpKey(e: KeyboardEvent): boolean {
  if (e.key !== '?' || e.ctrlKey || e.metaKey || e.altKey) return false;
  return !isTextField(e.target);
}
