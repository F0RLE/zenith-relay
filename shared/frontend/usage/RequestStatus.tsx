import type { ComponentProps } from "react";
import { FailureNotice } from "../ui/FailureNotice";

const glyphs = {
  completed: <path d="m4 10 4 4 8-8" strokeWidth="2" />,
  running: <>
    <path d="M3 10a7 7 0 0 1 7-7" opacity=".27" />
    <path d="M10 3a7 7 0 1 1-7 7M10 6v4l3 2" />
  </>,
  warning: <>
    <path fill="currentColor" strokeWidth="4" d="M10 5 16.5 16h-13Z" />
    <path stroke="var(--relay-surface)" strokeWidth="2" d="M10 7v4m0 3v.1" />
  </>,
  failed: <>
    <path fill="currentColor" d="M7 2h6l5 5v6l-5 5H7l-5-5V7Z" />
    <path stroke="var(--relay-surface)" strokeWidth="2" d="M7 7l6 6m0-6-6 6" />
  </>,
};

export type RequestTone = keyof typeof glyphs;

export function RequestStatusGlyph({ tone }: { tone: RequestTone }) {
  return <svg className="relay-icon request-status-glyph" data-icon={`request-${tone}`}
    aria-hidden="true" focusable="false" viewBox="0 0 20 20"
    fill="none" stroke="currentColor" strokeLinecap="round" strokeLinejoin="round">
    {glyphs[tone]}
  </svg>;
}

export function RequestFailureNotice(props: Omit<ComponentProps<typeof FailureNotice>, "icon">) {
  return <FailureNotice {...props} icon={<RequestStatusGlyph tone={props.warning ? "warning" : "failed"} />} />;
}
