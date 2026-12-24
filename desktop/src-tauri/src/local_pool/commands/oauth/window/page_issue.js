(() => {
  // Return a closed code only. Never read input values, cookies or browser storage.
  if (window.top !== window.self || location.protocol !== "https:" || location.origin !== "https://auth.openai.com" || !document.body) return null;
  const marker = /(?:^|[\s(:\[“"'])(account_deactivated|account_diactivated|deactivated_workspace)(?=$|[\s)\]”"',;:]|\.(?:\s|$))/g;
  const nodes = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  let issue = null;
  for (let i = 0; i < 1024; i++) {
    const node = nodes.nextNode();
    if (!node) break;
    const element = node.parentElement;
    if (!element || node.length < "account_deactivated".length || node.length > 4096 || element.isContentEditable
      || element.closest("script, style, noscript, template, input, textarea, select, button, label, a, [hidden], [aria-hidden=true], [role=textbox]")) continue;
    for (const match of node.data.matchAll(marker)) {
      if (element.checkVisibility) {
        if (!element.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true })) continue;
      } else {
        let hidden = false;
        for (let parent = element; parent; parent = parent.parentElement) {
          const style = getComputedStyle(parent);
          if (style.visibility !== "visible" || style.opacity === "0") { hidden = true; break; }
        }
        if (hidden) continue;
      }
      const end = match.index + match[0].length;
      const range = document.createRange();
      range.setStart(node, end - match[1].length);
      range.setEnd(node, end);
      const visible = [...range.getClientRects()].some((rect) => {
        const left = Math.max(rect.left, 0), right = Math.min(rect.right, innerWidth);
        const top = Math.max(rect.top, 0), bottom = Math.min(rect.bottom, innerHeight);
        if (left >= right || top >= bottom) return false;
        return document.elementFromPoint((left + right) / 2, (top + bottom) / 2) === element;
      });
      if (!visible) continue;
      if (issue && issue !== match[1]) return null;
      issue = match[1];
    }
  }
  return issue;
})()
