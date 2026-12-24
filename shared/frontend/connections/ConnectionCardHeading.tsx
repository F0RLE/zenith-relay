import type { ReactNode } from "react";
import "./connection-card-heading.css";

export function ConnectionCardHeading({ icon, title, details, actions, classes }: {
  icon: ReactNode; title: ReactNode; details: ReactNode; actions: ReactNode;
  classes: { header: string; identity: string; actions?: string };
}) {
  return <header className={`connection-card-heading ${classes.header}`}>
    {icon}
    <div className={`connection-card-identity ${classes.identity}`}>{title}{details}</div>
    <div className={classes.actions ? `connection-card-controls ${classes.actions}` : "connection-card-controls"}>{actions}</div>
  </header>;
}
