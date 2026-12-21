import assert from "node:assert/strict";
import test from "node:test";
import {
  missingInUsePacks,
  missingRequiredPacks,
  normalizeFontPacksStatus,
  packRequirement,
  restoreNeeded,
  slimAvailability,
  slimBlockedReasonKey,
  sortFontPacks,
} from "./wayfern-font-packs.ts";

const pack = (overrides = {}) => ({
  id: "win11",
  label: "Windows 11",
  bytes: 693_108_736,
  host: true,
  inUse: false,
  installed: true,
  removable: false,
  profileCount: 0,
  ...overrides,
});

const status = (overrides = {}) => ({
  installed: true,
  version: "158.0.8127.39",
  mode: "full",
  totalBytes: 4_100_000_000,
  requiredBytes: 700_000_000,
  reclaimableBytes: 3_400_000_000,
  reclaimedBytes: 0,
  canSlim: true,
  slimBlockedReason: null,
  packs: [
    pack(),
    pack({
      id: "macos",
      label: "macOS",
      bytes: 1_026_000_000,
      host: false,
      removable: true,
    }),
  ],
  error: null,
  checkedAt: 1_700_000_000,
  ...overrides,
});

test("an uninstalled answer normalizes to a safe status", () => {
  const normalized = normalizeFontPacksStatus({
    installed: false,
    version: null,
    mode: "unknown",
    canSlim: false,
    slimBlockedReason: "wayfern_not_installed",
    error: { code: "WAYFERN_FONT_PACKS_NOT_INSTALLED" },
  });
  assert.equal(normalized.installed, false);
  assert.equal(normalized.mode, "unknown");
  assert.equal(normalized.canSlim, false);
  assert.equal(normalized.packs.length, 0);
  assert.equal(normalized.error?.code, "WAYFERN_FONT_PACKS_NOT_INSTALLED");
});

test("a junk payload never throws and never claims slim is allowed", () => {
  const normalized = normalizeFontPacksStatus(null);
  assert.equal(normalized.installed, false);
  assert.equal(normalized.canSlim, false);
  assert.deepEqual(normalized.packs, []);
  assert.equal(slimAvailability(normalized).disabled, true);
  const weird = normalizeFontPacksStatus({
    installed: true,
    mode: "something-else",
    packs: [{ id: "x" }, null, { id: "" }],
  });
  assert.equal(weird.mode, "unknown");
  assert.equal(weird.packs.length, 1);
  assert.equal(weird.packs[0].bytes, 0);
});

test("slim is allowed only when the backend says so and bytes are reclaimable", () => {
  assert.deepEqual(slimAvailability(status()), {
    disabled: false,
    noteKey: null,
  });
  assert.equal(slimAvailability(status({ installed: false })).disabled, true);
  const blocked = slimAvailability(
    status({ canSlim: false, slimBlockedReason: "unverified_os_in_use" }),
  );
  assert.equal(blocked.disabled, true);
  assert.equal(
    blocked.noteKey,
    "settings.wayfern.slim.blocked.unverifiedOsInUse",
  );
  const running = slimAvailability(
    status({ canSlim: false, slimBlockedReason: "wayfern_running" }),
  );
  assert.equal(running.noteKey, "settings.wayfern.slim.blocked.wayfernRunning");
  const already = slimAvailability(
    status({ mode: "slim", reclaimableBytes: 0 }),
  );
  assert.equal(already.disabled, true);
  assert.equal(already.noteKey, "settings.wayfern.slim.already");
  const nothing = slimAvailability(
    status({ mode: "full", reclaimableBytes: 0 }),
  );
  assert.equal(nothing.disabled, true);
  assert.equal(nothing.noteKey, "settings.wayfern.slim.nothing");
});

test("every blocked reason has a sentence, and unknown reasons fall back", () => {
  assert.equal(
    slimBlockedReasonKey("host_unverified"),
    "settings.wayfern.slim.blocked.hostUnverified",
  );
  assert.equal(
    slimBlockedReasonKey("version_unverified"),
    "settings.wayfern.slim.blocked.versionUnverified",
  );
  assert.equal(
    slimBlockedReasonKey("wayfern_not_installed"),
    "settings.wayfern.notInstalled",
  );
  assert.equal(
    slimBlockedReasonKey("required_pack_missing"),
    "settings.wayfern.slim.blocked.requiredPackMissing",
  );
  assert.equal(
    slimBlockedReasonKey("new_reason"),
    "settings.wayfern.slim.blocked.unknown",
  );
  assert.equal(
    slimBlockedReasonKey(null),
    "settings.wayfern.slim.blocked.unknown",
  );
});

test("missing in-use packs are named and make restore needed", () => {
  const missing = status({
    packs: [
      pack(),
      pack({
        id: "macos",
        label: "macOS",
        host: false,
        inUse: true,
        installed: false,
        profileCount: 2,
      }),
      pack({
        id: "ubuntu",
        label: "Ubuntu",
        host: false,
        inUse: true,
        installed: true,
        profileCount: 1,
      }),
    ],
  });
  assert.deepEqual(
    missingInUsePacks(missing).map((entry) => entry.id),
    ["macos"],
  );
  assert.deepEqual(
    missingRequiredPacks(missing).map((entry) => entry.id),
    ["macos"],
  );
  assert.equal(restoreNeeded(missing), true);
  // A missing pack the host itself needs also calls for a restore, even when
  // no profile references it.
  const hostMissing = status({
    mode: "full",
    packs: [
      pack({ host: true, inUse: false, installed: false, bytes: 0 }),
      pack({ id: "macos", label: "macOS", host: false, removable: true }),
    ],
  });
  assert.deepEqual(missingInUsePacks(hostMissing), []);
  assert.deepEqual(
    missingRequiredPacks(hostMissing).map((entry) => entry.id),
    ["win11"],
  );
  assert.equal(restoreNeeded(hostMissing), true);
  assert.equal(restoreNeeded(status({ mode: "slim", packs: [pack()] })), true);
  assert.equal(restoreNeeded(status({ mode: "full", packs: [pack()] })), false);
});

test("rows sort missing in-use first, then host, in use, removable", () => {
  const sorted = sortFontPacks([
    pack({ id: "android", label: "Android", host: false, removable: true }),
    pack({
      id: "ubuntu",
      label: "Ubuntu",
      host: false,
      inUse: true,
      removable: false,
    }),
    pack({
      id: "macos",
      label: "macOS",
      host: false,
      inUse: true,
      installed: false,
    }),
    pack({ id: "win11", label: "Windows 11", host: true }),
    pack({
      id: "extra",
      label: "Extra",
      host: false,
      removable: false,
      installed: true,
    }),
  ]);
  assert.deepEqual(
    sorted.map((entry) => entry.id),
    ["macos", "win11", "ubuntu", "android", "extra"],
  );
});

test("row requirements name the strongest reason for a pack", () => {
  assert.equal(packRequirement(pack()), "host");
  assert.equal(
    packRequirement(pack({ host: true, installed: false })),
    "missing",
  );
  assert.equal(
    packRequirement(pack({ host: false, inUse: true, removable: false })),
    "inUse",
  );
  assert.equal(
    packRequirement(pack({ host: false, inUse: true, installed: false })),
    "missing",
  );
  assert.equal(
    packRequirement(pack({ host: false, removable: true })),
    "removable",
  );
  assert.equal(
    packRequirement(
      pack({ host: false, removable: false, installed: true, bytes: 0 }),
    ),
    "present",
  );
});
