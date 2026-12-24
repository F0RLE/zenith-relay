import type { ReactNode } from "react";
import { quotaLimitPresentation } from "./quotaFormatting";
import { QuotaLimitCaption } from "./QuotaLimitCaption";
import { useQuotaLimitEditor } from "./useQuotaLimitEditor";

export type QuotaLimitPresentation = {
  caption: ReactNode;
  description: string;
  editing: boolean;
  editable: boolean;
  input: ReactNode;
  blocked: boolean;
  commit: (next: number) => Promise<void>;
};

export function QuotaLimitSlider({ control, scale = "spent", stalePolicy, remaining, locale, label, reset, inputClass, format, children }: {
  control: Parameters<typeof useQuotaLimitEditor>[0] & { fresh: boolean };
  scale?: "spent" | "remaining";
  stalePolicy: "adjust-existing" | "remove-only";
  remaining: number | null;
  locale: string;
  label: string;
  inputClass: string;
  reset: { label: string; description: string; available: boolean };
  format: (state: "off" | "reached" | "cap" | "awaiting", percent: string) => string;
  children: (presentation: QuotaLimitPresentation) => ReactNode;
}) {
  const { editing, value, rangeProps, blocked, commit } = useQuotaLimitEditor(control);
  const editable = control.fresh || stalePolicy === "adjust-existing";
  const { limited, reached, percent } = quotaLimitPresentation(value, control.fresh ? remaining : null, locale, scale);
  const description = format(!limited ? "off" : reached ? "reached" : control.fresh ? "cap" : "awaiting", percent);
  return children({
    editing, editable, blocked, commit, description,
    caption: <QuotaLimitCaption resetLabel={reset.label} resetDescription={reset.description} hasReset={reset.available}
      capLabel={format("cap", percent)} description={description} limited={limited} reached={reached} />,
    input: editable && <input className={inputClass} aria-label={label} aria-valuetext={description}
      aria-description={reset.description} {...rangeProps} />,
  });
}
