import { createContext, useContext, useEffect, useLayoutEffect, useState, type ReactNode } from "react";
import { useLocale } from "../i18n/LocaleProvider";

export const TrackWorkspaceLoad = createContext<(() => () => void) | null>(null);

export function useWorkspaceLoad(pending: boolean) {
  const track = useContext(TrackWorkspaceLoad);
  useLayoutEffect(() => pending ? track?.() : undefined, [pending, track]);
}

export function WorkspacePending({ as: Status = "span", className, label, children, blocksNavigation = true }: {
  as?: "span" | "p" | "small" | "div"; className?: string; label?: string; children?: ReactNode; blocksNavigation?: boolean;
}) {
  const { t } = useLocale();
  const [slow, setSlow] = useState(false);
  useWorkspaceLoad(blocksNavigation);
  useEffect(() => {
    const timer = window.setTimeout(() => setSlow(true), 350);
    return () => window.clearTimeout(timer);
  }, []);
  return slow ? <Status className={className} role="status">{children ?? label ?? t("common.loading")}</Status> : null;
}

export function WorkspaceRowsPending() {
  return <div className="table-shell workspace-loading-rows" aria-hidden="true">
    {[0, 1, 2].map(row => <div key={row}><i className="workspace-load-mark" /><i className="workspace-load-mark" />
      <i className="workspace-load-mark" /></div>)}
  </div>;
}
