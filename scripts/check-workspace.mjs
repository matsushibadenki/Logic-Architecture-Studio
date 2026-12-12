import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

// Replay deltas from this Rust build against the WebView's snapshot reducer.
const directory = mkdtempSync(join(tmpdir(), "las-sync-"));
const options = {
  stdio: "inherit",
  env: { ...process.env, LAS_WEB_DELTA_FIXTURE: join(directory, "deltas.json") },
};
try {
  execFileSync("cargo", ["test", "--workspace", "--locked"], options);
  execFileSync("npm", ["run", "test:sync"], options);
} finally {
  rmSync(directory, { recursive: true, force: true });
}
