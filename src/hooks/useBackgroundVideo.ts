import { loadBackgroundVideo } from '@/lib/backgroundVideo';
import { useEffect, useState } from 'react';

/**
 * A video of an animated background, once there is one. Making it takes as long as the animation
 * does, and only happens while `isActive`, since a window in the background runs its timers late.
 */
export function useBackgroundVideo(
  url: string | undefined,
  isActive: boolean,
): string | undefined {
  const [video, setVideo] = useState<{ url: string; src: string }>();
  const src = video && video.url === url ? video.src : undefined;

  useEffect(() => {
    if (!url || src || !isActive) return;

    const controller = new AbortController();
    loadBackgroundVideo(url, controller.signal)
      .then((blob) => {
        if (blob && !controller.signal.aborted) {
          setVideo({ url, src: URL.createObjectURL(blob) });
        }
      })
      .catch((error) => {
        if (!controller.signal.aborted) {
          console.warn('Could not load the theme background video:', error);
        }
      });

    return () => controller.abort();
  }, [url, src, isActive]);

  useEffect(() => {
    if (!video) return;
    return () => URL.revokeObjectURL(video.src);
  }, [video]);

  return src;
}
