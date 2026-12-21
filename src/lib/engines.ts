/**
 * Browser engine descriptors, capability decisions and default-engine rules,
 * shared by the create dialog, profile views and node tests. Pure module: no
 * Tauri import, so it runs under `node --test`.
 *
 * Mirrors the backend contract of `get_local_engines` /
 * `get_local_chrome_status` in `src-tauri/src/engines.rs` /
 * `src-tauri/src/local_chrome.rs`. Unknown shapes are normalized
 * conservatively so an older or newer backend can never crash the screen.
 */

/** Every capability an engine can declare, in the backend's wire order. */
export const ENGINE_FEATURES = [
  "fingerprint",
  "fingerprintEdit",
  "crossOs",
  "launchArgs",
  "screenSampler",
  "cookieManage",
  "cookieCopy",
  "cookieBot",
  "agent",
  "remoteSession",
  "remoteFleet",
  "syncFollower",
  "networkRequests",
  "debugEndpoint",
  "sync",
  "portable",
  "clone",
  "preLaunchGate",
] as const;

export type FeatureId = (typeof ENGINE_FEATURES)[number];

/** bundled = downloaded with fpbox; host = the browser already on this computer. */
export type EngineSource = "bundled" | "host";

export type EngineId = "wayfern" | "chrome" | (string & {});

export interface EngineError {
  code: string;
  detail: string | null;
}

export interface CapabilityOk {
  ok: true;
}

export interface CapabilityBlocked {
  ok: false;
  /** i18n key that explains the limitation to the person. */
  reasonKey: string;
  /** The backend error code the same call would answer with. */
  errorCode: string | null;
}

export type EngineCapability = CapabilityOk | CapabilityBlocked;
export type EngineCapabilities = Partial<Record<FeatureId, EngineCapability>>;

export interface EngineDescriptor {
  id: string;
  source: EngineSource;
  displayName: string;
  version: string | null;
  executable: string | null;
  available: boolean;
  error: EngineError | null;
  capabilities: EngineCapabilities;
}

export interface LocalChromeStatus {
  available: boolean;
  name: string | null;
  version: string | null;
  executable: string | null;
  channel: string | null;
  minVersion: string | null;
  error: EngineError | null;
  checkedAt: number;
}

export const DEFAULT_ENGINE_ID: EngineId = "wayfern";
export const HOST_CHROME_ID: EngineId = "chrome";
export const CHROME_MIN_VERSION = "112";

const OK: CapabilityOk = { ok: true };

function blocked(
  reasonKey: string,
  errorCode: string | null,
): CapabilityBlocked {
  return { ok: false, reasonKey, errorCode };
}

function allOk(): EngineCapabilities {
  const capabilities: EngineCapabilities = {};
  for (const feature of ENGINE_FEATURES) capabilities[feature] = OK;
  return capabilities;
}

