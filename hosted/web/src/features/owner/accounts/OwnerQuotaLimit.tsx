import type { ReactNode } from "react";
import { fullQuotaBasisPoints } from "@shared/quota/quota";
import { QuotaLimitSlider } from "@shared/quota/QuotaLimitSlider";
import type { VisibleQuotaLimit } from "@shared/quota/quotaLimitControls";
import { useLocale } from "@/i18n/LocaleProvider";

export type OwnerQuotaControl = VisibleQuotaLimit & {
  disabled?: boolean;
  sourceKey?: string;
  save: (limit: number) => Promise<boolean> | void;
};

export function OwnerQuotaLimit({ control, label, time, track, remaining }: {
  control: OwnerQuotaControl; label: string; time: string; track: ReactNode; remaining: number | null;
}) {
  const { t, locale } = useLocale();
  return <QuotaLimitSlider control={control} stalePolicy="remove-only" remaining={remaining} locale={locale} inputClass="owner-quota-range"
    label={t("accountQuota.label", { window: label })}
    reset={{ label: time, description: t("accountQuota.reset", { time }), available: true }}
    format={(state, percent) => t(({ off: "accountQuota.noLimit", reached: "accountQuota.reached", cap: "accountQuota.cap",
      awaiting: "accountQuota.cap" } as const)[state], { percent })}>
    {({ caption, description, blocked, commit, editing, editable, input }) => editable
      ? <div className="owner-quota-adjustment quota-limit-control" data-editing={editing || undefined}>
        {caption}
        <div className="owner-quota-hit">{track}{input}</div>
      </div>
      : <>
        <small>{description}</small>
        <div className="owner-quota-hit">{track}</div>
        <button type="button" className="text-button owner-quota-reset"
          aria-label={t("accountQuota.removeWindow", { window: label })} disabled={blocked}
          onClick={() => void commit(fullQuotaBasisPoints)}>{t("accountQuota.remove")}</button>
      </>}
  </QuotaLimitSlider>;
}
