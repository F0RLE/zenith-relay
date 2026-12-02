import { useEffect, useState, type ReactNode } from "react";
import { quotaLimitPresentation } from "../../../../../shared/frontend/quotaFormatting";
import { createQuotaLimitEditor, quotaLimitThumb } from "../../../../../shared/frontend/quotaLimitEditor";
import { useLocale } from "../../i18n/LocaleProvider";
import type { PreviewQuotaControl } from "./previewQuotaLimits";

export function OwnerQuotaLimit({ control, label, time, track, save }: {
  control: PreviewQuotaControl; label: string; time: string; track: ReactNode; save: (limit: number) => void;
}) {
  const { t, locale } = useLocale();
  const [draft, setDraft] = useState<number | null>(null);
  const [editor] = useState(() => createQuotaLimitEditor(setDraft));
  useEffect(() => editor.dispose, [editor]);
  const value = draft ?? control.limit;
  const { limited, reached, percent } = quotaLimitPresentation(value, control.remaining, locale);
  const description = limited ? t(reached ? "accountQuota.reached" : "accountQuota.cap", { percent }) : t("accountQuota.noLimit", { percent });
  const reset = t("accountQuota.reset", { time });

  return <div className="owner-quota-adjustment quota-limit-control" data-editing={draft != null || undefined}>
    <small className="quota-limit-caption" aria-hidden="true" data-limited={limited || undefined} data-has-reset
      data-relay-tooltip={limited ? `${description} · ${reset}` : undefined}>
      <span className="quota-reset-label">{time}</span>
      <span className="quota-cap-label" data-reached={reached || undefined}>{t("accountQuota.cap", { percent })}</span>
    </small>
    <div className="owner-quota-hit">
      {track}
      <input type="range" className="owner-quota-range" value={quotaLimitThumb(value)}
        aria-label={t("accountQuota.label", { window: label })} aria-valuetext={description} aria-description={reset}
        {...editor.rangeProps({ limit: control.limit, save })} />
    </div>
  </div>;
}
