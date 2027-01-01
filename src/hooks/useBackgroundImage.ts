import {
  BackgroundImage,
  getLoadedBackgroundImage,
  loadBackgroundImage,
} from '@/lib/themeBackground';
import { useEffect, useState } from 'react';

/** What's known about a theme's background image, or undefined while it loads. */
export function useBackgroundImage(
  url: string | undefined,
): BackgroundImage | undefined {
  const [result, setResult] = useState<{
    url: string;
    image: BackgroundImage;
  }>();

  useEffect(() => {
    if (!url || getLoadedBackgroundImage(url)) return;

    let isCancelled = false;
    void loadBackgroundImage(url).then((image) => {
      if (!isCancelled) setResult({ url, image });
    });

    return () => {
      isCancelled = true;
    };
  }, [url]);

  if (!url) return undefined;

  return (
    getLoadedBackgroundImage(url) ??
    (result?.url === url ? result.image : undefined)
  );
}
