import { useEffect, useEffectEvent, useRef, useState, useSyncExternalStore, type ComponentProps } from "react";

const intervalMs = 8_000;
const motionQuery = "(prefers-reduced-motion: reduce)";
const reducedMotion = () => matchMedia(motionQuery).matches;
const supportsHover = () => matchMedia("(any-hover: hover)").matches;

function subscribeMotion(notify: () => void) {
  const media = matchMedia(motionQuery);
  media.addEventListener("change", notify);
  return () => media.removeEventListener("change", notify);
}

export function useProviderRotation(enabled: boolean, selection: string, advance: () => void) {
  const panel = useRef<HTMLDivElement>(null);
  const controls = useRef<HTMLDivElement>(null);
  const [visible, setVisible] = useState(false);
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const [touching, setTouching] = useState(false);
  const reduced = useSyncExternalStore(subscribeMotion, reducedMotion);
  const canAnimate = enabled && !reduced;
  const playing = canAnimate && visible && !hovered && !focused && !touching;
  const onAdvance = useEffectEvent(advance);

  useEffect(() => {
    const area = panel.current;
    const toolbar = controls.current;
    if (!canAnimate || !toolbar || !area) return;
    setFocused(area.matches(":focus-within"));
    setHovered(supportsHover() && area.matches(":hover"));
    let inView = false;
    const sync = () => setVisible(inView && !document.hidden);
    const headerHeight = parseFloat(getComputedStyle(document.documentElement).scrollPaddingTop) || 0;
    const observer = new IntersectionObserver(([entry]) => {
      inView = (entry?.intersectionRatio ?? 0) >= .95;
      sync();
    }, { threshold: .95, rootMargin: `-${headerHeight}px 0px 0px` });
    observer.observe(toolbar);
    document.addEventListener("visibilitychange", sync);
    return () => {
      observer.disconnect();
      document.removeEventListener("visibilitychange", sync);
    };
  }, [canAnimate]);

  useEffect(() => {
    if (!playing) return;
    const timer = window.setTimeout(() => {
      if (document.hidden || reducedMotion()) return;
      const area = panel.current;
      if (area?.matches(":focus-within")) setFocused(true);
      else if (supportsHover() && area?.matches(":hover")) setHovered(true);
      else onAdvance();
    }, intervalMs);
    return () => window.clearTimeout(timer);
  }, [playing, selection]);

  const interaction: ComponentProps<"div"> = {
    onPointerEnter: event => { if (event.pointerType !== "touch") setHovered(true); },
    onPointerLeave: event => { if (event.pointerType !== "touch") setHovered(false); },
    onPointerDown: event => { if (event.pointerType === "touch") setTouching(true); },
    onPointerUp: event => { if (event.pointerType === "touch") setTouching(false); },
    onPointerCancel: event => { if (event.pointerType === "touch") setTouching(false); },
    onFocus: () => setFocused(true),
    onBlur: event => { if (!event.currentTarget.contains(event.relatedTarget)) setFocused(false); },
  };
  return { panel, controls, interaction, playing, canAnimate };
}
