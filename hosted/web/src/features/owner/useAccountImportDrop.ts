import { useEffectEvent, useLayoutEffect, useState } from "react";

type DropTarget = "page" | "dialog" | null;

export function useAccountImportDrop(target: () => DropTarget, onFiles: (files: FileList) => void) {
  const [over, setOver] = useState<DropTarget>(null);
  const getTarget = useEffectEvent(target);
  const receive = useEffectEvent(onFiles);

  useLayoutEffect(() => {
    let entered: EventTarget | null = null;
    const clear = () => {
      entered = null;
      setOver(null);
    };
    const drag = (event: DragEvent) => {
      const transfer = event.dataTransfer;
      if (!transfer?.types.includes("Files")) return;
      event.preventDefault();
      entered = event.target;
      const next = getTarget();
      transfer.dropEffect = next ? "copy" : "none";
      setOver(next);
    };
    const leave = (event: DragEvent) => {
      if (event.target === entered || event.target === window) clear();
    };
    const drop = (event: DragEvent) => {
      const transfer = event.dataTransfer;
      if (!transfer || (!transfer.files.length && !transfer.types.includes("Files"))) return;
      event.preventDefault();
      clear();
      if (getTarget()) receive(transfer.files);
    };
    window.addEventListener("dragenter", drag, true);
    window.addEventListener("dragover", drag, true);
    window.addEventListener("dragleave", leave, true);
    window.addEventListener("drop", drop, true);
    window.addEventListener("dragend", clear, true);
    window.addEventListener("blur", clear);
    return () => {
      window.removeEventListener("dragenter", drag, true);
      window.removeEventListener("dragover", drag, true);
      window.removeEventListener("dragleave", leave, true);
      window.removeEventListener("drop", drop, true);
      window.removeEventListener("dragend", clear, true);
      window.removeEventListener("blur", clear);
    };
  }, []);

  return over;
}
