import assert from "node:assert/strict";
import test from "node:test";
import {
  BUILTIN_ENGINES,
  bindingOf,
  capabilityOf,
  DEFAULT_ENGINE_ID,
  defaultEngine,
  ENGINE_FEATURES,
  ENGINE_UI,
  engineId,
  engineNameKey,
  engineUi,
  featureErrorCode,
  featureLabelKey,
  featureNote,
  findEngine,
  isHostChrome,
  isWayfern,
  normalizeEngineCapabilities,
  normalizeEngineDescriptor,
  normalizeEngines,
  normalizeLocalChromeStatus,
  optionLabelKey,
  resolveDraftEngine,
  supports,
  templateEngine,
} from "./engines.ts";

const descriptor = (overrides = {}) => ({
  id: "chrome",
  source: "host",
  displayName: "Google Chrome",
  version: "142.0.0.0",
  executable: "/opt/google/chrome/chrome",
  available: true,
  error: null,
  capabilities: {},
  ...overrides,
});

test("the capability matrix covers all eighteen features", () => {
  assert.equal(ENGINE_FEATURES.length, 18);
  assert.equal(new Set(ENGINE_FEATURES).size, 18);
  for (const feature of ENGINE_FEATURES) {
    assert.equal(
      typeof featureLabelKey(feature),
      "string",
      `${feature} needs a label key`,
    );
  }
  assert.equal(featureLabelKey("nonsense"), null);
  assert.equal(featureLabelKey(null), null);
});

test("backend feature ids outside the matrix map to the same labels", () => {
  // The backend reports these shorter ids with ENGINE_FEATURE_UNSUPPORTED.
  assert.equal(featureLabelKey("cookies"), "engines.features.cookieManage");
  assert.equal(featureLabelKey("remote"), "engines.features.remoteSession");
  assert.equal(featureLabelKey("download"), "engines.features.downloads");
  assert.equal(featureLabelKey("downloads"), "engines.features.downloads");
});

test("Wayfern keeps every capability, the regression guardrail", () => {
  for (const feature of ENGINE_FEATURES) {
    assert.equal(supports("wayfern", feature), true, feature);
    assert.equal(featureNote("wayfern", feature), null, feature);
    assert.equal(featureErrorCode("wayfern", feature), null, feature);
  }
  const wayfern = findEngine(BUILTIN_ENGINES, "wayfern");
  for (const feature of ENGINE_FEATURES) {
    assert.equal(supports(wayfern, feature), true, feature);
  }
});

test("Chrome blocks only the Wayfern-only capabilities, with reasons", () => {
  const blocked = {
    fingerprint: [
      "engines.chrome.realFingerprint",
      "ENGINE_FEATURE_UNSUPPORTED",
    ],
    fingerprintEdit: [
      "engines.chrome.realFingerprint",
      "ENGINE_FEATURE_UNSUPPORTED",
    ],
    launchArgs: [
      "engines.chrome.realFingerprint",
      "ENGINE_FEATURE_UNSUPPORTED",
    ],
    screenSampler: [
      "engines.chrome.realFingerprint",
      "ENGINE_FEATURE_UNSUPPORTED",
    ],
    crossOs: ["engines.chrome.noCrossOs", "ENGINE_FEATURE_UNSUPPORTED"],
    cookieManage: [
      "engines.chrome.cookieUnsupported",
      "ENGINE_FEATURE_UNSUPPORTED",
    ],
    cookieCopy: [
      "engines.chrome.cookieUnsupported",
      "ENGINE_FEATURE_UNSUPPORTED",
    ],
    cookieBot: [
      "cookieBot.requiresWayfern",
      "COOKIE_BOT_LOCAL_REQUIRES_WAYFERN",
    ],
    remoteSession: [
      "engines.chrome.remoteUnsupported",
      "ENGINE_FEATURE_UNSUPPORTED",
    ],
    remoteFleet: [
      "engines.chrome.remoteUnsupported",
      "ENGINE_FEATURE_UNSUPPORTED",
    ],
  };
  const allowed = [
    "agent",
    "syncFollower",
    "networkRequests",
    "debugEndpoint",
    "sync",
    "portable",
    "clone",
    "preLaunchGate",
  ];
  for (const feature of ENGINE_FEATURES) {
    const expected = blocked[feature];
    if (expected) {
      assert.equal(supports("chrome", feature), false, feature);
      assert.equal(featureNote("chrome", feature), expected[0], feature);
      assert.equal(featureErrorCode("chrome", feature), expected[1], feature);
    } else {
      assert.equal(supports("chrome", feature), true, feature);
      assert.equal(featureNote("chrome", feature), null, feature);
    }
  }
  assert.deepEqual(
    ENGINE_FEATURES.filter((feature) => !supports("chrome", feature)).sort(),
    Object.keys(blocked).sort(),
  );
  for (const feature of allowed) {
    assert.equal(supports("chrome", feature), true, feature);
  }
});

