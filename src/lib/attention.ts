import { getCurrentWindow, UserAttentionType } from '@tauri-apps/api/window';
import { platform } from '@tauri-apps/plugin-os';

/**
 * Asks the desktop window for attention, for a prompt the user should see. It
 * isn't awaited, so that a failure can't become the answer to a prompt which
 * is already showing.
 */
export function requestAttention() {
  const os = platform();
  if (os === 'macos' || os === 'windows' || os === 'linux') {
    getCurrentWindow()
      .requestUserAttention(UserAttentionType.Critical)
      .catch((error) =>
        console.warn('Failed to request window attention:', error),
      );
  }
}
