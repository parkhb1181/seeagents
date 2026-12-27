import { SegmentedControl } from './common';
import { useEffect, useMemo, useRef, useState } from 'react';
import { Menu } from './Menu';
import { Check, Shield, ShieldAlert } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { phoneMode } from '../lib/phone';
import type { BoardProvider } from '../types';
import {
  axisLabel,
  currentOption,
  optionLabel,
  optionTitle,
  isDangerous,
  newSessionPicks,
  offeredOptions,
  readPermissionPreference,
  rememberedPicks,
  phoneAxes,
  rememberPermissionPick,
  withPick,
  type PermAxis,
  type PermCatalog,
  type PermPicks, type DraftPicks } from '../lib/perm';

let catalogCache: Promise<PermCatalog> | null = null;

function useCatalog(enabled = true) {
  const [catalog, setCatalog] = useState<PermCatalog | null>(null);
  const [failed, setFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    if (!enabled) return;
    const request = catalogCache ??= api.getPermissionModes();
    let live = true;
    setFailed(false);
    request.then(
      (c) => { if (live) setCatalog(c); },
      () => {
        if (catalogCache === request) catalogCache = null;
        if (live) setFailed(true);
      },
    );
    return () => { live = false; };
  }, [attempt, enabled]);
  useEffect(() => {
    if (!enabled || !failed) return;
    const retry = () => setAttempt(n => n + 1);
    window.addEventListener('online', retry);
    return () => window.removeEventListener('online', retry);
  }, [failed, enabled]);
  return { catalog, failed, retry: () => setAttempt(n => n + 1) };
}

/** A new conversation has no session id yet. Keep its picks in the draft, not
 * in the existing session's permission endpoint. Both creation UIs use this. */
export function useDraftPermissions(provider: BoardProvider, enabled = true, initial?: DraftPicks) {
  const { catalog, failed, retry } = useCatalog(enabled);
  // What this draft picked itself, over what earlier sessions leave.
  const start = (p: BoardProvider, from?: DraftPicks) => from
    ? { remembered: from.inherited ?? {}, picked: from.picked ?? {} } : { remembered: readPermissionPreference(p), picked: {} as PermPicks };
  const [{ remembered, picked }, setPicked] = useState(() => start(provider, initial));
  const own = catalog?.[provider];
  const axes = useMemo(() => own && phoneMode() ? phoneAxes(own) : own, [own]);
  const picks = useMemo(() => axes ? { ...rememberedPicks(axes, remembered), ...(phoneMode() ? rememberedPicks : newSessionPicks)(axes, picked) } : {},
    [axes, remembered, picked]);
  return {
    axes, picks, ready: axes !== undefined, failed, retry,
    /** What a reopened draft starts with; nothing before the choices are known. */
    draft: axes ? picks : initial?.picked,
    inherited: axes ? undefined : initial?.inherited,
    reset: (nextProvider: BoardProvider, from?: DraftPicks) => setPicked(start(nextProvider, from)),
    pick: (axis: string, option: string) => {
      if (!axes?.some(a => a.id === axis && a.options.some(o => o.id === option))) return;
      setPicked(p => ({ ...p, picked: withPick(p.picked, axis, option) }));
      if (!isDangerous(axes, axis, option)) rememberPermissionPick(provider, axis, option);
    },
  };
}

export function PermissionLoad({ failed, retry }: { failed: boolean; retry: () => void }) {
  const { t } = useT();
  return <div className="perm-compact">
    <span className="small" role="status">{t(failed ? 'perm.title' : 'common.loading')}</span>
    {failed && <button type="button" className="link-btn small" onClick={retry}>{t('common.retry')}</button>}
  </div>;
}

/**
 * One native radio group per axis. The selected mode and any dangerous choice
 * keep their segmented appearance.
 */
