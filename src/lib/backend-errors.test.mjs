import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { translateBackendError } from "./backend-errors.ts";

/**
 * The remote-control bridge reports failures as codes, not sentences.
 *
 * `mcp_remote.rs` used to put its own English prose into `McpRemoteStatus`, and
 * some of that prose was the RELAY'S close reason: server-authored English
 * rendered verbatim under a UI that ships in ten languages. It now sends a
 * `{"code": …}` envelope instead, which only works if three things line up: the
 * code Rust emits, a `case` in the switch, and a key in every locale file.
 *
 * A Rust test checks the first two structurally, by grepping for the `case`.
 * Nothing checked that the chain actually PRODUCES A SENTENCE, and the failure
 * mode is silent, because `translateBackendError` falls back to `String(err)`,
 * so a missing case renders the raw JSON envelope to the customer rather than
 * throwing. This runs the real translator against the real locale files.
 */

const LOCALES = path.join(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
  "i18n",
  "locales",
);

/** The codes `BridgeError::code()` in src-tauri/src/mcp_remote.rs can emit. */
const BRIDGE_CODES = [
  "MCP_REMOTE_UNAUTHORIZED",
  "MCP_REMOTE_SLOT_TAKEN",
  "MCP_REMOTE_NOT_ENTITLED",
  "MCP_REMOTE_UNREACHABLE",
  "MCP_REMOTE_REQUIRES_SIGN_IN",
];

/**
 * The codes the remote credential path emits: `cloud_auth.rs` for a refused
 * mint, `lib.rs::mcp_target_for` for an install with nothing stored. They
 * reach the same dialog through the same translator, so they get the same
 * guarantee.
 */
const CREDENTIAL_CODES = [
  "MCP_REMOTE_KEY_MISSING",
  "MCP_REMOTE_KEY_LIMIT",
  "MCP_REMOTE_KEY_UNAVAILABLE",
];

const REMOTE_CODES = [...BRIDGE_CODES, ...CREDENTIAL_CODES];

/**
 * The codes a community install's own agent runtime answers. Same chain, same
 * silent failure mode: a code without a case and a locale key renders the raw
 * envelope to the customer.
 */
const LOCAL_AGENT_CODES = [
  "LOCAL_AGENT_NOT_READY",
  "LOCAL_AGENT_STORE_UNAVAILABLE",
  "LOCAL_LLM_UNREACHABLE",
  "LOCAL_LLM_REFUSED",
  "LOCAL_SCHEDULER_NOT_READY",
  "LOCAL_INTEGRATIONS_UNAVAILABLE",
  "LOCAL_AGENT_BROWSER_UNAVAILABLE",
  "LOCAL_CRON_UNSUPPORTED",
  "LOCAL_HOOK_UNSUPPORTED",
  "LOCAL_RECIPES_UNSUPPORTED",
  "LOCAL_AGENT_STEP_LIMIT",
  "LOCAL_CAPABILITY_UNAVAILABLE",
];

/** The codes the local identity plane and its team routes can emit. */
const LOCAL_TEAM_CODES = [
  "LOCAL_TEAM_NOT_CONFIGURED",
  "LOCAL_TEAM_NOT_LOGGED_IN",
  "LOCAL_TEAM_UNREACHABLE",
  "LOCAL_TEAM_LOGOUT_REQUIRED",
  "LOCAL_TEAM_NOT_READY",
  "TEAM_OWNER_ONLY",
  "TEAM_CONFLICT",
  "AUTH_REQUIRED",
  "AUTH_INVALID_TOKEN",
  "AUTH_INVALID_CREDENTIALS",
  "AUTH_REFRESH_INVALID",
  "REFRESH_REPLAYED",
  "RATE_LIMITED",
  "EMAIL_TAKEN",
  "INVITE_INVALID",
  "ALREADY_BOOTSTRAPPED",
  "BOOTSTRAP_FORBIDDEN",
  "BOOTSTRAP_REQUIRES_TOKEN",
  "VALIDATION_ERROR",
  "SERVICE_UNAVAILABLE",
];

function localeFiles() {
  return readdirSync(LOCALES)
    .filter((name) => name.endsWith(".json"))
    .map((name) => [
      name.replace(/\.json$/, ""),
      JSON.parse(readFileSync(path.join(LOCALES, name), "utf8")),
    ]);
}

