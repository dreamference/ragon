// The position rail of a long chat (spec R36): which user message the view is at. Pure.

/**
 * The index of the user message the reader is at: the last one whose top is above 35% of the
 * visible height; the last message once the end is in view; null without messages.
 */
export function activeMessage(tops: number[], view: { scrollTop: number; clientHeight: number; scrollHeight: number }): number | null {
  if (tops.length === 0) return null;
  if (view.scrollTop + view.clientHeight >= view.scrollHeight - 2) return tops.length - 1;
  const line = view.scrollTop + view.clientHeight * 0.35;
  let at = 0;
  tops.forEach((top, index) => {
    if (top <= line) at = index;
  });
  return at;
}
