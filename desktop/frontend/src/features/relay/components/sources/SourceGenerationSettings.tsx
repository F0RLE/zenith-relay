import { useTranslation } from "react-i18next";
import { modelIdKey } from "@shared/models/modelCatalog";
import { SourceGenerationFields } from "@shared/sources/SourceGenerationFields";
import { sourceProtocolLabels, type GroupProtocols } from "@shared/sources/sourceProtocolBindings";
import type { ModelCatalogIdentity, SourceSummary, SourceWireApi } from "@/features/relay/api/types";
import { OptionMenu } from "../Ui";

type Props = {
  source: SourceSummary;
  catalog: Record<string, ModelCatalogIdentity> | undefined;
  choices: GroupProtocols;
  onChange: (group: string, protocol?: SourceWireApi) => void;
};

const GenerationPicker: Parameters<typeof SourceGenerationFields>[0]["Picker"] =
  props => <OptionMenu {...props} className="source-generation-picker" fitContent />;

export function SourceGenerationSettings({ source, catalog, choices, onChange }: Props) {
  const { t } = useTranslation();
  const pin = source.protocolConfig?.endpointHint;
  const routed = source.resolvedProtocolBindings && new Set(source.resolvedProtocolBindings.flatMap((binding) => binding.modelIds.map(modelIdKey)));
  const rejected = new Map<string, Set<SourceWireApi>>();
  const declared = new Map<string, Set<SourceWireApi>>();
  for (const row of source.protocolConfig?.capabilities ?? []) {
    if (row.origin === "generation_probe" || row.status === "unknown") continue;
    const index = row.status === "unsupported" ? rejected : row.origin === "service_profile" ? null : declared;
    if (!index) continue;
    const key = modelIdKey(row.modelId);
    const set = index.get(key) ?? new Set<SourceWireApi>();
    set.add(row.upstreamWireApi);
    index.set(key, set);
  }
  return <SourceGenerationFields models={source.models} groupOf={id => catalog?.[modelIdKey(id)]?.protocolGroup}
    saved={source.protocolConfig?.groupOverrides} choices={choices} Picker={GenerationPicker}
    {...(routed ? { automaticRoute: (id: string) => routed.has(modelIdKey(id)) } : {})}
    supported={(wire, model) => {
      if (pin && pin !== wire) return false;
      if (model === undefined) return true;
      const key = modelIdKey(model);
      return !rejected.get(key)?.has(wire) && (declared.get(key)?.has(wire) ?? true);
    }}
    labels={{
      group: t("sources.modelGroup"), protocol: t("sources.generationProtocol"), other: t("modelGroups.other"),
      auto: t("sources.generationAuto"), empty: t("sources.noModels"), emptyHint: t("sources.generationEmpty"),
      hint: pin ? t("sources.generationPinned", { protocol: sourceProtocolLabels[pin] }) : t("sources.generationHint"),
      forGroup: group => t("sources.generationFor", { group }), count: count => t("sources.groupModelsCount", { count }),
      excluded: count => t("sources.generationExcluded", { count }), noRoute: t("sources.generationNoRoute"),
    }}
    onChange={onChange} />;
}