test("an unknown engine is available by default and an unstated feature is ok", () => {
  assert.equal(supports("future-engine", "fingerprint"), true);
  assert.equal(featureNote("future-engine", "fingerprint"), null);
  assert.equal(supports(null, "agent"), true);
  const partial = descriptor({
    capabilities: {
      agent: {
        ok: false,
        reasonKey: "engines.chrome.remoteUnsupported",
        errorCode: "ENGINE_FEATURE_UNSUPPORTED",
      },
    },
  });
  assert.equal(supports(partial, "agent"), false);
  assert.equal(
    featureNote(partial, "agent"),
    "engines.chrome.remoteUnsupported",
  );
  assert.equal(supports(partial, "fingerprint"), true);
  // The live registry is authoritative over the built-in matrix.
  assert.equal(supports(partial, "fingerprint", [partial]), true);
  assert.equal(supports("chrome", "cookieBot", [partial]), true);
});

test("normalizing a junk engine list falls back to the two built-ins", () => {
  for (const raw of [null, undefined, "junk", {}, [], [{ id: "" }, null]]) {
    const engines = normalizeEngines(raw);
    assert.deepEqual(
      engines.map((engine) => engine.id),
      ["wayfern", "chrome"],
    );
    assert.equal(engines[0].source, "bundled");
    assert.equal(engines[1].source, "host");
  }
});

test("a backend descriptor keeps its declared capabilities and defaults the rest", () => {
  const wire = normalizeEngines([
    {
      id: "chrome",
      source: "host",
      displayName: "Chromium",
      version: "143.0.1.0",
      executable: "/usr/bin/chromium",
      available: true,
      error: null,
      capabilities: {
        fingerprint: {
          ok: false,
          reasonKey: "engines.chrome.realFingerprint",
          errorCode: "ENGINE_FEATURE_UNSUPPORTED",
        },
        agent: { ok: true },
        cookieManage: { ok: false, reasonKey: "", errorCode: null },
      },
    },
  ]);
  assert.equal(wire.length, 1);
  const chrome = wire[0];
  assert.equal(chrome.displayName, "Chromium");
  assert.equal(chrome.available, true);
  assert.equal(supports(chrome, "fingerprint"), false);
  assert.equal(supports(chrome, "agent"), true);
  // An empty reasonKey falls back to the generic sentence instead of "".
  assert.equal(
    featureNote(chrome, "cookieManage"),
    "engines.featureUnavailable",
  );
  assert.equal(featureErrorCode(chrome, "cookieManage"), null);
  assert.equal(supports(chrome, "remoteSession"), true);
});

test("a descriptor without an id is dropped and missing fields stay safe", () => {
  assert.equal(normalizeEngineDescriptor(null), null);
  assert.equal(normalizeEngineDescriptor({ displayName: "x" }), null);
  const minimal = normalizeEngineDescriptor({ id: "weird", source: "host" });
  assert.equal(minimal.displayName, "weird");
  assert.equal(minimal.source, "host");
  assert.equal(minimal.version, null);
  assert.equal(minimal.executable, null);
  assert.equal(minimal.available, false);
  assert.equal(minimal.error, null);
  assert.equal(supports(minimal, "fingerprint"), true);
  assert.deepEqual(normalizeEngineCapabilities(null), {
    fingerprint: { ok: true },
    fingerprintEdit: { ok: true },
    crossOs: { ok: true },
    launchArgs: { ok: true },
    screenSampler: { ok: true },
    cookieManage: { ok: true },
    cookieCopy: { ok: true },
    cookieBot: { ok: true },
    agent: { ok: true },
    remoteSession: { ok: true },
    remoteFleet: { ok: true },
    syncFollower: { ok: true },
    networkRequests: { ok: true },
    debugEndpoint: { ok: true },
    sync: { ok: true },
    portable: { ok: true },
    clone: { ok: true },
    preLaunchGate: { ok: true },
  });
});

