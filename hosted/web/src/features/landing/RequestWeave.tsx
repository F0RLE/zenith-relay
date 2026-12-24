import { useEffect, useRef, useState, type CSSProperties } from "react";
import { observeLandingActivity, type LandingActivity } from "@/api/public/landingActivity";

const THREADS = 22;
const CROSSING_Y = 165;
const bands = [
  { start: 48, end: 260, color: "mint", lanes: [3, 18, 10] },
  { start: 256, end: 38, color: "cream", lanes: [19, 11, 3] },
  { start: 162, end: 168, color: "sage", lanes: [10, 3, 18] },
] as const;
const strokesPerBand = { idle: 0, low: 1, medium: 2, high: 3 } satisfies Record<LandingActivity, number>;

function strand(band: typeof bands[number], index: number) {
  const offset = (index - (THREADS - 1) / 2) * 4;
  const crossing = CROSSING_Y + offset;
  const slope = Math.round((band.end - band.start) / 4);
  return `M-40 ${band.start + offset} C200 ${band.start + offset} 448 ${crossing - slope} 600 ${crossing} S1000 ${band.end + offset} 1240 ${band.end + offset}`;
}

export function RequestWeave({ description, brandLabel, inputLabel, outputLabel, liveActivity }: {
  description: string; brandLabel: string; inputLabel: string; outputLabel: string; liveActivity: boolean;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const art = useRef<SVGSVGElement>(null);
  const [level, setLevel] = useState<LandingActivity>("idle");
  useEffect(() => {
    const element = ref.current;
    const artwork = art.current;
    if (!element || !artwork) return;
    const media = matchMedia("(prefers-reduced-motion: reduce)");
    let visible = false;
    let stopActivity: (() => void) | undefined;
    const sync = () => {
      const running = !media.matches && visible && !document.hidden;
      element.dataset.motion = running ? "running" : "paused";
      if (running && liveActivity) {
        stopActivity ??= observeLandingActivity(setLevel);
      } else if (stopActivity) {
        stopActivity();
        stopActivity = undefined;
        setLevel("idle");
      }
    };
    const observer = new IntersectionObserver(([entry]) => { visible = Boolean(entry?.isIntersecting); sync(); });
    observer.observe(artwork);
    media.addEventListener("change", sync);
    document.addEventListener("visibilitychange", sync);
    return () => {
      stopActivity?.();
      observer.disconnect();
      media.removeEventListener("change", sync);
      document.removeEventListener("visibilitychange", sync);
    };
  }, [liveActivity]);

  return <div className="request-weave" ref={ref} role="img" aria-label={description} data-motion="paused">
    {/* Keep the full vertical strand envelope; only horizontal edge cropping is intentional. */}
    <svg ref={art} className="request-weave-art" viewBox="0 -20 1200 360" preserveAspectRatio="none" aria-hidden="true">
      {bands.map((band, index) => <g key={band.color} className={`weave-band weave-${band.color}`}>
        {Array.from({ length: THREADS }, (_, thread) => <path className="weave-thread" key={thread} d={strand(band, thread)} />)}
        {band.lanes.map((thread, slot) => {
          const offset = -100 * (slot + (index + .5) / bands.length) / band.lanes.length;
          return <path key={`request-${thread}`} className="weave-request" d={strand(band, thread)} pathLength="100"
            data-active={!liveActivity || slot < strokesPerBand[level]}
            style={{ "--weave-start": `${offset}px`, "--weave-end": `${offset - 100}px` } as CSSProperties} />;
        })}
      </g>)}
    </svg>
    <div className="weave-labels" aria-hidden="true"><span>{inputLabel}</span><strong dir="auto">{brandLabel}</strong><span>{outputLabel}</span></div>
  </div>;
}
