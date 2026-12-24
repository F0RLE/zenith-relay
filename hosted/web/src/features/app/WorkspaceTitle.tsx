import { createContext, useContext } from "react";

export const SidebarPageLabel = createContext<string | undefined>(undefined);

export function WorkspaceTitle({ children, className, id }: {
  children: string;
  className?: string;
  id?: string;
}) {
  const sidebarLabel = useContext(SidebarPageLabel);
  return <h1 id={id} className={className} data-title-in-sidebar={sidebarLabel === children || undefined}>{children}</h1>;
}
