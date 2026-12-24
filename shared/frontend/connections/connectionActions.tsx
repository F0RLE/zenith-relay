import { Pause, Play, RefreshCw, Trash } from "../ui/Icons";

/** Menu icons describe the action, not the source's current state. */
export const connectionActions = {
  refresh: <RefreshCw />,
  resume: <Play />,
  pause: <Pause />,
  trash: <Trash />,
};
