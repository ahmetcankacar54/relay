import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  appImageNeeds,
  glibcNeeds,
  newerThan,
  tooNew,
  // @ts-expect-error The standalone release script has no declaration file.
} from "../scripts/check-appimage-glibc.mjs";

// `llvm-readelf -V -W` (the layout of GNU readelf) of two small x86-64 files, linked against glibc
// 2.38 (a program that calls strlcpy) and 2.35 (a library).
const recorded = (glibc: string) =>
  fs.readFileSync(
    path.join(import.meta.dirname, `fixtures/readelf/glibc-${glibc}.txt`),
    "utf8",
  );

test("a file's glibc needs are read from readelf's version needs, from every library", () => {
  assert.deepEqual(glibcNeeds(recorded("2.35")), [
    "GLIBC_2.2.5",
    "GLIBC_2.3",
    "GLIBC_2.4",
    "GLIBC_2.6",
    "GLIBC_2.9",
    "GLIBC_2.10",
    "GLIBC_2.17",
    "GLIBC_2.25",
    "GLIBC_2.27",
    "GLIBC_2.28",
    "GLIBC_2.34",
  ]);
  assert.deepEqual(
    glibcNeeds("\nNo version information found in this file.\n"),
    [],
  );
});

test("a file linked against a newer glibc than Ubuntu 22.04's is named with the versions it needs", () => {
  const files = [
    { file: "usr/lib/libold.so.0", needs: glibcNeeds(recorded("2.35")) },
    { file: "usr/bin/Relay", needs: glibcNeeds(recorded("2.38")) },
  ];
  assert.deepEqual(tooNew(files), [
    "usr/bin/Relay needs GLIBC_2.36, GLIBC_2.38",
  ]);
  assert.deepEqual(tooNew(files.slice(0, 1)), []);
});

test("versions a file defines, other libraries' versions and weak needs do not count", () => {
  const text = `
Version definition section '.gnu.version_d' contains 1 entry:
 Addr: 0x0000000000000f00  Offset: 0x00000f00  Link: 5 (.dynstr)
  000000: Rev: 1  Flags: none  Index: 2  Cnt: 1  Name: GLIBC_2.99

Version needs section '.gnu.version_r' contains 2 entries:
 Addr: 0x0000000000001000  Offset: 0x00001000  Link: 5 (.dynstr)
  000000: Version: 1  File: libstdc++.so.6  Cnt: 1
  0x0010:   Name: GLIBCXX_3.4.30  Flags: none  Version: 5
  0x0020: Version: 1  File: libc.so.6  Cnt: 2
  0x0030:   Name: GLIBC_2.39  Flags: WEAK  Version: 4
  0x0040:   Name: GLIBC_2.14  Flags: none  Version: 3
`;
  assert.deepEqual(glibcNeeds(text), ["GLIBC_2.14"]);
});

test("glibc versions compare by number, and the loader features of 2.36 and later are too new", () => {
  for (const old of ["GLIBC_2.2.5", "GLIBC_2.9", "GLIBC_2.35", "GLIBC_PRIVATE"])
    assert.equal(newerThan(old), false, old);
  for (const recent of [
    "GLIBC_2.35.1",
    "GLIBC_2.36",
    "GLIBC_2.100",
    "GLIBC_3.0",
    "GLIBC_ABI_DT_RELR",
  ])
    assert.equal(newerThan(recent), true, recent);
});

test("the release and the job that tests its build package the AppImage on Ubuntu 22.04 and check it", () => {
  const workflow = (name: string) =>
    fs.readFileSync(
      path.join(import.meta.dirname, "../.github/workflows", name),
      "utf8",
    );
  const release = workflow("release.yml");
  assert.match(release, /- os: ubuntu-22\.04\s+name: linux/);
  const check = workflow("check.yml").split(/\n(?=  [\w-]+:\n)/);
  const tauri = check.find((job) => job.startsWith("  tauri:")) ?? "";
  assert.match(tauri, /os: \[macos-latest, windows-latest, ubuntu-22\.04\]/);
  for (const [job, output] of [
    [release.split("\n  draft:")[0], "release"],
    [tauri, "release/tauri"],
  ]) {
    const built = job.indexOf(`--output ${output}\n`);
    const checked = job.indexOf(
      `run: node scripts/check-appimage-glibc.mjs ${output}\n`,
    );
    assert.ok(built > 0 && checked > built, output);
    const uploaded = job.indexOf("upload-artifact");
    assert.ok(uploaded < 0 || uploaded > checked, output);
  }
});

test("an AppImage whose needs could not be read does not pass", () => {
  assert.throws(() => tooNew([]), /names a glibc version/);
  assert.throws(
    () => tooNew([{ file: "usr/bin/Relay", needs: [] }]),
    /names a glibc version/,
  );
});

test(
  "the AppImage unpacks itself, and each ELF file in it is read once",
  { skip: process.platform === "win32" },
  (t) => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "relay-glibc-"));
    t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
    const script = (name: string, body: string) => {
      const file = path.join(dir, name);
      fs.writeFileSync(file, `#!/bin/sh\nset -e\n${body}\n`, { mode: 0o755 });
      return file;
    };
    // As the AppImage runtime does: --appimage-extract writes squashfs-root in the current folder.
    const appImage = script(
      "Relay.AppImage",
      `[ "$1" = --appimage-extract ]
[ -z "$APPIMAGE_EXTRACT_AND_RUN" ]
mkdir -p squashfs-root/usr/bin squashfs-root/usr/lib
printf '\\177ELF' > squashfs-root/usr/bin/Relay
printf '\\177ELF' > squashfs-root/usr/lib/libold.so.0
ln -s libold.so.0 squashfs-root/usr/lib/libold.so
echo text > squashfs-root/Relay.desktop`,
    );
    const fixtures = path.join(import.meta.dirname, "fixtures/readelf");
    const readelf = script(
      "readelf",
      `for file; do :; done
case "$file" in
*/usr/bin/Relay) cat '${fixtures}/glibc-2.38.txt' ;;
*/usr/lib/libold.so.0) cat '${fixtures}/glibc-2.35.txt' ;;
*) exit 1 ;;
esac`,
    );
    const before = process.env.APPIMAGE_EXTRACT_AND_RUN;
    process.env.APPIMAGE_EXTRACT_AND_RUN = "1";
    t.after(() => {
      if (before === undefined) delete process.env.APPIMAGE_EXTRACT_AND_RUN;
      else process.env.APPIMAGE_EXTRACT_AND_RUN = before;
    });
    const files = appImageNeeds(appImage, readelf);
    assert.deepEqual(
      files.map(({ file }: { file: string }) => file),
      ["usr/bin/Relay", "usr/lib/libold.so.0"],
    );
    assert.deepEqual(tooNew(files), [
      "usr/bin/Relay needs GLIBC_2.36, GLIBC_2.38",
    ]);
  },
);
