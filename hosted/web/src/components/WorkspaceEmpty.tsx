import type { ReactNode } from "react";
import type { IconComponent } from "./Icons";
import "./workspace-empty.css";

export function WorkspaceEmpty({ icon: Icon, title, description, action, compact, heading }: {
  icon: IconComponent;
  title: string;
  description?: string | undefined;
  action?: ReactNode;
  compact?: boolean;
  heading?: boolean;
}) {
  const Title = heading ? "h2" : "p";
  return <div className="workspace-empty" data-compact={compact || undefined}>
    <div className="workspace-empty-copy" role="status">
      <Icon aria-hidden="true" />
      <Title className="workspace-empty-title">{title}</Title>
      {description && <p className="workspace-empty-description">{description}</p>}
    </div>
    {action}
  </div>;
}
