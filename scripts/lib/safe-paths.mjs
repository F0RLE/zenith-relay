import { lstatSync } from "node:fs";
import { isAbsolute, join, relative, resolve, sep } from "node:path";

export function assertSafeCleanupPaths(repositoryRoot, artifactPaths, inspectPath = lstatSync) {
  const resolvedRoot = resolve(repositoryRoot);
  for (const artifactPath of artifactPaths) {
    const relativePath = relative(resolvedRoot, resolve(artifactPath));
    if (!relativePath || isAbsolute(relativePath) || relativePath.split(sep)[0] === "..") {
      throw new Error(`Refusing cleanup outside the repository: ${artifactPath}`);
    }
    let currentPath = resolvedRoot;
    for (const segment of ["", ...relativePath.split(sep)]) {
      currentPath = join(currentPath, segment);
      try {
        const metadata = inspectPath(currentPath);
        if (metadata.isSymbolicLink() || !metadata.isDirectory()) {
          throw new Error(`Refusing cleanup through a link or non-directory: ${currentPath}`);
        }
      } catch (error) {
        if (error.code !== "ENOENT") throw error;
      }
    }
  }
}