/** A `t` that resolves against a real locale, and refuses to invent anything. */
function translatorFor(bundle, locale) {
  return (key, params) => {
    const value = key
      .split(".")
      .reduce((node, part) => (node == null ? undefined : node[part]), bundle);
    assert.equal(
      typeof value,
      "string",
      `${locale} has no string at ${key}; the UI would render the raw code`,
    );
    if (!params) return value;
    return Object.entries(params).reduce(
      (text, [name, replacement]) =>
        text.replaceAll(`{{${name}}}`, String(replacement)),
      value,
    );
  };
}

test("every remote MCP error code resolves to a sentence in every locale", () => {
  const locales = localeFiles();
  assert.ok(locales.length >= 10, "expected at least ten locale files");

  for (const [locale, bundle] of locales) {
    const t = translatorFor(bundle, locale);
    for (const code of REMOTE_CODES) {
      // Exactly what `set_state` puts on the wire: `crate::backend_error(code)`.
      const envelope = JSON.stringify({ code });
      const rendered = translateBackendError(t, envelope);

      assert.ok(
        rendered.length > 0,
        `${locale}/${code} rendered an empty string`,
      );
      // The fallback is `String(err)`, so an unhandled code shows the customer
      // the JSON envelope. That is the exact silent failure being guarded.
      assert.ok(
        !rendered.includes(code),
        `${locale}/${code} fell through to the raw envelope: ${rendered}`,
      );
      assert.ok(
        !rendered.startsWith("{"),
        `${locale}/${code} rendered JSON: ${rendered}`,
      );
    }
  }
});

test("each remote MCP code says something DIFFERENT, in every locale", () => {
  // Each code exists because its situation needs its own answer: sign in
  // again, close the other copy of Donut, upgrade the plan, just wait, create
  // a credential first, revoke one on the account page. Mapping two of them
  // onto one sentence would leave a customer doing the wrong thing about a
  // problem the app already knew how to name.
  for (const [locale, bundle] of localeFiles()) {
    const t = translatorFor(bundle, locale);
    const rendered = REMOTE_CODES.map((code) =>
      translateBackendError(t, JSON.stringify({ code })),
    );
    assert.equal(
      new Set(rendered).size,
      REMOTE_CODES.length,
      `${locale} reuses one sentence for two different remote MCP failures: ${JSON.stringify(rendered)}`,
    );
  }
});

test("every local agent error code resolves to a sentence in every locale", () => {
  const locales = localeFiles();
  for (const [locale, bundle] of locales) {
    const t = translatorFor(bundle, locale);
    for (const code of LOCAL_AGENT_CODES) {
      const rendered = translateBackendError(t, JSON.stringify({ code }));
      assert.ok(
        rendered.length > 0,
        `${locale}/${code} rendered an empty string`,
      );
      assert.ok(
        !rendered.includes(code),
        `${locale}/${code} fell through to the raw envelope: ${rendered}`,
      );
      assert.ok(
        !rendered.startsWith("{"),
        `${locale}/${code} rendered JSON: ${rendered}`,
      );
    }
  }
});

test("each local agent code says something DIFFERENT, in every locale", () => {
  // A scheduler that is not ready, a model that cannot be reached, a model
  // that refused the key, a refused webhook: each asks the person to do
  // something else. Sharing one sentence would send them to the wrong place.
  for (const [locale, bundle] of localeFiles()) {
    const t = translatorFor(bundle, locale);
    const rendered = LOCAL_AGENT_CODES.map((code) =>
      translateBackendError(t, JSON.stringify({ code })),
    );
    assert.equal(
      new Set(rendered).size,
      LOCAL_AGENT_CODES.length,
      `${locale} reuses one sentence for two different local agent failures: ${JSON.stringify(rendered)}`,
    );
  }
});

test("an unknown code still renders something rather than throwing", () => {
  const [, bundle] = localeFiles()[0];
  const t = translatorFor(bundle, "en");
  // A desktop newer than the UI can send a code this build has never heard of.
  // Falling back to the envelope is ugly, but it must not crash the dialog.
  const rendered = translateBackendError(t, '{"code":"SOMETHING_NEWER"}');
  assert.equal(typeof rendered, "string");
  assert.ok(rendered.length > 0);
});

