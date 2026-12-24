import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { observeOverlayPosition } from "./observeOverlayPosition";
import "../styles/shell/sidebar-setup.css";

type Step = {
  label: string;
  action?: { select: () => void } | { href: string; newTabLabel: string } | undefined;
  hint?: { verb: string; icon: ReactNode; destination: string } | undefined;
};

type GuideProps = {
  title: string;
  progress: string;
  step: 1 | 2 | 3;
  steps: readonly [Step, Step, Step];
  ready: boolean;
  autoClose?: boolean;
  welcome: boolean;
  request: number;
  icon: ReactNode;
  check: ReactNode;
  currentIcon?: ReactNode;
  finishDetail?: ReactNode;
  extra?: ReactNode;
  placePanel?: (panel: HTMLElement, anchor: DOMRect, side: "right" | "left") => void;
  closeButton: (hide: () => void) => ReactNode;
  onHide?: () => void;
  onDismiss: () => void;
};

const allowMotion = () => window.matchMedia("(prefers-reduced-motion: no-preference)").matches;

export function SetupGuide({ request, onHide, onDismiss, welcome, title, progress, step, steps, ready,
  autoClose = true, icon, check, currentIcon, closeButton, finishDetail, extra, placePanel }: GuideProps) {
  const [intro, setIntro] = useState(() => welcome && allowMotion());
  const [open, setOpen] = useState(false);
  const [closingRequest, setClosingRequest] = useState<number>();
  const closing = closingRequest === request;
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLElement>(null);
  const focusCurrent = () => (root.current?.querySelector<HTMLElement>("[aria-current] :is(button,a)") ??
    root.current?.querySelector<HTMLElement>(".setup-panel :is(button,a).setup-step") ??
    root.current?.querySelector<HTMLButtonElement>(".setup-panel header button"))?.focus();

  useEffect(() => {
    if (closing || !ready || !autoClose) return;
    const timer = window.setTimeout(() => setClosingRequest(request), 3000);
    return () => window.clearTimeout(timer);
  }, [ready, request, closing, autoClose]);

  useLayoutEffect(() => {
    if (!closing) return;
    // Only the fold runs on the root. Reduced motion leaves nothing to wait for.
    const fold = root.current?.getAnimations?.()[0];
    if (!fold) return onDismiss();
    fold.onfinish = fold.oncancel = onDismiss;
    return () => { fold.onfinish = fold.oncancel = null; };
  }, [closing, onDismiss]);

  useLayoutEffect(() => {
    if (!request) return;
    setIntro(allowMotion());
    if (trigger.current?.offsetWidth) setOpen(true);
    else if (root.current?.offsetWidth) focusCurrent();
    else {
      // A closed phone drawer becomes visible in the same layout pass.
      const frame = requestAnimationFrame(focusCurrent);
      return () => cancelAnimationFrame(frame);
    }
    return undefined;
  }, [request]);

  useLayoutEffect(() => {
    const button = trigger.current, box = panel.current;
    if (!open || !button || !box || !placePanel) return;
    const sidebar = button.closest("aside") ?? button;
    const place = () => {
      const row = button.getBoundingClientRect();
      if (!row.width || row.bottom <= 0 || row.top >= innerHeight) { setOpen(false); return; }
      // Clear the edge of the rail, but point at the center of the button.
      const rail = sidebar.getBoundingClientRect();
      placePanel(box, new DOMRect(rail.left, row.top, rail.width, row.height),
        getComputedStyle(button).direction === "rtl" ? "left" : "right");
    };
    button.scrollIntoView({ block: "nearest" });
    place();
    return observeOverlayPosition(place, button, box, sidebar);
  }, [open, placePanel]);

  useEffect(() => {
    if (!open) return;
    focusCurrent();
    const outside = (event: Event) => {
      const target = event.target as Node;
      if (root.current?.contains(target)) return;
      // An open menu in the guide may render its options in a portal.
      const popup = panel.current?.querySelector('[aria-expanded="true"]')?.getAttribute("aria-controls");
      if (!popup || !document.getElementById(popup)?.contains(target)) setOpen(false);
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      event.preventDefault();
      setOpen(false);
      trigger.current?.focus();
    };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("focusin", outside);
    document.addEventListener("keydown", escape);
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("focusin", outside);
      document.removeEventListener("keydown", escape);
    };
  }, [open]);

  const hide = () => {
    onHide?.();
    root.current?.closest("aside")?.querySelector<HTMLElement>('[aria-current="page"]')?.focus();
    setClosingRequest(request);
  };
  const content = (
    <>
      <header>
        <h2 id="setup-title">{title}</h2>
        {closeButton(hide)}
      </header>
      <ol onAnimationEnd={event => {
        if (event.animationName === "setup-arrive" && event.target === event.currentTarget.lastElementChild) setIntro(false);
      }}>
        {steps.map(({ label, action, hint }, index) => {
          const current = step === index + 1;
          const done = step > index + 1 || ready;
          const text = <><span className="setup-label">{label}{current && ready && finishDetail}</span>
            {current && !ready && currentIcon}
            {hint && <span className="setup-hint">
              <strong aria-hidden>{hint.verb}</strong>{hint.icon}
              <span id="setup-destination">{hint.destination}</span>
            </span>}</>;
          return <li key={index} aria-current={current ? "step" : undefined} data-done={done}>
            <span className="setup-index" aria-hidden><span>{index + 1}</span>{check}</span>
            {!action ? <div className="setup-step">{text}</div> :
              "href" in action ? <a className="setup-step" href={action.href} target="_blank" rel="noopener noreferrer"
                aria-label={action.newTabLabel} onClick={() => setOpen(false)}>{text}</a> :
                <button type="button" className="setup-step" aria-label={label} aria-describedby={hint ? "setup-destination" : undefined}
                  onClick={() => { setOpen(false); action.select(); }}>{text}</button>}
          </li>;
        })}
      </ol>
      {extra}
    </>
  );
  return <div className="sidebar-setup" ref={root} data-open={open} inert={closing}>
    <button className="setup-trigger" type="button" ref={trigger} aria-expanded={open} aria-controls="setup-panel"
      aria-label={progress} data-relay-tooltip={!open ? progress : undefined} onClick={() => setOpen(!open)}>
      {icon}<span aria-hidden>{ready ? check : step}</span>
    </button>
    <section id="setup-panel" ref={panel} className={open && placePanel ? "setup-panel relay-popover-arrow" : "setup-panel"}
      aria-labelledby="setup-title" data-intro={intro && !ready && !closing}>
      {placePanel ? <div className="setup-content">{content}</div> : content}
    </section>
    <span role="status" className="sr-only">{progress}</span>
  </div>;
}
