import type { ReactNode } from "react";
import type { TFunction } from "i18next";
import type { OAuthClientKind } from "@/features/relay/api/types";
import { accountErrorTranslationKey } from "@/features/relay/accountStatus";
import { accountPlanOption } from "@shared/accounts/accountPlans";
import { accountSignInMethods } from "@shared/accounts/sign-in/accountSignInMethods";

export { Tabs } from "@shared/ui/Tabs";

export function accountErrorLabel(code: string, t: TFunction) {
  const category = code.trim().toLowerCase();
  // A background model refresh has its own account guidance, not a failed generation.
  if (category.startsWith("models_")) return t(accountErrorTranslationKey(category));
  return t(`usage.errorCategories.${category}`, {
    defaultValue: t(accountErrorTranslationKey(code)),
  });
}

export function AccountPlanBadge({ planType, unknown, hint, stale }: { planType: string | null; unknown: string; hint?: string | undefined; stale?: boolean | undefined }) {
  const plan = accountPlanOption(planType, unknown);
  return <span className="account-plan-badge" data-plan={plan.id} data-relay-tooltip={hint} data-stale={hint ? stale : undefined}
    role={hint ? "note" : undefined} tabIndex={hint ? 0 : undefined} aria-label={hint ? `${plan.label}. ${hint}` : undefined}>
    {plan.label}
  </span>;
}

export function AccountBadges({ planType, oauthClientKind, unknown, routeControl, planHint, planStale }: {
  planType: string | null;
  oauthClientKind?: OAuthClientKind | undefined;
  unknown: string;
  routeControl?: ReactNode;
  planHint?: string | undefined;
  planStale?: boolean | undefined;
}) {
  const client = oauthClientKind ? accountSignInMethods[oauthClientKind] : unknown;
  return <div className="account-badges">
    {(planType || oauthClientKind !== "siwc") && <AccountPlanBadge planType={planType} unknown={unknown} hint={planHint} stale={planStale} />}
    {routeControl ?? <span className="account-client-badge">{client}</span>}
  </div>;
}

export function PageHeader({ title, actions, controls, workspace = false }: {
  title: string;
  actions?: ReactNode;
  controls?: ReactNode;
  workspace?: boolean;
}) {
  return (
    <header className={`relay-page-header${controls || workspace ? " relay-workspace-header" : ""}`}>
      <h1 className="relay-page-title">{title}</h1>
      {controls ? <div className="relay-page-controls">{controls}</div> : null}
      {actions ? <div className="relay-page-actions">{actions}</div> : null}
    </header>
  );
}