test("every local team error code resolves to a sentence in every locale", () => {
  const locales = localeFiles();
  for (const [locale, bundle] of locales) {
    const t = translatorFor(bundle, locale);
    for (const code of LOCAL_TEAM_CODES) {
      const rendered = translateBackendError(t, JSON.stringify({ code }));
      assert.ok(
        rendered.length > 0,
        `${locale}/${code} rendered an empty string`,
      );
      assert.ok(
        !rendered.includes(code),
        `${locale}/${code} fell through to the raw envelope: ${rendered}`,
      );
      assert.ok(
        !rendered.startsWith("{"),
        `${locale}/${code} rendered JSON: ${rendered}`,
      );
    }
  }
});

test("each local team code says something DIFFERENT, in every locale", () => {
  for (const [locale, bundle] of localeFiles()) {
    const t = translatorFor(bundle, locale);
    const rendered = LOCAL_TEAM_CODES.map((code) =>
      translateBackendError(t, JSON.stringify({ code })),
    );
    assert.equal(
      new Set(rendered).size,
      LOCAL_TEAM_CODES.length,
      `${locale} reuses one sentence for two different local team failures: ${JSON.stringify(rendered)}`,
    );
  }
});

test("a bare TEAM_OWNER_ONLY refusal translates like the envelope", () => {
  const [, bundle] = localeFiles()[0];
  const t = translatorFor(bundle, "en");
  assert.equal(
    translateBackendError(t, "TEAM_OWNER_ONLY"),
    translateBackendError(t, '{"code":"TEAM_OWNER_ONLY"}'),
  );
});

test("every Wayfern font pack error code resolves with its params in every locale", () => {
  const cases = [
    {
      code: "WAYFERN_FONT_PACK_MISSING",
      params: { os: "macos", packs: ["macos"], version: "158.0.8127.39" },
    },
    { code: "WAYFERN_FONT_PACKS_NOT_INSTALLED", params: {} },
    {
      code: "WAYFERN_FONT_PACKS_SLIM_BLOCKED",
      params: { reason: "wayfern_running" },
    },
    { code: "WAYFERN_FONT_PACKS_SLIM_FAILED", params: { detail: "disk full" } },
    {
      code: "WAYFERN_FONT_PACKS_RESTORE_FAILED",
      params: { detail: "network down" },
    },
  ];
  for (const [locale, bundle] of localeFiles()) {
    const t = translatorFor(bundle, locale);
    for (const { code, params } of cases) {
      const rendered = translateBackendError(
        t,
        JSON.stringify({ code, params }),
      );
      assert.ok(
        rendered.length > 0,
        `${locale}/${code} rendered an empty string`,
      );
      assert.ok(
        !rendered.includes(code),
        `${locale}/${code} fell through to the raw envelope: ${rendered}`,
      );
      assert.ok(
        !rendered.startsWith("{"),
        `${locale}/${code} rendered JSON: ${rendered}`,
      );
      assert.ok(
        !rendered.includes("{{"),
        `${locale}/${code} left a placeholder unfilled: ${rendered}`,
      );
    }
  }
});

test("a missing font pack names the OS and every missing pack", () => {
  const en = localeFiles().find(([code]) => code === "en")[1];
  const t = translatorFor(en, "en");
  const rendered = translateBackendError(
    t,
    JSON.stringify({
      code: "WAYFERN_FONT_PACK_MISSING",
      params: { os: "macos", packs: ["macos", "ubuntu"] },
    }),
  );
  assert.ok(rendered.includes("macOS"), rendered);
  assert.ok(rendered.includes("macos, ubuntu"), rendered);
});

test("a blocked slim reason is explained in the locale's own words", () => {
  const en = localeFiles().find(([code]) => code === "en")[1];
  const t = translatorFor(en, "en");
  const rendered = translateBackendError(
    t,
    JSON.stringify({
      code: "WAYFERN_FONT_PACKS_SLIM_BLOCKED",
      params: { reason: "wayfern_running" },
    }),
  );
  assert.ok(
    rendered.includes(en.settings.wayfern.slim.blocked.wayfernRunning),
    rendered,
  );
});

