const utf8 = new TextEncoder();

export function importTextTooLarge(text: string, maxBytes: number) {
  return text.length > maxBytes || utf8.encode(text).byteLength > maxBytes;
}

export function importFilesTooLarge(files: readonly Pick<File, "size">[], maxFiles: number, maxBytes: number) {
  if (files.length > maxFiles) return true;
  let bytes = 0;
  for (const file of files) {
    bytes += file.size;
    if (bytes > maxBytes) return true;
  }
  return false;
}

export function isProtectedAccountFile(file: Pick<File, "name">) {
  return file.name.toLowerCase().endsWith(".age");
}
