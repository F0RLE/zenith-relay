type Boundary = Element | { readonly current: Element | null } | null;
type Interaction = "pointerdown" | "focusin" | "click";

export function observeOutsideInteraction(
  onOutside: () => void,
  boundaries: readonly Boundary[],
  { events = ["pointerdown"], capture = false }: { events?: readonly Interaction[]; capture?: boolean } = {},
): () => void {
  const handleInteraction = (event: Event) => {
    const target = event.target;
    if (target instanceof Node && !boundaries.some(boundary =>
      (boundary instanceof Element ? boundary : boundary?.current)?.contains(target))) {
      onOutside();
    }
  };
  for (const event of events) document.addEventListener(event, handleInteraction, capture);
  return () => {
    for (const event of events) document.removeEventListener(event, handleInteraction, capture);
  };
}
