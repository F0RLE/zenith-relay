import { useLayoutEffect, useRef } from "react";
import { placeHostedAdmin, type HostedAdminBounds } from "../api/hostedDevice";

let layoutRevision = 0;

export function HostedAdminPane({ id, inline, hidden, onError }: {
  id: string; inline?: boolean; hidden: boolean; onError: () => void;
}) {
  const pane = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const element = pane.current;
    if (!element || hidden) return;
    let attached = true;
    let frame = 0;
    let previous: HostedAdminBounds | null = null;
    const layout = () => {
      const rect = element.getBoundingClientRect();
      const top = element.closest(".relay-content")?.getBoundingClientRect().top ?? 0;
      const y = Math.max(top, rect.top);
      const height = Math.min(rect.bottom, window.innerHeight) - y;
      const bounds = height > 1 && rect.width > 1 ? { x: rect.left, y, width: rect.width, height } : null;
      if (bounds?.x === previous?.x && bounds?.y === previous?.y
        && bounds?.width === previous?.width && bounds?.height === previous?.height) return;
      previous = bounds;
      void placeHostedAdmin(id, ++layoutRevision, bounds).catch(() => { if (attached) onError(); });
    };
    function scheduleLayout() {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(layout);
    }
    const observer = new ResizeObserver(scheduleLayout);
    observer.observe(element);
    window.addEventListener("resize", scheduleLayout);
    window.addEventListener("scroll", scheduleLayout, true);
    layout();
    return () => {
      attached = false;
      observer.disconnect();
      cancelAnimationFrame(frame);
      window.removeEventListener("resize", scheduleLayout);
      window.removeEventListener("scroll", scheduleLayout, true);
      if (previous) {
        // Hide after the replacement DOM commits. A new placement can supersede this one.
        const revision = ++layoutRevision;
        queueMicrotask(() => {
          if (layoutRevision === revision) void placeHostedAdmin(id, revision, null).catch(() => undefined);
        });
      }
    };
  }, [id, hidden, onError]);
  return <div ref={pane} className={`hosted-admin-pane${inline ? " hosted-admin-code" : ""}`} />;
}
