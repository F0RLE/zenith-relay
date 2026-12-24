import { useEffect, useState } from "react";
import { AppearanceControls } from "@/components/AppearanceControls";
import { SiteHomeLink } from "@/components/SiteBrand";
import type { useTheme } from "@/components/useTheme";
import { PublicAccessButton, type PublicAccessAction } from "../public/PublicCustomerAccess";

export function PublicHeader({ theme, toggleTheme, action, inert, context }: Pick<ReturnType<typeof useTheme>, "theme" | "toggleTheme"> & {
  action: PublicAccessAction | undefined; inert?: boolean; context?: string | undefined;
}) {
  const [open, setOpen] = useState(false);
  useEffect(() => { if (inert) setOpen(false); }, [inert]);
  return <header className="landing-header" inert={inert} aria-hidden={inert || undefined}><div className="landing-container landing-header-inner">
    <SiteHomeLink className="landing-brand" markClass="landing-mark" />
    {context && <span className="landing-header-context">{context}</span>}
    <div className="landing-header-actions">
      <AppearanceControls theme={theme} toggleTheme={toggleTheme} open={!inert && open} onOpenChange={setOpen} />
      <PublicAccessButton action={action} className="landing-dashboard" />
    </div>
  </div></header>;
}