/** The capability matrix the backend ships for each built-in engine. */
function builtinCapabilities(id: string): EngineCapabilities {
  if (id === "chrome") {
    return {
      ...allOk(),
      fingerprint: blocked(
        "engines.chrome.realFingerprint",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
      fingerprintEdit: blocked(
        "engines.chrome.realFingerprint",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
      launchArgs: blocked(
        "engines.chrome.realFingerprint",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
      screenSampler: blocked(
        "engines.chrome.realFingerprint",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
      crossOs: blocked(
        "engines.chrome.noCrossOs",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
      cookieManage: blocked(
        "engines.chrome.cookieUnsupported",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
      cookieCopy: blocked(
        "engines.chrome.cookieUnsupported",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
      cookieBot: blocked(
        "cookieBot.requiresWayfern",
        "COOKIE_BOT_LOCAL_REQUIRES_WAYFERN",
      ),
      remoteSession: blocked(
        "engines.chrome.remoteUnsupported",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
      remoteFleet: blocked(
        "engines.chrome.remoteUnsupported",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
    };
  }
  return allOk();
}

/**
 * What the UI knows before the backend answers. The live `get_local_engines`
 * registry is authoritative; this only keeps the screens safe when the read
 * fails or an older backend predates the command.
 */
export const BUILTIN_ENGINES: readonly EngineDescriptor[] = [
  {
    id: "wayfern",
    source: "bundled",
    displayName: "Wayfern",
    version: null,
    executable: null,
    available: false,
    error: null,
    capabilities: builtinCapabilities("wayfern"),
  },
  {
    id: "chrome",
    source: "host",
    displayName: "Google Chrome",
    version: null,
    executable: null,
    available: false,
    error: null,
    capabilities: builtinCapabilities("chrome"),
  },
];

function stringOrNull(value: unknown): string | null {
  return typeof value === "string" && value.trim() !== "" ? value : null;
}

function nonNegativeNumber(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? value
    : 0;
}

function normalizeError(raw: unknown): EngineError | null {
  if (!raw || typeof raw !== "object") return null;
  const value = raw as { code?: unknown; detail?: unknown };
  const code = stringOrNull(value.code);
  if (!code) return null;
  return { code, detail: stringOrNull(value.detail) };
}

/** Accept the wire capabilities, defaulting anything unstated to available. */
export function normalizeEngineCapabilities(raw: unknown): EngineCapabilities {
  const value =
    raw && typeof raw === "object" ? (raw as Record<string, unknown>) : {};
  const capabilities: EngineCapabilities = {};
  for (const feature of ENGINE_FEATURES) {
    const entry = value[feature];
    if (!entry || typeof entry !== "object") {
      capabilities[feature] = OK;
      continue;
    }
    const declared = entry as {
      ok?: unknown;
      reasonKey?: unknown;
      errorCode?: unknown;
    };
    if (declared.ok === false) {
      capabilities[feature] = blocked(
        stringOrNull(declared.reasonKey) ?? "engines.featureUnavailable",
        stringOrNull(declared.errorCode),
      );
    } else {
      capabilities[feature] = OK;
    }
  }
  return capabilities;
}

/** Accept one descriptor from `get_local_engines`; null if it has no id. */
export function normalizeEngineDescriptor(
  raw: unknown,
): EngineDescriptor | null {
  if (!raw || typeof raw !== "object") return null;
  const value = raw as Partial<EngineDescriptor> & { id?: unknown };
  const id = stringOrNull(value.id);
  if (!id) return null;
  return {
    id,
    source: value.source === "host" ? "host" : "bundled",
    displayName: stringOrNull(value.displayName) ?? id,
    version: stringOrNull(value.version),
    executable: stringOrNull(value.executable),
    available: value.available === true,
    error: normalizeError(value.error),
    capabilities: normalizeEngineCapabilities(value.capabilities),
  };
}

function builtinEngines(): EngineDescriptor[] {
  return BUILTIN_ENGINES.map((engine) => ({
    ...engine,
    capabilities: { ...engine.capabilities },
  }));
}

/** The engine registry from the wire; the built-ins when it is unusable. */
export function normalizeEngines(raw: unknown): EngineDescriptor[] {
  if (!Array.isArray(raw)) return builtinEngines();
  const engines = raw
    .map(normalizeEngineDescriptor)
    .filter((engine): engine is EngineDescriptor => engine !== null);
  return engines.length > 0 ? engines : builtinEngines();
}

/** Accept the wire shape of `get_local_chrome_status`, junk-safe. */
export function normalizeLocalChromeStatus(raw: unknown): LocalChromeStatus {
  const value =
    raw && typeof raw === "object" ? (raw as Partial<LocalChromeStatus>) : {};
  return {
    available: value.available === true,
    name: stringOrNull(value.name),
    version: stringOrNull(value.version),
    executable: stringOrNull(value.executable),
    channel: stringOrNull(value.channel),
    minVersion: stringOrNull(value.minVersion) ?? CHROME_MIN_VERSION,
    error: normalizeError(value.error),
    checkedAt: nonNegativeNumber(value.checkedAt),
  };
}

/** The live descriptor for an engine id, falling back to the built-ins. */
export function findEngine(
  engines: readonly EngineDescriptor[] | null | undefined,
  id: string,
): EngineDescriptor | undefined {
  return (
    engines?.find((engine) => engine.id === id) ??
    BUILTIN_ENGINES.find((engine) => engine.id === id)
  );
}

/** The engine a profile runs on; legacy rows without one are Wayfern. */
export function engineId(profile: { browser?: string | null }): EngineId {
  const browser = profile.browser;
  return typeof browser === "string" && browser.trim() !== ""
    ? browser
    : DEFAULT_ENGINE_ID;
}

export function isWayfern(profile: { browser?: string | null }): boolean {
  return engineId(profile) === "wayfern";
}

export function isHostChrome(profile: { browser?: string | null }): boolean {
  return engineId(profile) === "chrome";
}

/**
 * The capability declaration for one engine and feature. Unstated features
 * are available (the lead rule: everything except the fingerprint layer works
 * on a host Chrome unless the registry says otherwise).
 */
export function capabilityOf(
  engine: EngineDescriptor | string | null | undefined,
  feature: FeatureId,
  engines: readonly EngineDescriptor[] = BUILTIN_ENGINES,
): EngineCapability {
  const descriptor =
    typeof engine === "string" ? findEngine(engines, engine) : engine;
  return descriptor?.capabilities?.[feature] ?? OK;
}

export function supports(
  engine: EngineDescriptor | string | null | undefined,
  feature: FeatureId,
  engines?: readonly EngineDescriptor[],
): boolean {
  return capabilityOf(engine, feature, engines).ok;
}

/** The i18n key explaining why a feature is unavailable, or null when ok. */
export function featureNote(
  engine: EngineDescriptor | string | null | undefined,
  feature: FeatureId,
  engines?: readonly EngineDescriptor[],
): string | null {
  const capability = capabilityOf(engine, feature, engines);
  return capability.ok ? null : capability.reasonKey;
}

/** The backend code a blocked feature would answer with, or null when ok. */
export function featureErrorCode(
  engine: EngineDescriptor | string | null | undefined,
  feature: FeatureId,
  engines?: readonly EngineDescriptor[],
): string | null {
  const capability = capabilityOf(engine, feature, engines);
  return capability.ok ? null : capability.errorCode;
}

export interface DefaultEngineInput {
  /** At least one supported Wayfern version is downloaded. */
  wayfernReady: boolean;
  /** A host Google Chrome was detected. */
  chromeAvailable: boolean;
}

/**
 * Which engine a new profile starts on: an existing Wayfern download keeps
 * the old default; with no Wayfern, a detected host Chrome wins; with neither,
 * Wayfern leads so its download guidance is the thing on screen.
 */
export function defaultEngine({
  wayfernReady,
  chromeAvailable,
}: DefaultEngineInput): EngineId {
  if (wayfernReady) return "wayfern";
  if (chromeAvailable) return "chrome";
  return "wayfern";
}

/**
 * The engine a draft or remembered choice keeps. A remembered id survives
 * when it names a known engine; anything else (an old draft, a removed
 * engine) falls back to the default rules.
 */
export function resolveDraftEngine(
  remembered: string | null | undefined,
  input: DefaultEngineInput,
  knownIds: readonly string[] = ["wayfern", "chrome"],
): EngineId {
  if (remembered && knownIds.includes(remembered)) return remembered;
  return defaultEngine(input);
}

/** A template's engine; templates saved before engines existed are Wayfern. */
export function templateEngine(engine: string | null | undefined): EngineId {
  return engine === "chrome" ? "chrome" : "wayfern";
}

export interface EngineBinding {
  engine: EngineId;
  source: EngineSource;
  proxyId: string | null;
  vpnId: string | null;
  identityId: string | null;
  os: string | null;
  version: string | null;
  executable: string | null;
}

export interface ProfileBindingFields {
  browser?: string | null;
  engine_source?: string | null;
  proxy_id?: string | null;
  vpn_id?: string | null;
  version?: string | null;
  host_os?: string | null;
  wayfern_config?: {
    identity_id?: string | null;
    os?: string | null;
  } | null;
}

/**
 * The engine/proxy/fingerprint binding of a profile, for diagnostics, future
 * batch orchestration and exports. A host Chrome profile never invents a
 * Wayfern identity: its `wayfern_config` is null and stays null here.
 */
export function bindingOf(
  profile: ProfileBindingFields,
  engines: readonly EngineDescriptor[] = BUILTIN_ENGINES,
): EngineBinding {
  const engine = engineId(profile);
  const wayfern = engine === "wayfern";
  const descriptor = findEngine(engines, engine);
  const config = wayfern ? profile.wayfern_config : null;
  return {
    engine,
    source: descriptor?.source ?? (wayfern ? "bundled" : "host"),
    proxyId: stringOrNull(profile.proxy_id),
    vpnId: stringOrNull(profile.vpn_id),
    identityId: stringOrNull(config?.identity_id),
    os: stringOrNull(config?.os) ?? stringOrNull(profile.host_os),
    version: stringOrNull(profile.version),
    executable: descriptor?.executable ?? null,
  };
}

/** The i18n key naming an engine, or null for an engine we do not know. */
export function engineNameKey(id: string | null | undefined): string | null {
  switch (id) {
    case "wayfern":
      return "engines.wayfern.name";
    case "chrome":
      return "engines.chrome.name";
    default:
      return null;
  }
}

/** Feature ids and the backend's shorter spellings, to one label key. */
const FEATURE_LABEL_KEYS: Record<string, string> = {
  fingerprint: "engines.features.fingerprint",
  fingerprintEdit: "engines.features.fingerprintEdit",
  crossOs: "engines.features.crossOs",
  launchArgs: "engines.features.launchArgs",
  screenSampler: "engines.features.screenSampler",
  cookieManage: "engines.features.cookieManage",
  cookies: "engines.features.cookieManage",
  cookie: "engines.features.cookieManage",
  cookieCopy: "engines.features.cookieCopy",
  cookieBot: "engines.features.cookieBot",
  // The downloader (`download`) and the MCP download tools (`downloads`)
  // report the same missing capability.
  download: "engines.features.downloads",
  downloads: "engines.features.downloads",
  agent: "engines.features.agent",
  remoteSession: "engines.features.remoteSession",
  remote: "engines.features.remoteSession",
  remoteFleet: "engines.features.remoteFleet",
  syncFollower: "engines.features.syncFollower",
  networkRequests: "engines.features.networkRequests",
  debugEndpoint: "engines.features.debugEndpoint",
  sync: "engines.features.sync",
  portable: "engines.features.portable",
  clone: "engines.features.clone",
  preLaunchGate: "engines.features.preLaunchGate",
};

export function featureLabelKey(
  feature: string | null | undefined,
): string | null {
  return feature ? (FEATURE_LABEL_KEYS[feature] ?? null) : null;
}

const OPTION_LABEL_KEYS: Record<string, string> = {
  wayfern_config: "engines.options.wayfernConfig",
  version: "engines.options.version",
  engine_source: "engines.options.engineSource",
};

export function optionLabelKey(
  option: string | null | undefined,
): string | null {
  return option ? (OPTION_LABEL_KEYS[option] ?? null) : null;
}

export interface EngineUiPolicy {
  /** Creation-time switches for this engine's form sections. */
  create: {
    /** Show the Wayfern fingerprint / WebGL / launch-arg form. */
    showFingerprintConfig: boolean;
    /** Lock the OS picker to this computer. */
    locksOs: boolean;
    /** Wait for a downloaded version before creating. */
    needsDownload: boolean;
  };
  /** Profile-detail switches that are not per-feature capabilities. */
  profile: {
    /** Show the editable fingerprint form instead of a read-only note. */
    showFingerprintEditor: boolean;
    badgeKey: string | null;
  };
}

const DEFAULT_ENGINE_UI: EngineUiPolicy = {
  create: {
    showFingerprintConfig: false,
    locksOs: true,
    needsDownload: false,
  },
  profile: {
    showFingerprintEditor: false,
    badgeKey: null,
  },
};

export const ENGINE_UI: Record<string, EngineUiPolicy> = {
  wayfern: {
    create: {
      showFingerprintConfig: true,
      locksOs: false,
      needsDownload: true,
    },
    profile: {
      showFingerprintEditor: true,
      badgeKey: "engines.wayfern.name",
    },
  },
  chrome: {
    create: {
      showFingerprintConfig: false,
      locksOs: true,
      needsDownload: false,
    },
    profile: {
      showFingerprintEditor: false,
      badgeKey: "engines.chrome.name",
    },
  },
};

/** The UI policy for an engine; unknown engines get the conservative one. */
export function engineUi(id: string): EngineUiPolicy {
  return ENGINE_UI[id] ?? DEFAULT_ENGINE_UI;
}
