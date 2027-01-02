import { getCurrentWindow } from '@tauri-apps/api/window';
import { useSyncExternalStore } from 'react';

// On Windows, returning to Sage with Alt+Tab or the taskbar focuses the window but not the page,
// until the user clicks in it. The same goes for using an app that's open inside Sage.
let isWindowFocused = false;

function subscribe(onChange: () => void) {
  const unlisten = getCurrentWindow().onFocusChanged(({ payload }) => {
    isWindowFocused = payload;
    onChange();
  });
  window.addEventListener('focus', onChange);
  window.addEventListener('blur', onChange);
  document.addEventListener('visibilitychange', onChange);

  return () => {
    unlisten.then((stop) => stop());
    window.removeEventListener('focus', onChange);
    window.removeEventListener('blur', onChange);
    document.removeEventListener('visibilitychange', onChange);
  };
}

const isActive = () =>
  !document.hidden && (isWindowFocused || document.hasFocus());

/** Whether the user is in this window, rather than in another app. */
export function useWindowActive(): boolean {
  return useSyncExternalStore(subscribe, isActive);
}
