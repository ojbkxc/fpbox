import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(
  new URL("./release-checksums.sh", import.meta.url),
);

function fixture(t, mode = "assets") {
  const cwd = mkdtempSync(join(tmpdir(), "release-example-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const bin = join(cwd, "bin");
  const scratch = join(cwd, "scratch");
  mkdirSync(bin);
  mkdirSync(scratch);
  const uploaded = join(cwd, "uploaded.txt");
  writeFileSync(
    join(bin, "gh"),
    `#!/bin/bash
set -euo pipefail
[[ "$1" == release ]]
operation=$2
shift 2
repo= dir= pattern= clobber=
positionals=()
while [ "$#" -gt 0 ]; do
  case "$1" in
    --repo) repo=$2; shift 2 ;;
    --dir) dir=$2; shift 2 ;;
    --pattern) pattern=$2; shift 2 ;;
    --clobber) clobber=yes; shift ;;
    --) shift; positionals+=("$@"); break ;;
    *) positionals+=("$1"); shift ;;
  esac
done
[[ "$repo" == example/donut && "\${positionals[0]}" == v1.2.3 ]]
case "$operation" in
  download)
    [[ -n "$dir" && "$pattern" == 'Donut*' ]]
    case "$MOCK_MODE" in
      assets)
        printf 'windows data' > "$dir/Donut_z.zip"
        printf 'linux data' > "$dir/Donut_a.deb"
        ;;
      directory) mkdir "$dir/Donut_directory" ;;
      empty) : ;;
      failed) exit 22 ;;
      *) exit 90 ;;
    esac
    ;;
  upload)
    asset=\${positionals[1]}
    [[ "$clobber" == yes && "\${asset##*/}" == SHA256SUMS.txt ]]
    cp -- "$asset" "$MOCK_UPLOADED"
    ;;
  *) exit 91 ;;
esac
`,
    { mode: 0o700 },
  );
  return {
    cwd,
    scratch,
    uploaded,
    run(args) {
      return spawnSync("bash", [script, ...args], {
        cwd,
        encoding: "utf8",
        env: {
          PATH: `${bin}:${process.env.PATH}`,
          GITHUB_REPOSITORY: "example/donut",
          GLOBSORT: "-name",
          MOCK_MODE: mode,
          MOCK_UPLOADED: uploaded,
          TMPDIR: scratch,
        },
      });
    },
  };
}

function checksum(name, contents) {
  return `${createHash("sha256").update(contents).digest("hex")}  ${name}\n`;
}

test("publishes a deterministic manifest and copies it relative to the caller", (t) => {
  const f = fixture(t);
  const run = f.run(["v1.2.3", "local sums.txt"]);
  assert.equal(run.status, 0, run.stderr);
  const expected =
    checksum("Donut_a.deb", "linux data") +
    checksum("Donut_z.zip", "windows data");
  assert.equal(run.stdout, expected);
  assert.equal(readFileSync(f.uploaded, "utf8"), expected);
  assert.equal(readFileSync(join(f.cwd, "local sums.txt"), "utf8"), expected);
  assert.deepEqual(readdirSync(f.scratch), []);
});

test("still accepts no local copy", (t) => {
  const f = fixture(t);
  assert.equal(f.run(["v1.2.3"]).status, 0);
  assert.equal(existsSync(f.uploaded), true);
});

test("reports a missing tag without starting a download", (t) => {
  const f = fixture(t);
  const run = f.run([]);
  assert.equal(run.status, 2, run.stderr);
  assert.match(run.stderr, /Usage:/);
  assert.deepEqual(readdirSync(f.scratch), []);
  assert.equal(existsSync(f.uploaded), false);
});

for (const [mode, description, failure, message] of [
  ["empty", "an empty", 1, /No Donut release assets/],
  ["directory", "a directory-only", 1, /Expected a regular release asset/],
  ["failed", "a failed", 22, null],
]) {
  test(`does not publish after ${description} download`, (t) => {
    const f = fixture(t, mode);
    const run = f.run(["v1.2.3"]);
    assert.equal(run.status, failure, run.stderr);
    if (message) assert.match(run.stderr, message);
    assert.equal(existsSync(f.uploaded), false);
    assert.deepEqual(readdirSync(f.scratch), []);
  });
}

test("does not publish if the requested local copy cannot be written", (t) => {
  const f = fixture(t);
  const run = f.run(["v1.2.3", "unavailable/sums.txt"]);
  assert.equal(run.status, 1, run.stderr);
  assert.equal(existsSync(f.uploaded), false);
  assert.deepEqual(readdirSync(f.scratch), []);
});
