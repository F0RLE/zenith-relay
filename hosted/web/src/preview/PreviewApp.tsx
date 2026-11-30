import { useState } from "react";
import { HostedApp } from "../features/app/HostedApp";
import { PreviewPricing } from "../features/landing/PreviewPricing";
import { CustomerModelsFrame } from "../features/models/CustomerModelsFrame";
import { useSiteBrand } from "../components/SiteBrand";
import { previewSnapshot } from "./snapshot";
import { previewModelStatus, sampleStatusModels } from "./modelStatus";
import { PreviewNotice } from "./PreviewNotice";
import { PreviewSecurity } from "./PreviewSecurity";
import { previewOwnerReports } from "./ownerReports";
import { usePreviewCatalog } from "./usePreviewCatalog";

export function PreviewApp() {
  const { displayName } = useSiteBrand();
  const [demoNotice] = useState(() => new URLSearchParams(location.search).get("demoNotice") === "claude-price-drop");
  const catalogController = usePreviewCatalog({ rules: previewSnapshot.owner.modelRules ?? {}, modelDisplayOrder: previewSnapshot.owner.modelDisplayOrder ?? [] });
  const { rules, modelDisplayOrder } = catalogController.settings;
  const showExamples = location.pathname !== "/preview.html" && !catalogController.edited && !modelDisplayOrder.length && !Object.keys(rules).length;
  return <HostedApp snapshot={previewSnapshot} ownerReports={previewOwnerReports} catalogController={catalogController} statusPreview={previewModelStatus} securityPreview={<PreviewSecurity />}
    notificationsPreview={demoNotice ? languageOpen => <PreviewNotice languageOpen={languageOpen} /> : undefined}
    statusModels={showExamples ? sampleStatusModels : undefined} modelsPreview={showExamples
    ? <CustomerModelsFrame>{heading => <PreviewPricing name={displayName} heading={heading} cabinet />}</CustomerModelsFrame>
    : undefined} />;
}
