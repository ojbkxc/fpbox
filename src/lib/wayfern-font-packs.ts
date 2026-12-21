/**
 * Wayfern font pack status and decisions, shared by the settings card and its
 * node tests. Pure module: no Tauri import, so it runs under `node --test`.
 *
 * Mirrors the backend contract of `get_wayfern_font_packs` /
 * `slim_wayfern_font_packs` / `restore_wayfern_font_packs` in
 * `src-tauri/src/wayfern_font_packs.rs`. Unknown shapes are normalized
 * conservatively so an older or newer backend can never crash the screen.
 */

export type FontPackMode = "full" | "slim" | "unknown";

/** Why the backend refuses to slim the packs right now. */
export type SlimBlockedReason =
  | "unverified_os_in_use"
  | "host_unverified"
  | "wayfern_running"
  | (string & {});

export interface WayfernFontPack {
  id: string;
  label: string;
  bytes: number;
  /** Required by the host operating system. */
  host: boolean;
  /** Referenced by at least one existing Wayfern profile. */
  inUse: boolean;
  /** The pack directory is on disk right now. */
  installed: boolean;
  /** The backend would remove it on slim. */
  removable: boolean;
  profileCount: number;
}

export interface WayfernFontPackError {
  code: string;
  detail: string | null;
}

export interface WayfernFontPacksStatus {
  installed: boolean;
  version: string | null;
  mode: FontPackMode;
  totalBytes: number;
  requiredBytes: number;
  reclaimableBytes: number;
  /** Bytes freed by the slim call that just ran; 0 on a read. */
  reclaimedBytes: number;
  canSlim: boolean;
  slimBlockedReason: SlimBlockedReason | null;
  packs: WayfernFontPack[];
  error: WayfernFontPackError | null;
  checkedAt: number;
}

const BLOCKED_REASON_KEYS: Record<string, string> = {
  unverified_os_in_use: "settings.wayfern.slim.blocked.unverifiedOsInUse",
  host_unverified: "settings.wayfern.slim.blocked.hostUnverified",
  wayfern_running: "settings.wayfern.slim.blocked.wayfernRunning",
  version_unverified: "settings.wayfern.slim.blocked.versionUnverified",
  required_pack_missing: "settings.wayfern.slim.blocked.requiredPackMissing",
  wayfern_not_installed: "settings.wayfern.notInstalled",
};

/** The i18n key that explains why slimming is blocked. */
export function slimBlockedReasonKey(
  reason: string | null | undefined,
): string {
  if (!reason) return "settings.wayfern.slim.blocked.unknown";
  return BLOCKED_REASON_KEYS[reason] ?? "settings.wayfern.slim.blocked.unknown";
}

function nonNegativeNumber(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? value
    : 0;
}

/** Accept the wire shape, filling anything missing with safe defaults. */
export function normalizeFontPacksStatus(raw: unknown): WayfernFontPacksStatus {
  const value = (
    raw && typeof raw === "object" ? raw : {}
  ) as Partial<WayfernFontPacksStatus>;
  const packs = Array.isArray(value.packs)
    ? value.packs
        .filter(
          (pack): pack is WayfernFontPack =>
            Boolean(pack) && typeof pack === "object",
        )
        .map((pack) => ({
          id: String(pack.id ?? ""),
          label: String(pack.label ?? pack.id ?? ""),
          bytes: nonNegativeNumber(pack.bytes),
          host: pack.host === true,
          inUse: pack.inUse === true,
          installed: pack.installed === true,
          removable: pack.removable === true,
          profileCount: nonNegativeNumber(pack.profileCount),
        }))
        .filter((pack) => pack.id !== "")
    : [];
  const mode: FontPackMode =
    value.mode === "full" || value.mode === "slim" ? value.mode : "unknown";
  const rawError =
    value.error && typeof value.error === "object" ? value.error : null;
  return {
    installed: value.installed === true,
    version:
      typeof value.version === "string" && value.version ? value.version : null,
    mode,
    totalBytes: nonNegativeNumber(value.totalBytes),
    requiredBytes: nonNegativeNumber(value.requiredBytes),
    reclaimableBytes: nonNegativeNumber(value.reclaimableBytes),
    reclaimedBytes: nonNegativeNumber(value.reclaimedBytes),
    canSlim: value.canSlim === true,
    slimBlockedReason:
      typeof value.slimBlockedReason === "string" && value.slimBlockedReason
        ? value.slimBlockedReason
        : null,
    packs,
    error: rawError
      ? {
          code: String(rawError.code ?? ""),
          detail: typeof rawError.detail === "string" ? rawError.detail : null,
        }
      : null,
    checkedAt: nonNegativeNumber(value.checkedAt),
  };
}

/**
 * The order the card lists packs in: missing in-use packs first, then the
 * host's packs, then packs in use, then removable ones, then the rest. Larger
 * packs lead within a group so the space they take is easy to compare.
 */
export function sortFontPacks(
  packs: readonly WayfernFontPack[],
): WayfernFontPack[] {
  const rank = (pack: WayfernFontPack): number => {
    if (!pack.installed && (pack.host || pack.inUse)) return 0;
    if (pack.host) return 1;
    if (pack.inUse) return 2;
    if (pack.removable) return 3;
    return 4;
  };
  return [...packs].sort((a, b) => {
    const byRank = rank(a) - rank(b);
    if (byRank !== 0) return byRank;
    if (b.bytes !== a.bytes) return b.bytes - a.bytes;
    return a.id.localeCompare(b.id);
  });
}

/** Packs referenced by profiles that are not on disk right now. */
export function missingInUsePacks(
  status: Pick<WayfernFontPacksStatus, "packs">,
): WayfernFontPack[] {
  return status.packs.filter((pack) => pack.inUse && !pack.installed);
}

/**
 * Packs this computer or a profile needs that are not on disk right now. A
 * missing host pack breaks the browser just like a missing profile pack, so
 * both call for a restore.
 */
export function missingRequiredPacks(
  status: Pick<WayfernFontPacksStatus, "packs">,
): WayfernFontPack[] {
  return status.packs.filter(
    (pack) => !pack.installed && (pack.host || pack.inUse),
  );
}

export interface SlimAvailability {
  disabled: boolean;
  /** Why the button is disabled, as an i18n key; null when it may run. */
  noteKey: string | null;
}

/** Whether the slim action is allowed right now and what to say if not. */
export function slimAvailability(
  status: WayfernFontPacksStatus,
): SlimAvailability {
  if (!status.installed) return { disabled: true, noteKey: null };
  if (!status.canSlim) {
    return {
      disabled: true,
      noteKey: slimBlockedReasonKey(status.slimBlockedReason),
    };
  }
  if (status.reclaimableBytes <= 0) {
    return {
      disabled: true,
      noteKey:
        status.mode === "slim"
          ? "settings.wayfern.slim.already"
          : "settings.wayfern.slim.nothing",
    };
  }
  return { disabled: false, noteKey: null };
}

/** Whether restoring the full packs is worth offering. */
export function restoreNeeded(status: WayfernFontPacksStatus): boolean {
  if (!status.installed) return false;
  return status.mode !== "full" || missingRequiredPacks(status).length > 0;
}

export type PackRequirement =
  | "missing"
  | "host"
  | "inUse"
  | "removable"
  | "present";

/** What a row in the pack list is asking to be called. */
export function packRequirement(pack: WayfernFontPack): PackRequirement {
  if (!pack.installed && (pack.host || pack.inUse)) return "missing";
  if (pack.host) return "host";
  if (pack.inUse) return "inUse";
  if (pack.removable) return "removable";
  return "present";
}
