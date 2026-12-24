export type SignInSlotBounds = { x: number; y: number; width: number; height: number };

// Both Windows sign-in surfaces place a native child over a renderer slot.
export function observeSignInSlot(element: HTMLElement, hasOverlay: () => boolean, update: (bounds: SignInSlotBounds | null) => void) {
  let frame = 0;
  let previous: string | undefined;
  const hidden = () => document.hidden || hasOverlay();
  let covered = hidden();
  const place = () => {
    const bounds = covered ? null : measure(element);
    const geometry = JSON.stringify(bounds);
    if (geometry === previous) return;
    previous = geometry;
    update(bounds);
  };
  const schedule = () => {
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(place);
  };
  const visibilityChanged = () => {
    const next = hidden();
    if (covered !== next) {
      covered = next;
      place();
    }
  };
  const sizes = new ResizeObserver(schedule);
  sizes.observe(element);
  sizes.observe(document.documentElement);
  const overlays = new MutationObserver(visibilityChanged);
  overlays.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["open"] });
  let scale = matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`);
  const scaleChanged = () => {
    scale.removeEventListener("change", scaleChanged);
    scale = matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`);
    scale.addEventListener("change", scaleChanged);
    schedule();
  };
  scale.addEventListener("change", scaleChanged);
  document.addEventListener("visibilitychange", visibilityChanged);
  window.addEventListener("resize", schedule);
  window.addEventListener("scroll", schedule, true);
  // A modal may call showModal() in its own effect after this slot mounts.
  schedule();
  return () => {
    sizes.disconnect();
    overlays.disconnect();
    scale.removeEventListener("change", scaleChanged);
    document.removeEventListener("visibilitychange", visibilityChanged);
    window.removeEventListener("resize", schedule);
    window.removeEventListener("scroll", schedule, true);
    cancelAnimationFrame(frame);
  };
}

function measure(element: HTMLElement): SignInSlotBounds | null {
  const { left, top, right, bottom } = element.getBoundingClientRect();
  const ratio = window.devicePixelRatio;
  const x = Math.ceil(Math.max(0, left) * ratio);
  const y = Math.ceil(Math.max(0, top) * ratio);
  const width = Math.floor(Math.min(window.innerWidth, right) * ratio) - x;
  const height = Math.floor(Math.min(window.innerHeight, bottom) * ratio) - y;
  return width > 0 && height > 0 ? { x, y, width, height } : null;
}
