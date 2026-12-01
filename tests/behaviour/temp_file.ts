// A temporary file for one call: Playwright's setInputFiles refuses an in-memory
// payload over 50 MB, so a big upload goes through a file. The browser reads the file lazily, so fn must keep
// running until the page has finished with it.
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

export async function withTempFile<T>(name: string, bytes: Uint8Array, fn: (path: string) => Promise<T> | T): Promise<T> {
  const dir = mkdtempSync(join(tmpdir(), "jdv-beh-"));
  try {
    const path = join(dir, name);
    writeFileSync(path, bytes);
    return await fn(path);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}
