/** Why work is stopped whose time is up; any other reason to stop it is the person's. */
export class OutOfTimeError extends Error {}

/** A card that is open stops the clock, so the time left may not shrink between two looks at it. */
const LOOK_AGAIN_MS = 250;

/**
 * Calls `then` once `limitMs` of work have passed. `waitedMs` is the total time people have spent answering
 * cards so far: that is not work. Returns what stops the clock.
 */
export function afterWork(limitMs: number, waitedMs: () => number, then: () => void): () => void {
  const startedAt = performance.now();
  const waitedBefore = waitedMs();
  const look = () => {
    const left = limitMs - (performance.now() - startedAt - (waitedMs() - waitedBefore));
    if (left <= 0) then();
    else timer = setTimeout(look, Math.max(left, LOOK_AGAIN_MS));
  };
  let timer = setTimeout(look, limitMs);
  return () => clearTimeout(timer);
}
