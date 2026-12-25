// The app's own tooltip for everything that carries a `title` (ruling 12-21/6, tracker #79): the look of
// `.tip`, after the same moment, on hover and on a focus made with Tab. While the pointer is on such an
// element its title is held here, or the system's tooltip would come on top; it goes back when the pointer leaves.

const WAIT_MS = 400;
const GAP = 6;
const EDGE = 4;

interface Held { element: Element; text: string; added: "aria-label" | "aria-description" | null; watch: MutationObserver }

export function installTitleTips(document: Document): () => void {
  let held: Held | null = null;
  let tip: HTMLElement | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  /** The button with a tooltip of its own (`.tip`) that was clicked: its tooltip is off until the pointer leaves. */
  let clicked: Element | null = null;
  let tabbed = false;

  const hide = () => { clearTimeout(timer); tip?.remove(); tip = null; };
  const release = () => {
    hide();
    if (!held) return;
    const { element, text, added, watch } = held;
    held = null;
    watch.disconnect();
    if (added) element.removeAttribute(added);
    if (!element.hasAttribute("title")) element.setAttribute("title", text);
  };
  const show = () => {
    if (!held?.element.isConnected) return;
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
    const named = element.hasAttribute("aria-label") || element.hasAttribute("aria-labelledby") || Boolean(element.textContent?.trim());
    const wanted = named ? "aria-description" : "aria-label";
    const added = element.hasAttribute(wanted) ? null : wanted;
    if (added) element.setAttribute(added, text);
    element.removeAttribute("title");
    // The app may write a new title meanwhile ("Hide sidebar" becomes "Show sidebar").
    const watch = new MutationObserver(() => {
      const next = element.getAttribute("title");
      if (!held || held.element !== element || !next) return;
      element.removeAttribute("title");
      held.text = next;
      if (held.added) element.setAttribute(held.added, next);
      if (tip) show();
    });
    watch.observe(element, { attributes: true, attributeFilter: ["title"] });
    held = { element, text, added, watch };
    timer = setTimeout(show, WAIT_MS);
  };

  const over = (event: Event) => {
    const target = event.target instanceof Element ? event.target : null;
    if (clicked && !(target && clicked.contains(target))) { clicked.removeAttribute("data-tip-off"); clicked = null; }
    const element = target?.closest("[title]") ?? null;
    if (held && target && held.element.contains(target) && (!element || !held.element.contains(element))) return;
    if (element?.getAttribute("title")) hold(element);
    else release();
  };
  const down = (event: Event) => {
    tabbed = false;
    hide();
    const button = event.target instanceof Element ? event.target.closest(".tip-button, .rail-button") : null;
    if (button) { clicked?.removeAttribute("data-tip-off"); clicked = button; button.setAttribute("data-tip-off", ""); }
  };
  const key = (event: Event) => { tabbed = (event as KeyboardEvent).key === "Tab"; hide(); };
  const focus = (event: Event) => {
    const element = event.target instanceof Element ? event.target : null;
    if (tabbed && element?.getAttribute("title")) hold(element);
  };
  const blur = (event: Event) => { if (held && event.target === held.element) release(); };
  const leave = () => { if (clicked) { clicked.removeAttribute("data-tip-off"); clicked = null; } release(); };

  const heard: [string, (event: Event) => void][] = [["pointerover", over], ["pointerdown", down], ["keydown", key], ["focusin", focus], ["focusout", blur], ["scroll", hide], ["wheel", hide]];
  for (const [name, listener] of heard) document.addEventListener(name, listener, { capture: true, passive: true });
  document.documentElement.addEventListener("pointerleave", leave);
  return () => {
    release();
    for (const [name, listener] of heard) document.removeEventListener(name, listener, { capture: true });
    document.documentElement.removeEventListener("pointerleave", leave);
  };
}
