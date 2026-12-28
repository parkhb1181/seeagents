import { useEffect, useRef, useState } from 'react';
import { CornerDownLeft } from 'lucide-react';
import { api, ApiError, type TemporaryMessage } from '../api';
import { useT } from '../i18n';
import { errorText } from '../lib/apiError';
import { handleMessageEnter } from '../lib/sendKey';
import { useSettings } from '../state/app';
import { IconButton, InlineError } from './common';
import { Markdown } from './Markdown';
import { VoiceInput } from './VoiceInput';

export function TemporaryChat() {
  const { t } = useT();
  const { settings } = useSettings();
  const providers = (['codex', 'claude'] as const).filter(p => settings.providers[p]);
  const [provider, setProvider] = useState<'claude' | 'codex'>(() =>
    settings.newSessionDefault?.provider === 'claude' && providers.includes('claude') ? 'claude' : providers[0] ?? 'codex');
  const [history, setHistory] = useState<TemporaryMessage[]>([]);
  const [draft, setDraft] = useState('');
  const [pending, setPending] = useState('');
  const [error, setError] = useState('');
  const request = useRef<AbortController | null>(null);
  const list = useRef<HTMLDivElement>(null);
  const field = useRef<HTMLTextAreaElement>(null);
  useEffect(() => () => request.current?.abort(), []);
  useEffect(() => { if (list.current) list.current.scrollTop = list.current.scrollHeight; }, [history, pending]);
  // Grow with the text where CSS `field-sizing` is missing (the CSS caps the height).
  useEffect(() => {
    const el = field.current;
    if (!el || CSS.supports?.('field-sizing', 'content')) return;
    el.style.height = 'auto';
    el.style.height = `${el.scrollHeight}px`;
  }, [draft, pending]);

  const send = async () => {
    if (request.current || !providers.includes(provider) || !draft.trim()) return;
    const controller = new AbortController();
    request.current = controller;
    const messages: TemporaryMessage[] = [...history, { role: 'user', text: draft }];
    setPending(draft); setError('');
    try {
      const answer = await api.temporaryChat(provider, messages, controller.signal);
      if (!controller.signal.aborted) {
        setHistory([...messages, { role: 'assistant', text: answer.text }]);
        setDraft('');
      }
    } catch (e) {
      if (!controller.signal.aborted) {
        const key = e instanceof ApiError ? e.message : '';
        setError(key.startsWith('cli_missing;') ? errorText(t, e) : t(e instanceof ApiError && e.status === 413 ? 'composer.tooLong'
          : key === 'temporary_cli_missing' ? 'temporary.missing'
          : key === 'temporary_account' ? 'temporary.account'
          : key === 'temporary_busy' ? 'temporary.busy'
          : key === 'temporary_timeout' ? 'temporary.timeout' : 'temporary.failed'));
      }
    } finally {
      if (!controller.signal.aborted) setPending('');
      request.current = null;
    }
  };
  return <main id="main" className="temporary-chat">
      <h1>{t('temporary.title')}</h1>
      <div className="temporary-head">
        <select className="input" aria-label={t('library.agentLabel')} value={provider}
          disabled={Boolean(history.length || pending)} onChange={e => setProvider(e.target.value as typeof provider)}>
          {providers.map(p => <option key={p} value={p}>{p === 'codex' ? 'Codex' : 'Claude Code'}</option>)}
        </select>
        <small className="muted">{t('temporary.hint')}</small>
      </div>
      <div ref={list} className="temporary-history" role="log" aria-label={t('temporary.title')}>
        {history.map((m,i) => <div key={i} className={m.role === 'user' ? 'temporary-user' : 'temporary-answer'}>
          {m.role === 'user' ? m.text : <Markdown text={m.text} />}
        </div>)}
        {pending && <><div className="temporary-user">{pending}</div><span role="status">{t('common.loading')}</span></>}
      </div>
      {error && <InlineError>{error}</InlineError>}
      <div className="composer-box temporary-input">
        <textarea ref={field} autoFocus rows={1} value={pending ? '' : draft} readOnly={Boolean(pending)}
          aria-label={t('temporary.placeholder')} placeholder={t('temporary.placeholder')}
          onChange={e => setDraft(e.target.value)}
          onKeyDown={e => handleMessageEnter(e, settings.sendKey, send)} />
        <IconButton className="icon-act btn-send" label={t('composer.send')} disabled={!draft.trim() || Boolean(pending)} onClick={send}>
          <CornerDownLeft size={18} aria-hidden="true" />
        </IconButton>
        <VoiceInput field={field} disabled={Boolean(pending)} onText={words => setDraft(cur => cur.trim() ? `${cur.trimEnd()} ${words}` : words)} />
      </div>
  </main>;
}
