import { IconButton } from './common';
import { useEffect, useRef, useState } from 'react';
import { Mic, MicOff } from 'lucide-react';
import { useT } from '../i18n';

interface Recognition {
  lang: string;
  interimResults: boolean;
  continuous: boolean;
  onresult: ((e: { resultIndex: number; results: ArrayLike<{ isFinal: boolean; 0: { transcript: string } }> }) => void) | null;
  onend: (() => void) | null;
  onerror: (() => void) | null;
  start(): void;
  stop(): void;
  abort(): void;
}

export function speechConstructor(scope: unknown): (new () => Recognition) | undefined {
  const s = scope as { SpeechRecognition?: new () => Recognition; webkitSpeechRecognition?: new () => Recognition };
  return s.SpeechRecognition ?? s.webkitSpeechRecognition;
}

/** Browser-provided speech recognition only; never sends or submits a message. */
export function VoiceInput({ disabled, onText }: { disabled: boolean; onText: (text: string) => void }) {
  const { t, lang } = useT();
  const ctor = typeof window === 'undefined' ? undefined : speechConstructor(window);
  const [listening, setListening] = useState(false);
  const [failed, setFailed] = useState(false);
  const current = useRef<Recognition | null>(null);
  const append = useRef(onText);
  append.current = onText;
  useEffect(() => {
    if (!disabled || !current.current) return;
    const r = current.current;
    current.current = null;
    r.onresult = r.onerror = r.onend = null;
    setListening(false);
    r.abort();
  }, [disabled]);
  useEffect(() => () => {
    const r = current.current;
    current.current = null;
    if (r) {
      r.onresult = r.onerror = r.onend = null;
      r.abort();
    }
  }, []);
  const toggle = () => {
    if (!ctor) return;
    if (current.current) {
      current.current.stop();
      return;
    }
    setFailed(false);
    try {
      const r = new ctor();
      current.current = r;
      r.lang = lang;
      r.interimResults = false;
      r.continuous = false;
      r.onresult = (e) => {
        if (current.current !== r) return;
        for (let i = e.resultIndex; i < e.results.length; i++) {
          const result = e.results[i];
          if (result.isFinal && result[0].transcript.trim()) append.current(result[0].transcript.trim());
        }
      };
      r.onend = () => {
        if (current.current === r) { current.current = null; setListening(false); }
      };
      r.onerror = () => {
        if (current.current === r) { current.current = null; setListening(false); setFailed(true); }
      };
      r.start();
      setListening(true);
    } catch {
      current.current = null;
      setFailed(true);
      setListening(false);
    }
  };
  const label = listening ? t('composer.voiceStop') : t('composer.voiceStart');
  return <IconButton className="icon-act" disabled={disabled || !ctor} label={label} aria-pressed={listening}
    title={failed || !ctor ? t('composer.voiceFailed') : label} onClick={toggle}>
    {listening ? <MicOff size={17} aria-hidden="true" /> : <Mic size={17} aria-hidden="true" />}
  </IconButton>;
}