export function PermissionPicker({
  provider,
  axes,
  picks,
  onPick,
  disabled,
}: {
  provider: BoardProvider;
  axes: PermAxis[];
  picks: PermPicks;
  onPick: (axis: string, option: string) => void;
  disabled?: boolean;
}) {
  const { t } = useT();
  return (
    <>
      {axes.map((axis) => {
        const current = currentOption(axis, picks);
        const name = axisLabel(t, provider, axis);
        return (
          <div key={axis.id} className="perm-axis">
            {axes.length > 1 && <span className="perm-axis-name">{name}</span>}
            <SegmentedControl group="radiogroup" label={name} value={current} disabled={disabled}
              onChange={id => onPick(axis.id, id)}
              options={offeredOptions(axis, current).map(o => ({
                value: o.id, label: optionLabel(t, provider, o),
                title: optionTitle(t, provider, o), className: provider === 'codex' && o.level === 'danger' ? 'perm-opt perm-neutral' : `perm-opt perm-${o.level}`,
              }))} />
            {current === null && (
              <span className="perm-config muted" title={t('perm.fromConfigHint')}>
                {t('perm.fromConfig')}
              </span>
            )}
          </div>
        );
      })}
    </>
  );
}

/** The composer's permission row for one session: read, picked and applied at once. */
export function PermissionBar({ provider, sessionId }: { provider: BoardProvider; sessionId: string }) {
  const { t } = useT();
  const catalogState = useCatalog();
  const [attempt, setAttempt] = useState(0);
  const [ready, setReady] = useState(false);
  const [saving, setSaving] = useState(false);
  const [picks, setPicks] = useState<PermPicks>({});
  const [note, setNote] = useState<{ error: boolean; text: string } | null>(null);
  // Answers to an older click (or another session) must not undo a newer one.
  const seq = useRef(0);

  useEffect(() => {
    setReady(false);
    setSaving(false);
    setPicks({});
    setNote(null);
    const mine = ++seq.current;
    api.getPermission(provider, sessionId).then(
      (s) => { if (mine === seq.current) { setPicks(s.picks); setReady(true); } },
      (e: unknown) => { if (mine === seq.current) setNote({ error: true, text: t('perm.failed', { msg: e instanceof Error ? e.message : String(e) }) }); },
    );
    return () => { ++seq.current; };
  }, [provider, sessionId, t, attempt]);

  // Changed on another device meanwhile.
  useEffect(() => {
    if (!ready || saving) return;
    let asked = 0;
    const look = () => {
      if (document.hidden) return;
      const mine = seq.current;
      const turn = ++asked;
      api.getPermission(provider, sessionId).then(s => {
        if (mine === seq.current && turn === asked) setPicks(old => JSON.stringify(old) === JSON.stringify(s.picks) ? old : s.picks);
      }, () => {});
    };
    window.addEventListener('focus', look);
    const timer = setInterval(look, 20_000);
    return () => { window.removeEventListener('focus', look); clearInterval(timer); };
  }, [provider, sessionId, ready, saving]);

  const loadFailed = !ready && Boolean(note?.error);
  useEffect(() => {
    if (!loadFailed) return;
    const retry = () => setAttempt(n => n + 1);
    window.addEventListener('online', retry);
    return () => window.removeEventListener('online', retry);
  }, [loadFailed]);

  useEffect(() => {
    if (!note || note.error) return;
    const timer = setTimeout(() => setNote(null), 4000);
    return () => clearTimeout(timer);
  }, [note]);

  const axes = catalogState.catalog?.[provider];
  if (catalogState.failed || loadFailed) {
    return <div className="perm-compact">
      <span className="small" role="status">{note?.text ?? t('perm.title')}</span>
      <button type="button" className="link-btn small" onClick={() => {
        if (catalogState.failed) catalogState.retry();
        if (loadFailed) setAttempt(n => n + 1);
      }}>{t('common.retry')}</button>
    </div>;
  }
  if (!axes || axes.length === 0) return null;

  const pick = (axis: string, option: string) => {
    const next = withPick(picks, axis, option);
    if (next === picks) return;
    setPicks(next);
    setSaving(true);
    const mine = ++seq.current;
    api.setPermission(provider, sessionId, { [axis]: option }).then(
      (s) => {
        if (mine !== seq.current) return;
        setSaving(false);
        setPicks(s.picks);
        if (!isDangerous(axes, axis, option)) rememberPermissionPick(provider, axis, option);
        setNote({ error: false, text: t(s.applies === 'now' ? 'perm.appliedNow' : 'perm.appliedNext') });
      },
      (e: unknown) => {
        if (mine !== seq.current) return;
        // It may have been applied all the same, with only the answer lost: ask what holds.
        const settle = () => {
          setSaving(false);
          setNote({ error: true, text: t('perm.failed', { msg: e instanceof Error ? e.message : String(e) }) });
        };
        api.getPermission(provider, sessionId).then(
          s => { if (mine === seq.current) { setPicks(s.picks); settle(); } },
          () => { if (mine === seq.current) { setReady(false); settle(); } },
        );
      },
    );
  };

  return <PermissionMenu key={`${provider}:${sessionId}`} provider={provider} axes={axes} picks={picks}
    disabled={!ready || saving} ready={ready} onPick={pick} note={note} />;
}

