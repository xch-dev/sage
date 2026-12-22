import { commands, KeyInfo } from '@/bindings';
import { useErrors } from '@/hooks/useErrors';
import { useEffect, useState } from 'react';

/** Finds a wallet's key in the keychain: its public information, `null` if the wallet has none,
 *  or `undefined` until the keychain has loaded, so a hot wallet isn't shown as cold. A BLS
 *  wallet's key has the same fingerprint as the wallet. */
export function useKeys() {
  const { addError } = useErrors();
  const [keys, setKeys] = useState<Map<number, KeyInfo> | null>(null);

  useEffect(() => {
    commands
      .getKeys({})
      .then((data) =>
        setKeys(new Map(data.keys.map((key) => [key.fingerprint, key]))),
      )
      .catch(addError);
  }, [addError]);

  return (fingerprint: number): KeyInfo | null | undefined =>
    keys === null ? undefined : (keys.get(fingerprint) ?? null);
}
