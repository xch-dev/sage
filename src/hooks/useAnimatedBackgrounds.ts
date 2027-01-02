import { useLocalStorage, useMediaQuery } from 'usehooks-ts';

export function useAnimatedBackgrounds() {
  const [enabled, setEnabled] = useLocalStorage('animated-backgrounds', true);
  const prefersReducedMotion = useMediaQuery(
    '(prefers-reduced-motion: reduce)',
  );

  return {
    animatedBackgrounds: enabled && !prefersReducedMotion,
    setAnimatedBackgrounds: setEnabled,
    prefersReducedMotion,
  };
}
