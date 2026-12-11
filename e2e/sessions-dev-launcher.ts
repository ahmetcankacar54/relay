import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const rawBin = process.env.RELAY_E2E_RELAY?.trim() || "target/debug/relay";
const bin =
  rawBin.includes("/") || rawBin.includes("\\")
    ? path.resolve(process.cwd(), rawBin)
    : rawBin;

const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), "relay-sessions-e2e-"));
let cleaned = false;
function cleanup(): void {
  if (cleaned) return;
  cleaned = true;
  try {
    fs.rmSync(dataDir, { recursive: true, force: true });
  } catch {}
}

// The phone's side too, with the built page (`npm run build:ui`; without it the page answers 404).
const phonePage = path.resolve(process.cwd(), "dist");
const child = spawn(
  bin,
  ["__sessions-dev", "--fake", "--data", dataDir, "--phone", phonePage],
  {
    stdio: ["ignore", "pipe", "inherit"],
  },
);

child.stdout.pipe(process.stdout);

let stopping = false;
let killTimer: ReturnType<typeof setTimeout> | undefined;

function stopChild(): void {
  if (stopping) return;
  stopping = true;
  if (child.exitCode === null && child.signalCode === null) {
    try {
      child.kill("SIGTERM");
    } catch {}
    killTimer = setTimeout(() => {
      try {
        child.kill("SIGKILL");
      } catch {}
    }, 3_000);
    killTimer.unref();
  } else {
    cleanup();
    process.exit(0);
  }
}

process.on("SIGTERM", stopChild);
process.on("SIGINT", stopChild);

child.on("error", (error) => {
  if (killTimer) clearTimeout(killTimer);
  console.error(
    `Failed to start ${bin} __sessions-dev --fake --data ${dataDir}: ${error.message}`,
  );
  cleanup();
  process.exit(1);
});

child.on("exit", (code, signal) => {
  if (killTimer) clearTimeout(killTimer);
  cleanup();
  if (stopping) {
    process.exit(0);
  }
  process.exit(code ?? (signal ? 1 : 0));
});