test("the Chrome status normalizes a missing install and a junk payload", () => {
  const missing = normalizeLocalChromeStatus({
    available: false,
    name: "Google Chrome",
    version: null,
    executable: null,
    channel: null,
    minVersion: "112",
    error: {
      code: "LOCAL_CHROME_NOT_INSTALLED",
      detail: "Google Chrome was not found on this computer",
    },
    checkedAt: 1_700_000_000,
  });
  assert.equal(missing.available, false);
  assert.equal(missing.name, "Google Chrome");
  assert.equal(missing.version, null);
  assert.equal(missing.minVersion, "112");
  assert.equal(missing.error?.code, "LOCAL_CHROME_NOT_INSTALLED");
  assert.equal(missing.checkedAt, 1_700_000_000);

  const junk = normalizeLocalChromeStatus(null);
  assert.equal(junk.available, false);
  assert.equal(junk.name, null);
  assert.equal(junk.version, null);
  assert.equal(junk.executable, null);
  assert.equal(junk.channel, null);
  assert.equal(junk.minVersion, "112");
  assert.equal(junk.error, null);
  assert.equal(junk.checkedAt, 0);

  const found = normalizeLocalChromeStatus({
    available: true,
    name: "Chromium",
    version: "143.0.1.0",
    executable: "/usr/bin/chromium",
    channel: "chromium",
    minVersion: "112",
    error: null,
    checkedAt: 5,
  });
  assert.equal(found.available, true);
  assert.equal(found.channel, "chromium");
  assert.equal(found.executable, "/usr/bin/chromium");
});

test("the default engine follows the three rules", () => {
  assert.equal(DEFAULT_ENGINE_ID, "wayfern");
  assert.equal(
    defaultEngine({ wayfernReady: true, chromeAvailable: true }),
    "wayfern",
  );
  assert.equal(
    defaultEngine({ wayfernReady: true, chromeAvailable: false }),
    "wayfern",
  );
  assert.equal(
    defaultEngine({ wayfernReady: false, chromeAvailable: true }),
    "chrome",
  );
  assert.equal(
    defaultEngine({ wayfernReady: false, chromeAvailable: false }),
    "wayfern",
  );
});

test("a remembered choice survives unless it is not a known engine", () => {
  const both = { wayfernReady: true, chromeAvailable: true };
  assert.equal(resolveDraftEngine("chrome", both), "chrome");
  assert.equal(resolveDraftEngine("wayfern", both), "wayfern");
  assert.equal(resolveDraftEngine("removed-engine", both), "wayfern");
  assert.equal(resolveDraftEngine("", both), "wayfern");
  assert.equal(resolveDraftEngine(undefined, both), "wayfern");
  assert.equal(
    resolveDraftEngine(null, { wayfernReady: false, chromeAvailable: true }),
    "chrome",
  );
  assert.equal(
    resolveDraftEngine("third", both, ["wayfern", "chrome", "third"]),
    "third",
  );
  assert.equal(templateEngine(null), "wayfern");
  assert.equal(templateEngine(undefined), "wayfern");
  assert.equal(templateEngine("wayfern"), "wayfern");
  assert.equal(templateEngine("chrome"), "chrome");
  assert.equal(templateEngine("nonsense"), "wayfern");
});

test("profiles name their engine, and legacy profiles are Wayfern", () => {
  assert.equal(engineId({ browser: "wayfern" }), "wayfern");
  assert.equal(engineId({ browser: "chrome" }), "chrome");
  assert.equal(engineId({ browser: "" }), "wayfern");
  assert.equal(engineId({}), "wayfern");
  assert.equal(isWayfern({ browser: "wayfern" }), true);
  assert.equal(isWayfern({ browser: "chrome" }), false);
  assert.equal(isHostChrome({ browser: "chrome" }), true);
  assert.equal(isHostChrome({ browser: "wayfern" }), false);
  assert.equal(isHostChrome({}), false);
});

