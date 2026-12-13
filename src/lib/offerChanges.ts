// Lets the pages that list offers know when one was saved, cancelled or deleted
// outside of them, such as by a WalletConnect request. Changes that come from
// the blockchain already reach them as sync events, but an offer saved in the
// wallet changes no coins, so nothing else would tell them.

type Listener = () => void;

const listeners = new Set<Listener>();

export function notifyOffersChanged() {
  for (const listener of listeners) listener();
}

export function onOffersChanged(listener: Listener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