/** Shared compact menu; the caller decides whether a pick edits a draft or a
 * running session. No session API is called by this component. */
export function PermissionMenu({ provider, axes, picks, onPick, disabled, ready = true, note }: {
  provider: BoardProvider;
  axes: PermAxis[];
  picks: PermPicks;
  onPick: (axis: string, option: string) => void;
  disabled?: boolean;
  ready?: boolean;
  note?: { error: boolean; text: string } | null;
}) {
  const { t } = useT();
  const [open, setOpen] = useState(false);
  if (!axes.length) return null;
  const summary = axes.map(axis => {
    const option = axis.options.find(o => o.id === currentOption(axis, picks));
    return option ? optionLabel(t, provider, option) : t('perm.fromConfig');
  }).join(' · ');
  const elevated = axes.some(axis => axis.options.some(o => o.id === currentOption(axis, picks) && o.level === 'danger'));
  const danger = provider !== 'codex' && elevated;
  const Icon = elevated ? ShieldAlert : Shield;
  const label = ready ? `${t('perm.title')}: ${summary}` : t('perm.title');
  return (
    <div className="perm-compact">
      <button type="button" className={`foot-pick${danger ? ' perm-danger-text' : ''}`} title={label} aria-label={label}
        disabled={disabled} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(v => !v)}>
        <Icon className="perm-summary-icon" size={15} aria-hidden="true" />
        <span className="perm-summary">{ready ? summary : t('perm.title')}</span>
      </button>
      {open && !disabled && <Menu label={t('perm.title')} up align="right" onClose={() => setOpen(false)}
        items={axes.flatMap((axis, i) => offeredOptions(axis, currentOption(axis, picks)).map((o, j) => {
          const current = currentOption(axis, picks) === o.id;
          return { key: `${axis.id}:${o.id}`, separator: i > 0 && j === 0, heading: axes.length > 1 && j === 0 ? axisLabel(t, provider, axis) : undefined, current, danger: provider !== 'codex' && o.level === 'danger',
            label: <><span className="perm-menu-text">
              <span>{optionLabel(t, provider, o)}</span>
              {o.level === 'danger' && <small>{optionTitle(t, provider, o)}</small>}
            </span>{current && <Check size={14} aria-hidden="true" />}</>,
            onSelect: () => { if (picks[axis.id] !== o.id) onPick(axis.id, o.id); } };
        }))} />}
      {note && (
        <span className={`perm-note small${note.error ? ' inline-error' : ' muted'}`} role="status">
          {note.text}
        </span>
      )}
    </div>
  );
}
