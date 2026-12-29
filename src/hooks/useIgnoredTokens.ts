import { i18n } from '@lingui/core';
import { t } from '@lingui/core/macro';
import { useEffect } from 'react';
import { toast } from 'react-toastify';
import { commands, events } from '../bindings';

/** Says when coins of a token aren't kept, since they'd be missing without a reason otherwise. */
export function useIgnoredTokens() {
  useEffect(() => {
    // Listen immediately so the first sync isn't lost while the catalog loads.
    const pending: (() => void)[] = [];
    const unsubscribe = i18n.on('change', () => {
      if (i18n.locale) pending.splice(0).forEach((warn) => warn());
    });
    let active = true;
    const unlisten = events.syncEvent.listen(async (event) => {
      if (event.payload.type !== 'revocable_token_ignored') return;

      const { asset_id, was_held } = event.payload;

      const token = await commands
        .getToken({ asset_id })
        .then((response) => response.token)
        .catch(() => null);
      const name = token?.ticker ?? token?.name ?? `${asset_id.slice(0, 8)}...`;

      if (!active) return;
      const warn = () => {
        const message = was_held
          ? t`You received ${name} that can't be taken back from you. The ${name} you had before could be, so it's no longer shown or counted in your balance.`
          : t`You were sent ${name} that can be taken back from you at any time, on different terms than the ${name} you already have. It isn't shown or counted in your balance. If this was for a payment or trade, don't treat it as paid.`;

        toast.warn(message, {
          autoClose: false,
          toastId: `revocable-token-ignored-${was_held}-${asset_id}`,
        });
      };
      if (i18n.locale) warn();
      else pending.push(warn);
    });

    return () => {
      active = false;
      unsubscribe();
      unlisten.then((u) => u());
    };
  }, []);
}
