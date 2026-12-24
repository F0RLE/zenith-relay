import { useCallback, useLayoutEffect, useState, type ReactNode } from "react";
import { TrackWorkspaceLoad } from "@/components/WorkspacePending";

export function useWorkspaceHandoff(url: URL, pageAt: (url: URL) => string | undefined, immediate: boolean) {
  const [shown, setShown] = useState(url);
  const staging = !immediate && pageAt(shown) !== pageAt(url);
  useLayoutEffect(() => {
    if (!staging && shown !== url) setShown(url);
  }, [shown, staging, url]);
  const reveal = useCallback(() => {
    if (url.href === location.href) setShown(url);
  }, [url]);
  return { visibleUrl: staging ? shown : url, staging, reveal };
}

function pageLoads() {
  let pending = 0;
  let reveal: (() => void) | undefined;
  // Another pending panel can mount in the same commit as one finishes.
  const check = () => queueMicrotask(() => { if (pending === 0) reveal?.(); });
  return {
    track() {
      pending++;
      return () => { pending--; check(); };
    },
    whenReady(callback: () => void) {
      reveal = callback;
      check();
      return () => { reveal = undefined; };
    },
  };
}

export function WorkspacePagePane({ visible, onReady, children }: {
  visible: boolean; onReady: (() => void) | undefined; children: ReactNode;
}) {
  const [loads] = useState(pageLoads);
  useLayoutEffect(() => onReady && loads.whenReady(onReady), [loads, onReady]);
  return <div className="workspace-page-pane" hidden={!visible} inert={!visible}>
    <TrackWorkspaceLoad.Provider value={visible ? null : loads.track}>{children}</TrackWorkspaceLoad.Provider>
  </div>;
}
