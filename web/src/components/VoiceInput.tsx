import { useEffect, useRef, useState, type RefObject } from 'react';
import { Mic } from 'lucide-react';
import { api } from '../api';
import { useT, type TKey } from '../i18n';
import { phoneMode } from '../lib/phone';
import { hasWorkspaceModifier, MOD } from '../lib/sendKey';
import { IconButton } from './common';

interface Recognition {
  lang: string;
  interimResults: boolean;
  continuous: boolean;
  onresult: ((e: { resultIndex: number; results: ArrayLike<{ isFinal: boolean; 0: { transcript: string } }> }) => void) | null;
  onend: (() => void) | null;
  onerror: ((e: { error?: string }) => void) | null;
  start(): void;
  stop(): void;
  abort(): void;
}

export const voiceKeys = [MOD, 'Shift', 'D'];

export function speechConstructor(scope: unknown): (new () => Recognition) | undefined {
  const s = scope as { SpeechRecognition?: new () => Recognition; webkitSpeechRecognition?: new () => Recognition };
  return s.SpeechRecognition ?? s.webkitSpeechRecognition;
}

/** The desktop app starts the system's own dictation, which types into the focused box. */
const systemDictation = () => typeof window !== 'undefined'
  && Boolean((window as Window & { __seeagentsDictation?: boolean }).__seeagentsDictation);

const failure = (error?: string): TKey => error === 'not-allowed' || error === 'service-not-allowed' ? 'composer.voiceDenied'
  : error === 'audio-capture' ? 'composer.voiceNoMic'
    : error === 'network' ? 'composer.voiceNetwork' : 'composer.voiceFailed';

/** One microphone, one box: the one listening now, in whichever pane. */
let owner: (() => void) | null = null;

/** Ends this soon after they began, with nothing heard: the browser gives up on its own. */
const TOO_SOON = 500;

function release(r: Recognition) {
  r.onresult = r.onerror = r.onend = null;
  r.abort();
}

/** Speech typed into `field`, by its button or its shortcut. Never sends a message. */
export function VoiceInput({ disabled, field, onText }: { disabled: boolean; field: RefObject<HTMLTextAreaElement | null>; onText: (text: string) => void }) {
  const { t, lang } = useT();
  const system = systemDictation();
  const ctor = typeof window === 'undefined' ? undefined : speechConstructor(window);
  const [listening, setListening] = useState(false);
  const [failed, setFailed] = useState<TKey | null>(null);
  /** Words the browser may still change. */
  const [interim, setInterim] = useState('');
  const current = useRef<Recognition | null>(null);
  const append = useRef(onText);
  append.current = onText;
  const end = (why: TKey | null = null) => {
    current.current = null;
    setListening(false);
    setInterim('');
    setFailed(why);
  };
  const drop = () => {
    const r = current.current;
    if (!r) return;
    end();
    release(r);
  };
  useEffect(() => { if (disabled) drop(); }, [disabled]);
  // Not for a box nobody sees any more: its pane or tab went behind another.
  useEffect(() => {
    if (!listening) return;
    owner = drop;
    const timer = setInterval(() => {
      if (field.current?.checkVisibility?.({ visibilityProperty: true }) === false) drop();
    }, 300);
    return () => { clearInterval(timer); if (owner === drop) owner = null; };
  }, [listening]);
  // It stands over the conversation: long enough to read, then gone.
  useEffect(() => {
    if (!failed) return;
    const timer = setTimeout(() => setFailed(null), 8000);
    return () => clearTimeout(timer);
  }, [failed]);
  useEffect(() => () => {
    const r = current.current;
    current.current = null;
    if (r) release(r);
  }, []);

  const listen = (Speech: new () => Recognition) => {
    const r = new Speech();
    // The person ends it, not a pause for thought: some browsers stop at each one.
    let stopped = false;
    let quick = 0;
    let began = 0;
    let why: TKey | null = null;
    const start = () => { began = Date.now(); r.start(); };
    r.lang = lang;
    r.interimResults = true;
    r.continuous = true;
    r.onresult = (e) => {
      if (current.current !== r) return;
      quick = 0;
      let open = '';
      // Earlier words may still be open while only later ones changed.
      for (let i = 0; i < e.results.length; i++) {
        const words = e.results[i][0].transcript.trim();
        if (!words) continue;
        if (e.results[i].isFinal) { if (i >= e.resultIndex) append.current(words); } else open += (open && ' ') + words;
      }
      setInterim(open);
    };
    r.onerror = (e) => {
      // Silence is no failure, and `aborted` is someone else's microphone or our own stop.
      if (e.error === 'aborted') stopped = true;
      else if (e.error !== 'no-speech') why = failure(e.error);
    };
    r.onend = () => {
      if (current.current !== r) return;
      quick = Date.now() - began < TOO_SOON ? quick + 1 : 0;
      if (!stopped && !why && quick < 3) {
        setInterim('');
        try { start(); return; } catch { why = 'composer.voiceFailed'; }
      }
      end(why ?? (stopped ? null : 'composer.voiceFailed'));
    };
    const stop = r.stop.bind(r);
    r.stop = () => { stopped = true; stop(); };
    current.current = r;
    start();
  };
  const toggle = () => {
    if (disabled) return;
    field.current?.focus();
    if (system) {
      setFailed(null);
      api.dictate().then(({ ok }) => { if (!ok) setFailed('composer.voiceSystem'); }, () => setFailed('composer.voiceSystem'));
      return;
    }
    if (!ctor) return;
    if (current.current) { current.current.stop(); return; }
    setFailed(null);
    owner?.();
    try {
      listen(ctor);
      setListening(true);
    } catch {
      end('composer.voiceFailed');
    }
  };
  const run = useRef(toggle);
  run.current = toggle;
  useEffect(() => {
    const el = field.current;
    if (!el) return;
    const onKey = (e: KeyboardEvent) => {
      if (!e.shiftKey || e.altKey || !hasWorkspaceModifier(e) || e.code !== 'KeyD') return;
      e.preventDefault();
      if (!e.repeat) run.current();
    };
    el.addEventListener?.('keydown', onKey);
    return () => el.removeEventListener?.('keydown', onKey);
  }, [field]);

  // A phone's own keyboard has a microphone.
  if (!system && !ctor && phoneMode()) return null;
  const label = listening ? t('composer.voiceStop') : t('composer.voiceStart');
  return <>
    <IconButton className={listening ? 'icon-act voice-act is-on' : 'icon-act voice-act'} disabled={disabled || (!system && !ctor)} label={label} aria-pressed={system ? undefined : listening}
      title={!system && !ctor ? t('composer.voiceFailed') : `${label} (${voiceKeys.join('+')})`} onClick={toggle}>
      <Mic size={17} aria-hidden="true" />
    </IconButton>
    {(listening || failed) && <p className={failed ? 'voice-live failed' : 'voice-live'}>
      <span role="status">{t(failed ?? 'composer.voiceListening')}</span>
      {interim && <span aria-hidden="true">{interim.length > 48 ? `…${interim.slice(-48)}` : interim}</span>}
    </p>}
  </>;
}
