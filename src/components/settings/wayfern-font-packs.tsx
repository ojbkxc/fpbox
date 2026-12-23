import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  LuDownload,
  LuRefreshCw,
  LuScissors,
  LuTriangleAlert,
} from "react-icons/lu";
import { LoadingButton } from "@/components/loading-button";
import {
  SettingBlock,
  SettingRow,
  SettingsCard,
} from "@/components/settings/settings-primitives";
import { AnimatedSwitch } from "@/components/ui/animated-switch";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { translateBackendError } from "@/lib/backend-errors";
import { formatBytes } from "@/lib/format-bytes";
import { showErrorToast, showSuccessToast } from "@/lib/toast-utils";
import { cn } from "@/lib/utils";
import {
  missingRequiredPacks,
  normalizeFontPacksStatus,
  packRequirement,
  restoreNeeded,
  slimAvailability,
  sortFontPacks,
  type WayfernFontPack,
  type WayfernFontPacksStatus,
} from "@/lib/wayfern-font-packs";

interface DownloadProgressPayload {
  browser?: string;
  version?: string;
  stage?: string;
  percentage?: number;
}

function modeKey(mode: WayfernFontPacksStatus["mode"]): string {
  if (mode === "full") return "settings.wayfern.mode.full";
  if (mode === "slim") return "settings.wayfern.mode.slim";
  return "settings.wayfern.mode.unknown";
}

function PackRow({ pack }: { pack: WayfernFontPack }) {
  const { t } = useTranslation();
  const requirement = packRequirement(pack);
  return (
    <li
      data-slot="wayfern-font-pack"
      data-pack={pack.id}
      data-requirement={requirement}
      data-host={String(pack.host)}
      data-in-use={String(pack.inUse)}
      data-installed={String(pack.installed)}
      data-removable={String(pack.removable)}
      className={cn(
        "flex flex-wrap items-center justify-between gap-x-3 gap-y-1 rounded-lg bg-background/60 px-3 py-2 text-xs",
        requirement === "missing" && "ring-1 ring-destructive/40",
      )}
    >
      <span className="flex min-w-0 flex-wrap items-center gap-1.5">
        <span className="truncate font-medium">{pack.label || pack.id}</span>
        {pack.host && (
          <Badge variant="secondary">{t("settings.wayfern.packs.host")}</Badge>
        )}
        {pack.inUse && (
          <Badge variant="soft">
            {pack.profileCount > 0
              ? t("settings.wayfern.packs.inUse", {
                  profiles: pack.profileCount,
                })
              : t("settings.wayfern.packs.inUseOne")}
          </Badge>
        )}
        {requirement === "missing" && (
          <Badge variant="destructive">
            {t("settings.wayfern.packs.missing")}
          </Badge>
        )}
        {pack.removable && (
          <Badge variant="outline">
            {t("settings.wayfern.packs.removable")}
          </Badge>
        )}
      </span>
      <span className="text-muted-foreground tabular-nums">
        {formatBytes(pack.bytes)}
      </span>
    </li>
  );
}