test("every local engine error code resolves with its params in every locale", () => {
  const cases = [
    { code: "LOCAL_CHROME_NOT_INSTALLED", params: {} },
    {
      code: "LOCAL_CHROME_UNSUPPORTED_VERSION",
      params: { version: "90.0.0.0", min: "112" },
    },
    { code: "LOCAL_CHROME_LAUNCH_FAILED", params: { detail: "exit code 1" } },
    { code: "BROWSER_ENGINE_UNSUPPORTED", params: { engine: "firefox" } },
    {
      code: "ENGINE_OPTION_UNSUPPORTED",
      params: { feature: "wayfern_config" },
    },
    {
      code: "ENGINE_FEATURE_UNSUPPORTED",
      params: { feature: "fingerprint", engine: "chrome" },
    },
    {
      code: "ENGINE_FEATURE_UNSUPPORTED",
      params: { feature: "cookies", engine: "chrome" },
    },
    {
      code: "ENGINE_FEATURE_UNSUPPORTED",
      params: { feature: "remote", engine: "chrome" },
    },
    { code: "CHROME_EXTENSIONS_UNSUPPORTED", params: {} },
  ];
  for (const [locale, bundle] of localeFiles()) {
    const t = translatorFor(bundle, locale);
    for (const { code, params } of cases) {
      const rendered = translateBackendError(
        t,
        JSON.stringify({ code, params }),
      );
      assert.ok(
        rendered.length > 0,
        `${locale}/${code} rendered an empty string`,
      );
      assert.ok(
        !rendered.includes(code),
        `${locale}/${code} fell through to the raw envelope: ${rendered}`,
      );
      assert.ok(!rendered.startsWith("{"), `${locale}/${code} rendered JSON`);
      assert.ok(
        !rendered.includes("{{"),
        `${locale}/${code} left a placeholder unfilled: ${rendered}`,
      );
    }
  }
});

test("engine errors name the engine, feature and version in the locale's words", () => {
  const en = localeFiles().find(([code]) => code === "en")[1];
  const t = translatorFor(en, "en");
  const fingerprint = translateBackendError(
    t,
    JSON.stringify({
      code: "ENGINE_FEATURE_UNSUPPORTED",
      params: { feature: "fingerprint", engine: "chrome" },
    }),
  );
  assert.ok(fingerprint.includes("Fingerprint editing"), fingerprint);
  assert.ok(fingerprint.includes("Google Chrome"), fingerprint);

  // The backend's shorter feature ids map to the same labels.
  const cookies = translateBackendError(
    t,
    JSON.stringify({
      code: "ENGINE_FEATURE_UNSUPPORTED",
      params: { feature: "cookies", engine: "chrome" },
    }),
  );
  assert.ok(cookies.includes("Cookie management"), cookies);

  const option = translateBackendError(
    t,
    JSON.stringify({
      code: "ENGINE_OPTION_UNSUPPORTED",
      params: { feature: "wayfern_config" },
    }),
  );
  assert.ok(option.includes("Wayfern configuration"), option);

  const version = translateBackendError(
    t,
    JSON.stringify({
      code: "LOCAL_CHROME_UNSUPPORTED_VERSION",
      params: { version: "90.0.0.0", min: "112" },
    }),
  );
  assert.ok(version.includes("90.0.0.0"), version);
  assert.ok(version.includes("112"), version);

  // An engine this build does not know is still named, not swallowed.
  const unknown = translateBackendError(
    t,
    JSON.stringify({
      code: "BROWSER_ENGINE_UNSUPPORTED",
      params: { engine: "firefox" },
    }),
  );
  assert.ok(unknown.includes("firefox"), unknown);

  // The downloader reports `download`, the MCP download tools `downloads`.
  for (const feature of ["download", "downloads"]) {
    const downloads = translateBackendError(
      t,
      JSON.stringify({
        code: "ENGINE_FEATURE_UNSUPPORTED",
        params: { feature, engine: "chrome" },
      }),
    );
    assert.ok(downloads.includes("File downloads"), downloads);
    assert.ok(!downloads.includes("This feature"), downloads);
  }
});

test("OFFICIAL_CLOUD_DISABLED explains the build instead of showing the raw code", () => {
  // A build without the `official-cloud` feature answers this code wherever an
  // official cloud command would reach Donut's cloud. It is a plain string, so
  // both the bare code and the JSON envelope must resolve to a sentence.
  for (const [locale, bundle] of localeFiles()) {
    const t = translatorFor(bundle, locale);
    for (const error of [
      JSON.stringify({ code: "OFFICIAL_CLOUD_DISABLED" }),
      "OFFICIAL_CLOUD_DISABLED",
    ]) {
      const rendered = translateBackendError(t, error);
      assert.ok(rendered.length > 0, `${locale} rendered an empty string`);
      assert.ok(
        !rendered.includes("OFFICIAL_CLOUD_DISABLED"),
        `${locale} fell through to the raw code: ${rendered}`,
      );
      assert.ok(!rendered.startsWith("{"), `${locale} rendered JSON`);
    }
  }
});
