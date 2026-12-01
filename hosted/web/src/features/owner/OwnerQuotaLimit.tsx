import { useEffect, useState, type ReactNode } from "react";
import { quotaLimitPresentation } from "../../../../../shared/frontend/quotaFormatting";
import { createQuotaLimitEditor } from "../../../../../shared/frontend/quotaLimitEditor";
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

  return <div className="owner-quota-adjustment" data-limited={limited || undefined} data-dragging={draft != null || undefined}>
    <div className="owner-quota-caption">
      <small className="owner-quota-time">{time}</small>
      <small className="owner-quota-cap" data-reached={reached || undefined}>{t("accountQuota.cap", { percent })}</small>
    </div>
    <div className="owner-quota-hit">
      {track}
      <input type="range" className="owner-quota-range" value={value}
        aria-label={t("accountQuota.label", { window: label })} aria-valuetext={description}
        {...editor.rangeProps(control.limit, save)} />
    </div>
  </div>;
}
