import { useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { quotaLimitPresentation } from "../../../../../../../shared/frontend/quotaFormatting";
import { createQuotaLimitEditor, quotaLimitThumb } from "../../../../../../../shared/frontend/quotaLimitEditor";
import { QuotaEditOrder } from "../../hooks/useQuotaEditOrder";

export type QuotaLimitPresentation = {
  caption: string;
  description: string;
  limited: boolean;
  reached: boolean;
  editing: boolean;
  input: ReactNode;
};

export function QuotaLimitSlider({ basisPoints, fresh, remaining, label, resetDescription, save, children }: {
  basisPoints: number;
  fresh: boolean;
  remaining: number | null;
  label: string;
  resetDescription: string;
  save: (value: number) => Promise<boolean>;
  children: (presentation: QuotaLimitPresentation) => ReactNode;
}) {
  const { t, i18n } = useTranslation();
  const holdOrder = useContext(QuotaEditOrder);
  const pending = useRef(false);
  const [draft, setDraft] = useState<number | null>(null);
  const [editor] = useState(() => createQuotaLimitEditor(setDraft));
  const [saving, setSaving] = useState<number | null>(null);
  useEffect(() => editor.dispose, [editor]);
  const editing = draft !== null || saving !== null;
  const value = draft ?? saving ?? basisPoints;
  const { limited, reached, percent } = quotaLimitPresentation(value, fresh ? remaining : null, i18n.resolvedLanguage ?? i18n.language);
  const caption = t("quota.cap", { percent });
  const description = !limited ? t("quota.capOff", { percent })
    : t(reached ? "quota.capReached" : fresh ? "quota.cap" : "quota.capAwaiting", { percent });

  function commit(next: number) {
    pending.current = true;
    setSaving(next);
    void save(next).finally(() => {
      pending.current = false;
      setSaving(null);
    });
  }

  return children({
    caption,
    description,
    limited,
    reached,
    editing,
    input: <input className="quota-limit-input" type="range" value={quotaLimitThumb(value)}
      aria-label={t("quota.capLabel", { window: label })} aria-valuetext={description} aria-description={resetDescription}
      aria-disabled={saving !== null || undefined}
      {...editor.rangeProps({ limit: basisPoints, save: commit, isSaving: () => pending.current, holdOrder })} />,
  });
}
