// The app's own tooltip for everything that carries a `title` (ruling 12-21/6, tracker #79): the look of
// `.tip`, after the same moment, on hover and on a focus made with Tab. While the pointer is on such an
// element its title is held here, or the system's tooltip would come on top; it goes back when the pointer leaves.
// The attribute stays, empty, meanwhile: the app taking an absent one away could not be seen (tracker #2137).

const WAIT_MS = 400;
const GAP = 6;
const EDGE = 4;

/** `text` is empty once the app took the title away: nothing is shown, and nothing goes back. `again`: its tooltip was up then, or still to come. */
interface Held { element: Element; text: string; again?: "up" | "due"; added: "aria-label" | "aria-description" | null; watch: MutationObserver }

export function installTitleTips(document: Document): () => void {
  let held: Held | null = null;
  let tip: HTMLElement | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  /** The button with a tooltip of its own (`.tip`) that was clicked: its tooltip is off until the pointer leaves. */
  let clicked: Element | null = null;
  let tabbed = false;

  const hide = () => { clearTimeout(timer); timer = undefined; tip?.remove(); tip = null; };
  /** A click, a key or a scroll: it stays away until the pointer comes again, whatever the title does. */
  const dismiss = () => { hide(); if (held) held.again = undefined; };
  /** Gives an element whose title is held the name or description the title was. */
  const name = (element: Element, text: string): Held["added"] => {
    const named = element.hasAttribute("aria-label") || element.hasAttribute("aria-labelledby") || Boolean(element.textContent?.trim());
    const wanted = named ? "aria-description" : "aria-label";
    if (element.hasAttribute(wanted)) return null;
    element.setAttribute(wanted, text);
    return wanted;
  };
  /** Takes that back, unless the app has written its own there since. */
  const unname = ({ element, text, added }: Held) => {
    if (added && element.getAttribute(added) === text) element.removeAttribute(added);
  };
  /** Takes in what the app did to the held title since: a new one ("Hide sidebar" becomes "Show sidebar"), or none. */
  const take = (changes: MutationRecord[] = []): boolean => {
    if (!held || changes.length + held.watch.takeRecords().length === 0) return false;
    const next = held.element.getAttribute("title") ?? "";
    unname(held);
    held.text = next;
    held.added = next ? name(held.element, next) : null;
    if (next) {
      held.element.setAttribute("title", "");
      held.watch.takeRecords(); // This write is not the app's.
    }
    return true;
  };
  /** The same for the tooltip: it goes with the title, and comes with a new one as far as it was. */
  const follow = (changes: MutationRecord[]) => {
    const had = held?.text;
    if (!take(changes) || !held) return;
    if (held.text) {
      const { again } = held;
      held.again = undefined;
      if (tip || again === "up") show();
      else if (again === "due") timer = setTimeout(show, WAIT_MS);
    } else {
      if (had) held.again = tip ? "up" : timer !== undefined ? "due" : undefined;
      hide();
    }
  };
  const release = () => {
    hide();
    if (!held) return;
    // What the app did to the title in this same moment counts too, but shows nothing any more.
    take();
    const { element, text, watch } = held;
    unname(held);
    held = null;
    watch.disconnect();
    if (text) element.setAttribute("title", text);
  };
  const show = () => {
    timer = undefined;
    if (!held?.text || !held.element.isConnected) return;
    hide();
    tip = document.createElement("span");
    tip.className = "title-tip";
    tip.setAttribute("aria-hidden", "true");
    tip.setAttribute("popover", "manual");
    tip.textContent = held.text;
    document.body.append(tip);
    // Above an open dialog too, which is in the top layer.
    tip.showPopover?.();
    const at = held.element.getBoundingClientRect();
    const own = tip.getBoundingClientRect();
    const view = document.documentElement;
    const below = at.bottom + GAP;
    const top = below + own.height > view.clientHeight - EDGE ? at.top - GAP - own.height : below;
    const left = at.left + at.width / 2 - own.width / 2;
    tip.style.top = `${Math.max(EDGE, top)}px`;
    tip.style.left = `${Math.max(EDGE, Math.min(left, view.clientWidth - EDGE - own.width))}px`;
  };
  const hold = (element: Element) => {
    release();
    const text = element.getAttribute("title")!;
    const added = name(element, text);
    element.setAttribute("title", "");
    const watch = new MutationObserver(follow);
    watch.observe(element, { attributes: true, attributeFilter: ["title"] });
    held = { element, text, added, watch };
    timer = setTimeout(show, WAIT_MS);
  };

  const over = (event: Event) => {
    const target = event.target instanceof Element ? event.target : null;
    if (clicked && !(target && clicked.contains(target))) { clicked.removeAttribute("data-tip-off"); clicked = null; }
    const element = target?.closest("[title]") ?? null;
    if (held && target && held.element.contains(target) && (!element || element === held.element || !held.element.contains(element))) return;
    if (element?.getAttribute("title")) hold(element);
    else release();
  };
  const down = (event: Event) => {
    tabbed = false;
    dismiss();
    const button = event.target instanceof Element ? event.target.closest(".tip-button, .rail-button") : null;
    if (button) { clicked?.removeAttribute("data-tip-off"); clicked = button; button.setAttribute("data-tip-off", ""); }
  };
  const key = (event: Event) => { tabbed = (event as KeyboardEvent).key === "Tab"; dismiss(); };
  const focus = (event: Event) => {
    const element = event.target instanceof Element ? event.target : null;
    if (tabbed && element?.getAttribute("title")) hold(element);
  };
  const blur = (event: Event) => { if (held && event.target === held.element) release(); };
  const leave = () => { if (clicked) { clicked.removeAttribute("data-tip-off"); clicked = null; } release(); };

  const heard: [string, (event: Event) => void][] = [["pointerover", over], ["pointerdown", down], ["keydown", key], ["focusin", focus], ["focusout", blur], ["scroll", dismiss], ["wheel", dismiss]];
  for (const [name, listener] of heard) document.addEventListener(name, listener, { capture: true, passive: true });
  document.documentElement.addEventListener("pointerleave", leave);
  return () => {
    release();
    for (const [name, listener] of heard) document.removeEventListener(name, listener, { capture: true });
    document.documentElement.removeEventListener("pointerleave", leave);
  };
}
