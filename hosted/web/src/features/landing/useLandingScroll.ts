import { useEffect, type RefObject } from "react";

const wheelGap = 150;
const wheelIntent = 8;
const wheelReversal = 24;
const swipeIntent = 12;
const edgeTolerance = 2;

type Direction = -1 | 1;
type Stop = { section: HTMLElement; content: HTMLElement };
type Turn = { from: Stop; to: Stop; direction: Direction };

export function useLandingScroll(landing: RefObject<HTMLDivElement | null>, signingIn: boolean, showPricing: boolean) {
  useEffect(() => {
    const root = landing.current;
    const header = root?.querySelector(".landing-header");
    if (!root || !header) return;
    if (signingIn) {
      header.removeAttribute("data-divider");
      return;
    }
    const stops = Array.from(root.querySelectorAll<HTMLElement>(".landing-stop"), section => ({
      section, content: section.firstElementChild as HTMLElement,
    }));
    const reduced = matchMedia("(prefers-reduced-motion: reduce)");
    const events = new AbortController();
    const footer = root.querySelector(".landing-footer");
    const passive = { passive: true, signal: events.signal };
    const active = { passive: false, signal: events.signal };
    const opening = stops[0]?.section;
    const syncDivider = () => {
      if (opening) header.toggleAttribute("data-divider",
        opening.getBoundingClientRect().bottom <= header.getBoundingClientRect().bottom + edgeTolerance);
    };
    syncDivider();
    window.addEventListener("scroll", syncDivider, passive);
    window.addEventListener("resize", syncDivider, passive);
    let frame = 0;
    let fades: Animation[] = [];
    let wheel: { last: number; direction: Direction; distance: number; turn: Turn | undefined; handled: boolean } | undefined;
    let finger: { x: number; y: number; mode: "undecided" | "native" | "held"; turn?: Turn; distance: number } | undefined;
    let reading: { stop: Stop; direction: Direction } | undefined;
    let guideDrag: { min: number; max: number; y: number; time: number; velocity: number } | undefined;
    let glide = 0;
    function stopGuide() {
      cancelAnimationFrame(glide);
      glide = 0;
      guideDrag = undefined;
    }

    function resetMotion() {
      cancelAnimationFrame(frame);
      frame = 0;
      fades.forEach(fade => fade.cancel());
      fades = [];
    }

    function reset() {
      resetMotion();
      stopGuide();
      wheel = finger = undefined;
      reading = undefined;
    }

    const viewportHeight = () => visualViewport?.height ?? document.documentElement.clientHeight;
    const clampScroll = (offset: number) => {
      const page = document.documentElement;
      return Math.max(0, Math.min(offset, page.scrollHeight - page.clientHeight));
    };
    function edge(stop: Stop, direction: Direction) {
      const rect = stop.section.getBoundingClientRect();
      const start = scrollY + rect.top - header!.getBoundingClientRect().height;
      return clampScroll(direction > 0 ? start : Math.max(start, scrollY + rect.bottom - viewportHeight()));
    }

    function readingEnd(stop: Stop) {
      if (stop.section.id !== "pricing") return edge(stop, -1);
      // Bottom padding is not another screen of prices to scroll through.
      return Math.max(edge(stop, 1), clampScroll(scrollY + stop.content.getBoundingClientRect().bottom - viewportHeight()));
    }

    function nextTurn(direction: Direction): Turn | undefined {
      const y = scrollY;
      for (let index = 0; index < stops.length - 1; index++) {
        const above = stops[index]!;
        const below = stops[index + 1]!;
        const upperEnd = direction > 0 ? readingEnd(above) : edge(above, -1);
        const lowerStart = edge(below, 1);
        // The span between a stop's two edges is native reading space, not a transition.
        if (y >= upperEnd - edgeTolerance && y <= lowerStart + edgeTolerance) {
          if (direction > 0 && y < lowerStart - edgeTolerance) return { from: above, to: below, direction };
          if (direction < 0 && y > upperEnd + edgeTolerance) return { from: below, to: above, direction };
        }
      }
    }

    function readingEdge(direction: Direction, distance: number) {
      for (const stop of stops) {
        if (stop === stops.at(direction > 0 ? -1 : 0)) continue;
        const boundary = direction > 0 ? readingEnd(stop) : edge(stop, 1);
        const remaining = (boundary - scrollY) * direction;
        const inside = (scrollY - edge(stop, direction)) * direction >= -edgeTolerance;
        if (inside && remaining > edgeTolerance && remaining <= distance) return boundary;
      }
    }

    function turnPage({ from, to, direction }: Turn) {
      resetMotion();
      const start = scrollY;
      const destination = () => Math.round(edge(to, direction));
      if (reduced.matches) {
        window.scrollTo({ top: destination(), behavior: "instant" });
        return;
      }
      const exitTime = 96;
      const enterTime = 264;
      const duration = exitTime + enterTime;
      const availableHeight = viewportHeight() - header!.getBoundingClientRect().height;
      const continuous = matchMedia("(max-width: 700px), (pointer: coarse)").matches ||
        [from, to].some(stop => stop.section.getBoundingClientRect().height < availableHeight - edgeTolerance);
      const shift = direction * 12;
      const offset = (stop: Stop, y: number) => stop.content.classList.contains("landing-connection-stage")
        ? "none" : `translateY(${y}px)`;
      // Short sections can already be visible together. Don't fade out content in their shared viewport.
      // Full-height stops switch at the fade seam, with the header staying still.
      fades = continuous ? [] : [
        from.content.animate(
          [{ opacity: 1, transform: "none" }, { opacity: 0, transform: offset(from, -shift / 2) }],
          { duration: exitTime, easing: "ease-in", fill: "both" },
        ),
        to.content.animate(
          [{ opacity: 0, transform: offset(to, shift) }, { opacity: 1, transform: "none" }],
          { duration: enterTime, easing: "cubic-bezier(.16, 1, .3, 1)", fill: "both" },
        ),
      ];
      fades.forEach(fade => { fade.pause(); fade.currentTime = 0; });
      const started = performance.now();
      let lastPosition = start;
      function moveTo(top: number) {
        if (top !== scrollY) window.scrollTo({ top, behavior: "instant" });
        lastPosition = scrollY;
      }
      function advance(now: number) {
        if (Math.abs(scrollY - lastPosition) > edgeTolerance) {
          resetMotion();
          return;
        }
        const time = Math.max(0, now - started);
        if (continuous) {
          const end = destination();
          const progress = 1 - (1 - Math.min(1, time / duration)) ** 3;
          const top = Math.round(start + (end - start) * progress);
          moveTo(top);
          if (top === end) {
            resetMotion();
            return;
          }
        } else {
          const [out, incoming] = fades;
          if (!out || !incoming) return;
          out.currentTime = Math.min(exitTime, time);
          if (time >= exitTime) {
            moveTo(destination());
            incoming.currentTime = Math.min(enterTime, time - exitTime);
          }
        }
        if (time < duration) frame = requestAnimationFrame(advance);
        else resetMotion();
      }
      frame = requestAnimationFrame(advance);
    }

    const zoomed = () => (visualViewport?.scale ?? 1) > 1;
    const dialogOpen = () => root.querySelector("dialog[open]") !== null;
    const insideListbox = (target: EventTarget | null) => target instanceof Element && target.closest('[role="listbox"]');

    // Keep native touch momentum inside the current reading stop, even after lift-off.
    window.addEventListener("scroll", () => {
      if (!reading) return;
      const { stop, direction } = reading;
      const limit = direction > 0 ? readingEnd(stop) : edge(stop, 1);
      if ((scrollY - limit) * direction > edgeTolerance)
        window.scrollTo({ top: Math.round(limit), behavior: "instant" });
    }, passive);
    for (const event of ["pointerdown", "keydown", "wheel", "focusin"]) {
      window.addEventListener(event, () => { reading = undefined; stopGuide(); }, { ...passive, capture: true });
    }

    root.addEventListener("mousedown", event => {
      if (event.button !== 1 || (event.target instanceof Element && event.target.closest("a[href]"))) return;
      event.preventDefault();
    }, active);

    root.addEventListener("wheel", event => {
      if (event.defaultPrevented || !event.cancelable || event.ctrlKey || event.shiftKey || zoomed() || dialogOpen() || insideListbox(event.target)) return;
      const scale = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? innerHeight : 1;
      const delta = event.deltaY * scale;
      const now = event.timeStamp;
      if (Math.abs(event.deltaX) >= Math.abs(event.deltaY)) {
        if (delta && wheel?.handled && now - wheel.last < wheelGap) {
          event.preventDefault();
          wheel.last = now;
        }
        return;
      }
      const direction = delta > 0 ? 1 : -1;
      if (frame) {
        // Late momentum belongs to the active turn, even after a gap.
        event.preventDefault();
        if (wheel?.handled) wheel.last = now;
        else wheel = { last: now, direction, distance: 0, handled: true, turn: undefined };
        return;
      }
      const reversing = wheel?.handled && direction !== wheel.direction && Math.abs(delta) >= wheelReversal;
      if (!wheel || now - wheel.last >= wheelGap || reversing) {
        wheel = { last: now, direction, distance: 0, handled: false, turn: nextTurn(direction) };
      }
      wheel.last = now;
      if (wheel.handled || wheel.turn) event.preventDefault();
      if (wheel.handled) return;
      if (wheel.turn) {
        wheel.distance += delta * wheel.turn.direction;
        if (wheel.distance >= wheelIntent) {
          wheel.handled = true;
          turnPage(wheel.turn);
        } else if (wheel.distance <= -wheelIntent) {
          wheel.turn = undefined;
        }
      } else {
        // A large delta inside a tall section may reach its far edge, but
        // must not carry the same gesture through the next section.
        const boundary = readingEdge(direction, Math.abs(delta));
        if (boundary === undefined) return;
        event.preventDefault();
        wheel.handled = true;
        window.scrollTo({ top: Math.round(boundary), behavior: "instant" });
      }
    }, active);

    root.addEventListener("touchstart", event => {
      stopGuide();
      reading = undefined;
      if (event.touches.length !== 1 || zoomed() || dialogOpen() || insideListbox(event.target)) {
        finger = undefined;
        return;
      }
      wheel = undefined;
      const touch = event.touches[0]!;
      finger = { x: touch.clientX, y: touch.clientY, mode: "undecided", distance: 0 };
    }, passive);
    root.addEventListener("touchmove", event => {
      if (event.touches.length !== 1 || zoomed()) { stopGuide(); finger = undefined; return; }
      if (!finger || finger.mode === "native") return;
      const touch = event.touches[0]!;
      const dy = finger.y - touch.clientY;
      if (finger.mode === "undecided") {
        if (event.defaultPrevented || Math.abs(dy) <= Math.abs(finger.x - touch.clientX)) {
          finger.mode = "native";
          return;
        }
        const direction = dy > 0 ? 1 : -1;
        const turn = frame ? undefined : nextTurn(direction);
        if (!frame && !turn) {
          const stop = stops.find(stop => scrollY >= edge(stop, 1) - edgeTolerance &&
            scrollY <= readingEnd(stop) + edgeTolerance);
          if (stop?.section.id === "connection" && event.cancelable && readingEnd(stop) > edge(stop, 1) + edgeTolerance) {
            // Bound the movement before paint. Correcting a native fling in a scroll
            // listener lets the compositor show the overshoot for one frame.
            guideDrag = { min: edge(stop, 1), max: clampScroll(Infinity), y: finger.y, time: event.timeStamp, velocity: 0 };
            finger.mode = "held";
          } else {
            if (stop && stop !== stops.at(direction > 0 ? -1 : 0)) reading = { stop, direction };
            finger.mode = "native";
            return;
          }
        }
        if (!event.cancelable) { finger.mode = "native"; return; }
        finger.mode = "held";
        if (turn) finger.turn = turn;
      }
      event.preventDefault();
      if (guideDrag) {
        const delta = guideDrag.y - touch.clientY;
        guideDrag.velocity = Math.max(-3, Math.min(3, delta / Math.max(12, event.timeStamp - guideDrag.time)));
        guideDrag.y = touch.clientY;
        guideDrag.time = event.timeStamp;
        window.scrollTo({ top: Math.max(guideDrag.min, Math.min(guideDrag.max, scrollY + delta)), behavior: "instant" });
      }
      if (finger.turn) finger.distance = dy * finger.turn.direction;
    }, active);
    root.addEventListener("touchend", event => {
      const drag = guideDrag;
      guideDrag = undefined;
      if (drag && !reduced.matches && event.timeStamp - drag.time < 90 && Math.abs(drag.velocity) > .12) {
        const { min, max, velocity } = drag;
        const start = scrollY;
        const begin = performance.now();
        function coast(now: number) {
          const elapsed = Math.max(0, now - begin);
          const pos = start + velocity * 165 * (1 - Math.exp(-elapsed / 165));
          window.scrollTo({ top: Math.max(min, Math.min(max, pos)), behavior: "instant" });
          glide = pos > min && pos < max && elapsed < 700 ? requestAnimationFrame(coast) : 0;
        }
        glide = requestAnimationFrame(coast);
      }
      if (finger?.turn && finger.distance >= swipeIntent) turnPage(finger.turn);
      finger = undefined;
    }, passive);
    root.addEventListener("touchcancel", () => { finger = undefined; stopGuide(); }, passive);

    window.addEventListener("keydown", event => {
      if (dialogOpen()) return;
      if (event.key === " ") {
        const target = event.target;
        if (event.defaultPrevented || event.ctrlKey || event.altKey || event.metaKey || event.isComposing
          || (target instanceof Element && target.closest("button, input, textarea, select, summary"))
          || (target instanceof HTMLElement && target.isContentEditable)) return;
        event.preventDefault();
        return;
      }
      const direction = event.key === "PageDown" ? 1 : event.key === "PageUp" ? -1 : undefined;
      if (!direction) {
        if (["Home", "End", "Tab", "ArrowDown", "ArrowUp"].includes(event.key)) reset();
        return;
      }
      if (event.defaultPrevented || event.ctrlKey || event.altKey || event.metaKey || event.shiftKey || zoomed()
        || (event.target instanceof Element && event.target.closest("input, textarea, select, [contenteditable='true']"))) return;
      if (frame) {
        event.preventDefault();
        return;
      }
      const turn = nextTurn(direction);
      if (!turn) return;
      event.preventDefault();
      if (event.repeat) return;
      turn.to.section.focus({ preventScroll: true });
      turnPage(turn);
    }, active);
    for (const event of ["hashchange", "blur"]) window.addEventListener(event, reset, passive);
    let width = innerWidth;
    window.addEventListener("resize", () => {
      // Mobile browser bars resize the viewport during native momentum.
      if (innerWidth !== width || !(finger || reading)) reset();
      width = innerWidth;
    }, passive);
    window.addEventListener("focusin", event => {
      const target = event.target;
      if (!(target instanceof Element) || header.contains(target)) return;
      reset();
      // Reveal keyboard focus above the footer, but never move a pressed control before pointerup.
      if (target.matches(":active") || !footer || !target.closest(".landing-connection-inner") || getComputedStyle(footer).position !== "sticky") return;
      const footerTop = footer.getBoundingClientRect().top;
      const viewport = viewportHeight();
      const headerBottom = header.getBoundingClientRect().bottom;
      const { top, bottom } = target.getBoundingClientRect();
      if (footerTop >= viewport || top <= headerBottom || bottom <= footerTop) return;
      window.scrollBy({ top: Math.min(top - headerBottom, bottom - footerTop + 8), behavior: "instant" });
    }, passive);
    reduced.addEventListener("change", reset, passive);
    return () => {
      events.abort();
      reset();
    };
  }, [landing, signingIn, showPricing]);
}
