#!/usr/bin/env node
/**
 * Fails when a file in an AppImage needs a glibc newer than the oldest system Relay promises:
 * Ubuntu 22.04, glibc 2.35 (README.md, docs/development.md). An AppImage never carries glibc, so
 * such a file does not start there, and the updater has already deleted the old Relay by then.
 * What an AppImage needs follows from the machine it was built on: linuxdeploy copies that
 * system's WebKitGTK, GTK and GLib into it.
 *
 * Usage (Linux, with binutils): node scripts/check-appimage-glibc.mjs <file.AppImage | folder>...
 * A folder stands for the AppImages in it. The check workflow and the release run it.
 */
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

/** Ubuntu 22.04's glibc. */
export const OLDEST_GLIBC = "2.35";

/**
 * The glibc versions a file needs, from its `readelf -V` text: the names under "Version needs",
 * which the dynamic loader looks for before the program starts. A need flagged WEAK is left out:
 * the loader goes on without it.
 */
export function glibcNeeds(readelf) {
  const needs = new Set();
  let inNeeds = false;
  for (const line of readelf.split("\n")) {
    if (/^Version \w+ section/.test(line))
      inNeeds = line.startsWith("Version needs section");
    const need = /\bName: (GLIBC_\S+)\s+Flags: (.*?)\s+Version: \d+/.exec(line);
    if (inNeeds && need && !/\bWEAK\b/.test(need[2])) needs.add(need[1]);
  }
  return [...needs];
}

/** Whether a version name such as GLIBC_2.38 is one that glibc `oldest` does not have. */
export function newerThan(name, oldest = OLDEST_GLIBC) {
  // Marks of loader features, not releases. The first, GLIBC_ABI_DT_RELR, came with 2.36.
  if (name.startsWith("GLIBC_ABI_")) return true;
  const parts = /^GLIBC_(\d+(?:\.\d+)*)$/.exec(name)?.[1].split(".");
  // GLIBC_PRIVATE says nothing about the release.
  if (!parts) return false;
  const limit = oldest.split(".");
  for (let i = 0; i < Math.max(parts.length, limit.length); i++) {
    const difference = Number(parts[i] ?? 0) - Number(limit[i] ?? 0);
    if (difference) return difference > 0;
  }
  return false;
}

/** Every ELF file under `dir`, as paths relative to it; links are not followed. */
export function elfFiles(dir) {
  return fs
    .readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => path.join(entry.parentPath, entry.name))
    .filter((file) => {
      const magic = Buffer.alloc(4);
      const handle = fs.openSync(file, "r");
      try {
        fs.readSync(handle, magic, 0, 4, 0);
      } finally {
        fs.closeSync(handle);
      }
      return magic.equals(Buffer.from("\x7fELF", "latin1"));
    })
    .map((file) => path.relative(dir, file))
    .sort();
}

/** Unpacks the AppImage with its own runtime, which needs no FUSE, and lists each file's needs. */
export function appImageNeeds(appImage, readelf = "readelf") {
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "relay-appimage-"));
  try {
    const env = { ...process.env, LC_ALL: "C" };
    // Set for linuxdeploy in the workflows; it would start Relay instead.
    delete env.APPIMAGE_EXTRACT_AND_RUN;
    execFileSync(path.resolve(appImage), ["--appimage-extract"], {
      cwd: work,
      env,
      stdio: ["ignore", "ignore", "inherit"],
    });
    const root = path.join(work, "squashfs-root");
    return elfFiles(root).map((file) => ({
      file,
      needs: glibcNeeds(
        execFileSync(readelf, ["-V", "-W", path.join(root, file)], {
          encoding: "utf8",
          env,
          maxBuffer: 1 << 28,
        }),
      ),
    }));
  } finally {
    fs.rmSync(work, { recursive: true, force: true });
  }
}

/** One line for each file that needs a newer glibc than `oldest`. */
export function tooNew(files, oldest = OLDEST_GLIBC) {
  // Relay itself always needs glibc: none at all means that the needs were not read.
  if (!files.some(({ needs }) => needs.length))
    throw new Error("No file in the AppImage names a glibc version.");
  return files.flatMap(({ file, needs }) => {
    const newer = needs.filter((name) => newerThan(name, oldest));
    return newer.length ? [`${file} needs ${newer.join(", ")}`] : [];
  });
}

function main() {
  const appImages = process.argv.slice(2).flatMap((given) =>
    fs.statSync(given).isDirectory()
      ? fs
          .readdirSync(given)
          .filter((name) => name.endsWith(".AppImage"))
          .map((name) => path.join(given, name))
      : [given],
  );
  if (!appImages.length) throw new Error("No AppImage to check.");
  for (const appImage of appImages) {
    const files = appImageNeeds(appImage);
    const problems = tooNew(files);
    if (problems.length)
      throw new Error(
        `${appImage} does not start on glibc ${OLDEST_GLIBC} (Ubuntu 22.04):\n  ${problems.join("\n  ")}`,
      );
    console.log(
      `${appImage}: ${files.length} ELF files, none needs a glibc newer than ${OLDEST_GLIBC}.`,
    );
  }
}

if (
  process.argv[1] &&
  path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)
) {
  try {
    main();
  } catch (error) {
    console.error(`❌ ${error.message}`);
    process.exitCode = 1;
  }
}
