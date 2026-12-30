/** Some engines report the key that commits a candidate after composition has ended. */
export function isImeKey(event: KeyboardEvent): boolean {
  return event.isComposing || event.keyCode === 229;
}
