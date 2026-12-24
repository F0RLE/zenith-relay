import type { HTMLAttributes, ReactNode } from "react";

type Props = HTMLAttributes<HTMLElement> & {
  heading: ReactNode;
  footerClass: string;
  actionsClass?: string;
  kind?: "account" | "source";
  actions: ReactNode;
};

/** Same reading and tab order for saved connections and pool members. */
export function ConnectionCardFrame({ heading, children, footerClass, actionsClass, kind, actions, ...article }: Props) {
  const strip = "relay-card-action-strip";
  return <article {...article}>
    {heading}
    {children}
    {actions && <footer className={actionsClass ? footerClass : `${footerClass} ${strip}`} data-kind={kind}>
      {actionsClass ? <div className={`${actionsClass} ${strip}`}>{actions}</div> : actions}
    </footer>}
  </article>;
}
