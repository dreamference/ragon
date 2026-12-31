// A thin rail of ticks at the left of the message column, one per user message (spec R36): the tick
// of the part on screen is bright and follows the scrolling; a click scrolls to its message.
import { useEffect, useRef, useState, type RefObject } from "react";

import { activeMessage } from "./position";

export function PositionRail(props: { container: RefObject<HTMLElement | null>; count: number; chat: string | null }) {
  const [at, setAt] = useState<number | null>(null);
  const messages = () => [...(props.container.current?.querySelectorAll<HTMLElement>(".item.user") ?? [])];
  useEffect(() => {
    const element = props.container.current;
    if (!element) return;
    const update = () => {
      const found = messages();
      const base = element.getBoundingClientRect().top - element.scrollTop;
      setAt(activeMessage(found.map((node) => node.getBoundingClientRect().top - base), element));
    };
    update();
    element.addEventListener("scroll", update, { passive: true });
    return () => element.removeEventListener("scroll", update);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [props.container, props.count, props.chat]);
  const rail = useRef<HTMLElement>(null);
  // A rail longer than its cap scrolls; the current tick is kept in view. Only the rail moves
  // (`scrollIntoView` could move the chat too).
  useEffect(() => {
    const element = rail.current;
    const tick = at === null ? undefined : (element?.children[at] as HTMLElement | undefined);
    if (!element || !tick) return;
    const reveal = () => {
      const bottom = tick.offsetTop + tick.offsetHeight;
      if (tick.offsetTop < element.scrollTop) element.scrollTop = tick.offsetTop;
      else if (bottom > element.scrollTop + element.clientHeight) element.scrollTop = bottom - element.clientHeight;
    };
    reveal();
    const observer = new ResizeObserver(reveal);
    observer.observe(element);
    return () => observer.disconnect();
  }, [at, props.count]);
  if (props.count < 2) return null;
  const jump = (index: number) => {
    const element = props.container.current;
    const message = messages()[index];
    if (!element || !message) return;
    // Scroll the chat directly so the Work pane cannot scroll with it.
    const top = message.getBoundingClientRect().top - element.getBoundingClientRect().top - element.clientTop;
    element.scrollTo({ top: element.scrollTop + top, behavior: "smooth" });
  };
  return (
    <nav ref={rail} className="position-rail" aria-label="Chat position">
      {Array.from({ length: props.count }, (_, index) => (
        <button key={index} type="button" className="position-tick" aria-label={`Jump to user message ${index + 1}`} aria-current={at === index ? "true" : undefined}
          onClick={() => jump(index)} />
      ))}
    </nav>
  );
}
