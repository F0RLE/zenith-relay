export function downloadBlob(data: Blob, filename: string) {
  const href = URL.createObjectURL(data);
  try {
    const link = document.createElement("a");
    link.href = href;
    link.download = filename;
    document.body.append(link);
    try { link.click(); } finally { link.remove(); }
  } finally {
    window.setTimeout(() => URL.revokeObjectURL(href), 1000);
  }
}
