import { IconButton, InlineError } from './common';
import { useState } from 'react';
import { ExternalLink, FolderOpen } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { errText } from './libraryFormat';

export function FileActions({ path, exists }: { path: string; exists: boolean }) {
  const { t } = useT();
  const [error, setError] = useState<string | null>(null);
  const act = (reveal: boolean) => api.openFile(path, reveal).then(() => setError(null), (e) => setError(errText(e)));
  return (
    <span className="library-actions">
      {exists && (
        <>
          <IconButton label={t('library.open')} onClick={() => act(false)}>
            <ExternalLink size={14} aria-hidden="true" />
          </IconButton>
          <IconButton label={t('library.reveal')} onClick={() => act(true)}>
            <FolderOpen size={14} aria-hidden="true" />
          </IconButton>
        </>
      )}
      {error && <InlineError as="span" className="small">{error}</InlineError>}
    </span>
  );
}
