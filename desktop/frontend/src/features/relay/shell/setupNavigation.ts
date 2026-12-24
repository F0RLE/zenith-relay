import { useLayoutEffect, useRef } from "react";

export type SetupTarget = {
  action: "connection" | "pool-add" | "pool-connect" | "models" | "review" | "review-source";
};

/** Select the right tab first, then highlight its existing control once. Never invoke it. */
export function useSetupTarget(target: SetupTarget | undefined, selectTab: () => boolean) {
  const handled = useRef<SetupTarget | undefined>(undefined);
  useLayoutEffect(() => {
    if (!target || handled.current === target || !selectTab()) return;
    handled.current = target;
    const selector = target.action === "models" || target.action.startsWith("review")
      ? '.relay-page-controls [role="tab"][aria-selected="true"]'
      : `[data-action="${target.action}"]`;
    const button = document.querySelector<HTMLElement>(`.relay-content ${selector}`);
    if (!button) return;
    button.dataset["setupHighlight"] = "";
    button.addEventListener("blur", () => button.removeAttribute("data-setup-highlight"), { once: true });
    button.focus();
    button.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [target, selectTab]);
}
