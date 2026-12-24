import { lazy } from "react";

// One lazy entry for the full guide and the contextual dialogs.
export const loadHelp = () => import("./HelpCenter");
export const HelpTopicDialog = lazy(async () => ({ default: (await loadHelp()).HelpTopicDialog }));