test("bindingOf reads the engine, routing and identity without inventing any", () => {
  const chrome = bindingOf(
    {
      browser: "chrome",
      proxy_id: "proxy-1",
      vpn_id: null,
      version: "142.0.0.0",
      host_os: "windows",
      // Even if an old payload carried a config, a Chrome profile has none.
      wayfern_config: { identity_id: "should-not-show", os: "macos" },
    },
    [descriptor()],
  );
  assert.deepEqual(chrome, {
    engine: "chrome",
    source: "host",
    proxyId: "proxy-1",
    vpnId: null,
    identityId: null,
    os: "windows",
    version: "142.0.0.0",
    executable: "/opt/google/chrome/chrome",
  });

  const wayfern = bindingOf({
    browser: "wayfern",
    proxy_id: null,
    vpn_id: "vpn-1",
    version: "158.0.8127.39",
    host_os: "windows",
    wayfern_config: { identity_id: "identity-1", os: "macos" },
  });
  assert.deepEqual(wayfern, {
    engine: "wayfern",
    source: "bundled",
    proxyId: null,
    vpnId: "vpn-1",
    identityId: "identity-1",
    os: "macos",
    version: "158.0.8127.39",
    executable: null,
  });

  const legacy = bindingOf({});
  assert.equal(legacy.engine, "wayfern");
  assert.equal(legacy.source, "bundled");
  assert.equal(legacy.os, null);
});

test("labels map feature, option and engine ids to i18n keys", () => {
  assert.equal(engineNameKey("wayfern"), "engines.wayfern.name");
  assert.equal(engineNameKey("chrome"), "engines.chrome.name");
  assert.equal(engineNameKey("unknown"), null);
  assert.equal(featureLabelKey("cookies"), "engines.features.cookieManage");
  assert.equal(
    featureLabelKey("cookieManage"),
    "engines.features.cookieManage",
  );
  assert.equal(featureLabelKey("remote"), "engines.features.remoteSession");
  assert.equal(featureLabelKey("agent"), "engines.features.agent");
  assert.equal(
    optionLabelKey("wayfern_config"),
    "engines.options.wayfernConfig",
  );
  assert.equal(optionLabelKey("version"), "engines.options.version");
  assert.equal(optionLabelKey("engine_source"), "engines.options.engineSource");
  assert.equal(optionLabelKey("other"), null);
});

test("the UI policy keeps Wayfern editable and locks Chrome to this computer", () => {
  assert.equal(ENGINE_UI.wayfern.create.showFingerprintConfig, true);
  assert.equal(ENGINE_UI.wayfern.create.locksOs, false);
  assert.equal(ENGINE_UI.wayfern.create.needsDownload, true);
  assert.equal(ENGINE_UI.wayfern.profile.showFingerprintEditor, true);
  assert.equal(ENGINE_UI.chrome.create.showFingerprintConfig, false);
  assert.equal(ENGINE_UI.chrome.create.locksOs, true);
  assert.equal(ENGINE_UI.chrome.create.needsDownload, false);
  assert.equal(ENGINE_UI.chrome.profile.showFingerprintEditor, false);
  assert.equal(engineUi("wayfern").profile.badgeKey, "engines.wayfern.name");
  assert.equal(engineUi("chrome").profile.badgeKey, "engines.chrome.name");
  const unknown = engineUi("future-engine");
  assert.equal(unknown.create.showFingerprintConfig, false);
  assert.equal(unknown.profile.badgeKey, null);
});

test("capabilityOf returns the declared entry itself", () => {
  const capability = capabilityOf("chrome", "cookieBot");
  assert.equal(capability.ok, false);
  assert.equal(capability.reasonKey, "cookieBot.requiresWayfern");
  assert.equal(capability.errorCode, "COOKIE_BOT_LOCAL_REQUIRES_WAYFERN");
  assert.deepEqual(capabilityOf("wayfern", "cookieBot"), { ok: true });
});