function FontPackConfirmDialog({
  open,
  onOpenChange,
  title,
  description,
  confirmLabel,
  onConfirm,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  description: string;
  confirmLabel: string;
  onConfirm: () => void | Promise<void>;
}) {
  const { t } = useTranslation();
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          <DialogDescription>{description}</DialogDescription>
        </DialogHeader>
        <DialogFooter>
          <Button
            variant="outline"
            data-slot="wayfern-font-confirm-cancel"
            onClick={() => onOpenChange(false)}
          >
            {t("common.buttons.cancel")}
          </Button>
          <LoadingButton
            variant="default"
            data-slot="wayfern-font-confirm-submit"
            isLoading={false}
            onClick={() => void onConfirm()}
          >
            {confirmLabel}
          </LoadingButton>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/**
 * Wayfern font packs: what is on disk, which packs are kept and why, and the
 * explicit slim / restore actions. The decision helpers live in
 * `src/lib/wayfern-font-packs.ts` so they run without Tauri under `node --test`.
 *
 * `autoSlim` is the app-wide `wayfern_auto_slim` preference (on by default).
 * Turning it off keeps every pack; the manual buttons below still work.
 */
export function WayfernFontPacksSettings({
  autoSlim,
  onAutoSlimChange,
}: {
  autoSlim: boolean;
  onAutoSlimChange: (enabled: boolean) => void;
}) {
  const { t } = useTranslation();
  const [status, setStatus] = useState<WayfernFontPacksStatus | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<unknown>(null);
  const [busy, setBusy] = useState<"slim" | "restore" | "refresh" | null>(null);
  const [confirm, setConfirm] = useState<"slim" | "restore" | null>(null);
  const [progress, setProgress] = useState<number | null>(null);

  const load = useCallback(async (force: boolean) => {
    setLoading(true);
    setLoadError(null);
    try {
      const raw = await invoke<unknown>("get_wayfern_font_packs", { force });
      setStatus(normalizeFontPacksStatus(raw));
    } catch (error) {
      setLoadError(error);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load(false);
  }, [load]);

  // Restoring re-downloads Wayfern, and the downloader reports progress on the
  // shared `download-progress` event. Only this component's Wayfern events
  // matter while a restore is running.
  useEffect(() => {
    if (busy !== "restore") return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    void listen<DownloadProgressPayload>("download-progress", (event) => {
      const payload = event.payload;
      if (payload?.browser !== "wayfern") return;
      if (
        typeof payload.percentage === "number" &&
        Number.isFinite(payload.percentage)
      ) {
        setProgress(Math.max(0, Math.min(100, payload.percentage)));
      }
    })
      .then((stop) => {
        if (disposed) stop();
        else unlisten = stop;
      })
      .catch(() => {
        // Progress is a nicety; the toast still reports the outcome.
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [busy]);

  const refresh = async () => {
    setBusy("refresh");
    try {
      await load(true);
    } finally {
      setBusy(null);
    }
  };

  const runSlim = async () => {
    setConfirm(null);
    setBusy("slim");
    try {
      const raw = await invoke<unknown>("slim_wayfern_font_packs");
      const next = normalizeFontPacksStatus(raw);
      setStatus(next);
      showSuccessToast(
        t("settings.wayfern.slim.success", {
          size: formatBytes(next.reclaimedBytes),
        }),
      );
    } catch (error) {
      showErrorToast(translateBackendError(t, error));
    } finally {
      setBusy(null);
    }
  };

  const runRestore = async () => {
    setConfirm(null);
    setBusy("restore");
    setProgress(0);
    try {
      const raw = await invoke<unknown>("restore_wayfern_font_packs");
      const next = normalizeFontPacksStatus(raw);
      setStatus(next);
      showSuccessToast(t("settings.wayfern.restore.success"));
    } catch (error) {
      showErrorToast(translateBackendError(t, error));
    } finally {
      setProgress(null);
      setBusy(null);
    }
  };

  const unavailable = busy !== null;
  const sortedPacks = status ? sortFontPacks(status.packs) : [];
  const missing = status ? missingRequiredPacks(status) : [];
  const slim = status ? slimAvailability(status) : null;
  const needsRestore = status ? restoreNeeded(status) : false;
  const reclaimableLabel = formatBytes(status?.reclaimableBytes ?? 0);
  const stats = status
    ? [
        {
          labelKey: "settings.wayfern.total",
          slot: "wayfern-font-total",
          value: formatBytes(status.totalBytes),
        },
        {
          labelKey: "settings.wayfern.required",
          slot: "wayfern-font-required",
          value: formatBytes(status.requiredBytes),
        },
        {
          labelKey: "settings.wayfern.reclaimable",
          slot: "wayfern-font-reclaimable",
          value: formatBytes(status.reclaimableBytes),
        },
      ]
    : [];

  return (
    <div
      className="flex flex-col gap-3"
      data-slot="wayfern-font-settings"
      data-installed={status?.installed === true}
      data-mode={status?.mode ?? "unknown"}
    >
      {loading && !status && (
        <SettingsCard>
          <SettingRow
            slot="wayfern-font-loading"
            label={t("settings.wayfern.loading")}
          />
        </SettingsCard>
      )}

      {!loading && !status && loadError !== null && (
        <SettingsCard>
          <SettingRow
            slot="wayfern-font-load-error"
            label={t("settings.wayfern.loadError")}
            description={translateBackendError(t, loadError)}
          >
            <Button
              variant="soft"
              size="sm"
              className="h-8"
              data-slot="wayfern-font-retry"
              onClick={() => void load(false)}
            >
              {t("settings.wayfern.retry")}
            </Button>
          </SettingRow>
        </SettingsCard>
      )}

      {status && !status.installed && (
        <SettingsCard>
          <SettingRow
            slot="wayfern-font-not-installed"
            label={t("settings.wayfern.notInstalled")}
            description={t("settings.wayfern.notInstalledDescription")}
          >
            <LoadingButton
              variant="soft"
              size="sm"
              className="h-8"
              data-slot="wayfern-font-refresh"
              isLoading={busy === "refresh"}
              disabled={unavailable}
              onClick={() => void refresh()}
            >
              <LuRefreshCw className="size-3.5" />
              {t("settings.wayfern.refresh")}
            </LoadingButton>
          </SettingRow>
        </SettingsCard>
      )}

      {status?.installed && (
        <>
          <SettingsCard>
            <SettingRow
              slot="wayfern-font-engine"
              label={t("settings.wayfern.engineLabel")}
              description={t("settings.wayfern.engineDescription")}
            >
              <div className="flex flex-wrap items-center gap-2">
                <Badge
                  variant="soft"
                  data-slot="wayfern-font-mode"
                  data-mode={status.mode}
                >
                  {t(modeKey(status.mode))}
                </Badge>
                <span className="flex items-center gap-1 text-xs text-muted-foreground">
                  {t("settings.wayfern.versionLabel")}
                  <span
                    data-slot="wayfern-font-version"
                    className="font-medium text-foreground tabular-nums"
                  >
                    {status.version ?? "—"}
                  </span>
                </span>
                <LoadingButton
                  variant="soft"
                  size="sm"
                  className="h-8"
                  data-slot="wayfern-font-refresh"
                  isLoading={busy === "refresh"}
                  disabled={unavailable}
                  onClick={() => void refresh()}
                >
                  <LuRefreshCw className="size-3.5" />
                  {t("settings.wayfern.refresh")}
                </LoadingButton>
              </div>
            </SettingRow>
            <SettingBlock label={t("settings.wayfern.storageLabel")}>
              <dl className="grid grid-cols-1 gap-2 @sm:grid-cols-3">
                {stats.map((stat) => (
                  <div
                    key={stat.slot}
                    className="flex flex-col gap-0.5 rounded-lg bg-background/60 px-3 py-2"
                  >
                    <dt className="text-xs text-muted-foreground">
                      {t(stat.labelKey)}
                    </dt>
                    <dd
                      data-slot={stat.slot}
                      className="text-sm font-medium tabular-nums"
                    >
                      {stat.value}
                    </dd>
                  </div>
                ))}
              </dl>
            </SettingBlock>
          </SettingsCard>

          {missing.length > 0 && (
            <div
              role="status"
              data-slot="wayfern-font-missing"
              className="flex items-start gap-2 rounded-xl bg-warning/14 px-4 py-3 text-xs leading-relaxed text-warning-text"
            >
              <LuTriangleAlert className="mt-0.5 size-4 shrink-0" />
              <span>
                {t("settings.wayfern.packs.missingNotice", {
                  packs: missing
                    .map((pack) => pack.label || pack.id)
                    .join(", "),
                })}
              </span>
            </div>
          )}

          <SettingsCard>
            <SettingRow
              slot="wayfern-font-auto-slim-row"
              label={t("settings.wayfern.autoSlim.label")}
              description={t("settings.wayfern.autoSlim.description")}
            >
              <AnimatedSwitch
                id="wayfern-auto-slim"
                data-slot="settings-wayfern-auto-slim"
                aria-label={t("settings.wayfern.autoSlim.label")}
                checked={autoSlim}
                onCheckedChange={(checked) =>
                  onAutoSlimChange(checked === true)
                }
              />
            </SettingRow>
            <SettingBlock
              label={t("settings.wayfern.packsTitle")}
              description={t("settings.wayfern.packsDescription")}
            >
              {sortedPacks.length === 0 ? (
                <p
                  data-slot="wayfern-font-packs-empty"
                  className="text-xs text-muted-foreground"
                >
                  {t("settings.wayfern.packs.empty")}
                </p>
              ) : (
                <ul
                  data-slot="wayfern-font-packs"
                  className="flex max-h-64 flex-col gap-1 overflow-y-auto"
                >
                  {sortedPacks.map((pack) => (
                    <PackRow key={pack.id} pack={pack} />
                  ))}
                </ul>
              )}
            </SettingBlock>

            <SettingRow
              slot="wayfern-font-slim-row"
              label={t("settings.wayfern.slim.label")}
              description={
                <>
                  {t("settings.wayfern.slim.description")}
                  {slim?.noteKey && (
                    <span
                      data-slot="wayfern-font-slim-note"
                      className="mt-1 block text-warning-text"
                    >
                      {t(slim.noteKey)}
                    </span>
                  )}
                </>
              }
            >
              <LoadingButton
                variant="soft"
                size="sm"
                className="h-8"
                data-slot="wayfern-font-slim"
                isLoading={busy === "slim"}
                disabled={unavailable || !slim || slim.disabled}
                onClick={() => setConfirm("slim")}
              >
                <LuScissors className="size-3.5" />
                {t("settings.wayfern.slim.action")}
              </LoadingButton>
            </SettingRow>

            <SettingRow
              slot="wayfern-font-restore-row"
              label={t("settings.wayfern.restore.label")}
              description={
                <>
                  {t("settings.wayfern.restore.description")}
                  {!needsRestore && (
                    <span
                      data-slot="wayfern-font-restore-note"
                      className="mt-1 block"
                    >
                      {t("settings.wayfern.restore.notNeeded")}
                    </span>
                  )}
                </>
              }
            >
              <LoadingButton
                variant="soft"
                size="sm"
                className="h-8"
                data-slot="wayfern-font-restore"
                isLoading={busy === "restore"}
                disabled={unavailable || !needsRestore}
                onClick={() => setConfirm("restore")}
              >
                <LuDownload className="size-3.5" />
                {t("settings.wayfern.restore.action")}
              </LoadingButton>
            </SettingRow>

            {busy === "restore" && (
              <div
                role="status"
                data-slot="wayfern-font-progress"
                className="flex flex-col gap-1.5 px-4 py-3.5"
              >
                <span className="text-xs text-muted-foreground">
                  {t("settings.wayfern.restore.progress", {
                    percent: Math.round(progress ?? 0),
                  })}
                </span>
                <div className="h-1.5 overflow-hidden rounded-full bg-foreground/10">
                  <div
                    className="h-full rounded-full bg-primary transition-[width] duration-200"
                    style={{
                      width: `${Math.max(0, Math.min(100, progress ?? 0))}%`,
                    }}
                  />
                </div>
              </div>
            )}
          </SettingsCard>
        </>
      )}

      <FontPackConfirmDialog
        open={confirm === "slim"}
        onOpenChange={(open) => setConfirm(open ? "slim" : null)}
        title={t("settings.wayfern.slim.confirmTitle")}
        description={t("settings.wayfern.slim.confirmDescription", {
          size: reclaimableLabel,
        })}
        confirmLabel={t("settings.wayfern.slim.confirmAction", {
          size: reclaimableLabel,
        })}
        onConfirm={runSlim}
      />
      <FontPackConfirmDialog
        open={confirm === "restore"}
        onOpenChange={(open) => setConfirm(open ? "restore" : null)}
        title={t("settings.wayfern.restore.confirmTitle")}
        description={t("settings.wayfern.restore.confirmDescription")}
        confirmLabel={t("settings.wayfern.restore.confirmAction")}
        onConfirm={runRestore}
      />
    </div>
  );
}
