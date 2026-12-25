import { useEffect, useRef, useState } from 'react';

/** The text of a field for a saved `value`. It follows the value, except while being edited. */
export function useFieldDraft(value: string) {
  const [draft, setDraft] = useState(value);
  /** The value the edit in progress began with; null while there is none. */
  const began = useRef<string | null>(null);
  useEffect(() => { if (began.current === null) setDraft(value); }, [value]);
  return {
    draft,
    edit: (next: string) => { began.current ??= value; setDraft(next); },
    /** Ends the edit. False when it left the text as it was, which then follows the value again. */
    finish: () => {
      const unchanged = began.current === draft;
      began.current = null;
      if (unchanged) setDraft(value);
      return !unchanged;
    },
    reset: () => { began.current = null; setDraft(value); },
  };
}
