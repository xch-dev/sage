import { commands } from '@/bindings';
import { useErrors } from '@/hooks/useErrors';
import { useCallback, useEffect, useRef, useState } from 'react';

/** New words for a key, which are empty while they're being made. */
export function useNewWords(use24Words: boolean) {
  const { addError } = useErrors();
  const [mnemonic, setMnemonic] = useState('');
  const requestId = useRef(0);

  const regenerate = useCallback(() => {
    const id = ++requestId.current;

    commands
      .generateMnemonic({ use_24_words: use24Words })
      .then((data) => {
        if (id === requestId.current) setMnemonic(data.mnemonic);
      })
      .catch((error) => {
        if (id === requestId.current) addError(error);
      });
  }, [use24Words, addError]);

  useEffect(() => {
    // Words of another length must not be written down for this one.
    setMnemonic('');
    regenerate();
  }, [regenerate]);

  return { mnemonic, regenerate };
}
