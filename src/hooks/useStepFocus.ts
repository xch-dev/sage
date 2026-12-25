import { useEffect, useRef } from 'react';

/** Moves keyboard and screen reader users to the start of each new step. The ref goes on its
 *  heading. */
export function useStepFocus(step: number) {
  const headingRef = useRef<HTMLHeadingElement>(null);
  const shownStep = useRef(step);

  useEffect(() => {
    if (shownStep.current === step) return;
    shownStep.current = step;
    headingRef.current?.focus();
  }, [step]);

  return headingRef;
}
