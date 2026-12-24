import i18n from "i18next";
import { useMemo, useSyncExternalStore } from "react";

// Desktop loads a single namespace before mounting and before every language
// change. Its tsconfig binds the hook here rather than shipping a second
// resource loader, provider context and Suspense integration.
function subscribe(notify: () => void) {
  i18n.on("languageChanged", notify);
  return () => { i18n.off("languageChanged", notify); };
}

const language = () => i18n.language;

export function useTranslation() {
  const current = useSyncExternalStore(subscribe, language, language);
  return useMemo(() => ({ i18n, t: i18n.getFixedT(current) }), [current]);
}
