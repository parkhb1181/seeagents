import { SegmentedControl, InlineError, Button } from './common';
import { useMemo, useState } from 'react';
import { api } from '../api';
import { useSettings } from '../state/app';
import { effortLabel } from './ModelCard';
import { phoneMode } from '../lib/phone';
import { useT } from '../i18n';
import type { BoardProvider, ModelsResp } from '../types';
import { ProviderMark } from './ui';
import { errText } from './libraryFormat';

export function FolderField({ value, onChange, folders, label }: { value: string; onChange: (v: string) => void; folders: string[]; label: string }) {
  const { t } = useT();
  const id = useMemo(() => `folders-${Math.random().toString(36).slice(2)}`, []);
  const { meta } = useSettings();
  const [picking, setPicking] = useState(false);
  const [pickError, setPickError] = useState<string | null>(null);
  const pick = () => {
    setPicking(true);
    setPickError(null);
    api
      .pickFolder()
      .then((r) => {
        if (r.path) onChange(r.path);
      })
      .catch((e) => setPickError(errText(e)))
      .finally(() => setPicking(false));
  };
  return (
    <label className="field">
      <span>{label}</span>
      <span className="folder-row">
        {phoneMode() ? (
          <select className="input" value={value} onChange={e => onChange(e.target.value)}>
            {folders.length === 0 && <option value="">{t('tabs.noFolders')}</option>}
            {folders.map(folder => <option key={folder} value={folder}>{folder}</option>)}
          </select>
        ) : <input className="input" list={id} value={value} placeholder="~/project" onChange={(e) => onChange(e.target.value)} />}
        {!phoneMode() && meta?.platform === 'macos' && (
          <Button type="button" small disabled={picking} onClick={pick}>
            {t('library.browse')}
          </Button>
        )}
      </span>
      {!phoneMode() && meta && meta.platform !== 'macos' && <span className="muted small">{t('library.folderManual')}</span>}
      {pickError && <InlineError as="span">{pickError}</InlineError>}
      <datalist id={id}>
        {folders.map((f) => (
          <option key={f} value={f} />
        ))}
      </datalist>
    </label>
  );
}

export function ModelFields({
  models,
  provider,
  model,
  effort,
  onChange,
}: {
  models: ModelsResp | null;
  provider: BoardProvider;
  model: string;
  effort: string;
  onChange: (next: { model?: string; effort?: string }) => void;
}) {
  const { t } = useT();
  const list = models?.[provider];
  if (!list) return null;
  // A model's own levels (Antigravity, Codex), else the provider's.
  const picked = list.models.find((m) => m.id === model);
  const efforts = picked?.efforts.length ? picked.efforts : list.efforts;
  return (
    <div className="field-row">
      <label className="field">
        <span>{t('library.model')}</span>
        <select
          className="input"
          value={model}
          onChange={(e) => {
            // A level the new model does not have goes back to the default.
            const next = list.models.find((m) => m.id === e.target.value);
            const keep = !effort || !next?.efforts.length || next.efforts.includes(effort);
            onChange({ model: e.target.value, ...(keep ? {} : { effort: '' }) });
          }}
        >
          <option value="">{t('library.defaultModel')}</option>
          {list.models.map((m) => (
            <option key={m.id} value={m.id}>
              {m.label}
            </option>
          ))}
        </select>
      </label>
      {efforts.length > 0 && (
        <label className="field">
          <span>{t('library.effort')}</span>
          <select className="input" value={effort} onChange={(e) => onChange({ effort: e.target.value })}>
            <option value="">{t('library.defaultModel')}</option>
            {efforts.map((x) => (
              <option key={x} value={x}>
                {effortLabel(t, x)}
              </option>
            ))}
          </select>
        </label>
      )}
    </div>
  );
}

const AGENT_NAMES: Record<BoardProvider, string> = { claude: 'Claude Code', codex: 'Codex', antigravity: 'Antigravity' };

export function ProviderField<P extends BoardProvider>({ value, onChange, options }: { value: P; onChange: (p: P) => void; options: readonly P[] }) {
  const { t } = useT();
  return (
    <SegmentedControl label={t('library.agentLabel')} value={value} onChange={onChange}
      options={options.map(p => ({ value: p, label: <><ProviderMark provider={p} /> {AGENT_NAMES[p]}</> }))} />
  );
}
