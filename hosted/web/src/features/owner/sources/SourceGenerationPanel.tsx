import type { ComponentProps } from "react";
import { SourceGenerationFields } from "@shared/sources/SourceGenerationFields";
import { OptionMenu } from "@/components/OptionMenu";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";

const GenerationPicker: Parameters<typeof SourceGenerationFields>[0]["Picker"] =
  ({ hint, ...props }) => <OptionMenu {...props} className="source-generation-picker"
    listClassName="source-generation-options" maxHeight={360} tooltip={hint} />;

type Props = Pick<ComponentProps<typeof SourceGenerationFields>,
  "models" | "groupOf" | "saved" | "choices" | "supported" | "verified" | "onChange" | "disabled"> & { empty: MessageKey; hosted?: boolean };

export function SourceGenerationPanel({ empty, hosted, ...fields }: Props) {
  const { t, locale } = useLocale();
  return <SourceGenerationFields {...fields} Picker={GenerationPicker}
    optionDetail={hosted ? (wire, models, selectable) => {
      if (!selectable) return t("source.generationUnavailable");
      if (fields.verified && !models.some(model => fields.verified?.(wire, model))) return t("source.generationUnverified");
    } : undefined}
    labels={{
      group: t("source.generationGroup"), protocol: t("source.generationProtocol"), other: t("modelCatalog.otherCompany"),
      auto: t("source.generationAuto"), empty: t(empty), hint: t("source.generationHint"),
      forGroup: group => t("source.generationFor", { group }),
      count: count => t("source.generationCount", { count: count.toLocaleString(locale) }),
      excluded: count => t("source.generationExcluded", { count: count.toLocaleString(locale) }),
    }} />;
}
