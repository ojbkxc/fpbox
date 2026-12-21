import { openUrl } from "@tauri-apps/plugin-opener";
import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { LuExternalLink, LuRefreshCw } from "react-icons/lu";
import { Button } from "@/components/ui/button";
import { FOCUS_RING } from "@/components/ui/focus-ring";
import {
  type EngineDescriptor,
  type EngineId,
  findEngine,
  type LocalChromeStatus,
} from "@/lib/engines";
import { cn } from "@/lib/utils";

const CHROME_DOWNLOAD_URL = "https://www.google.com/chrome/";

export interface EnginePickerProps {
  value: EngineId;
  onChange: (engine: EngineId) => void;
  /** The live registry from `get_local_engines`, for names and capabilities. */
  engines?: readonly EngineDescriptor[];
  chrome: LocalChromeStatus;
  /** True once the Chrome probe has answered at least once. */
  chromeLoaded?: boolean;
  chromeChecking?: boolean;
  onRecheck?: () => void | Promise<void>;
  /** Extra status line shown under the Wayfern option. */
  wayfernStatus?: ReactNode;
  disabled?: boolean;
}

/**
 * The engine choice for a new profile: Wayfern (downloaded, configurable
 * fingerprint) or the Google Chrome installed on this computer. The host
 * Chrome status is read from the shared probe; Recheck asks the backend again.
 */
export function EnginePicker({
  value,
  onChange,
  engines = [],
  chrome,
  chromeLoaded = true,
  chromeChecking = false,
  onRecheck,
  wayfernStatus,
  disabled = false,
}: EnginePickerProps) {
  const { t } = useTranslation();
  const wayfern = findEngine(engines, "wayfern");
  const chromeEngine = findEngine(engines, "chrome");
  const chromeName =
    chrome.name ?? chromeEngine?.displayName ?? t("engines.chrome.name");
  const chromeBusy = chromeChecking || !chromeLoaded;

  const optionClass = (selected: boolean) =>
    cn(
      "flex min-w-0 flex-col gap-1.5 rounded-xl bg-foreground/5 p-2.5 text-left transition-[background-color,box-shadow] duration-150",
      selected
        ? "bg-foreground/8 ring-2 ring-foreground/15"
        : "hover:bg-foreground/8",
      disabled && "cursor-not-allowed opacity-60",
      FOCUS_RING,
    );

  const choose = (engine: EngineId) => {
    if (disabled || value === engine) return;
    onChange(engine);
  };

  return (
    <div
      role="radiogroup"
      aria-label={t("engines.label")}
      data-slot="profile-engine-picker"
      className="grid gap-2 sm:grid-cols-2"
    >
      <div
        role="radio"
        aria-checked={value === "wayfern"}
        aria-disabled={disabled || undefined}
        tabIndex={disabled ? -1 : 0}
        data-slot="engine-option-wayfern"
        className={optionClass(value === "wayfern")}
        onClick={() => choose("wayfern")}
        onKeyDown={(event) => {
          if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            choose("wayfern");
          }
        }}
      >
        <span className="flex items-center gap-2 text-sm font-medium">
          <span
            aria-hidden="true"
            className={cn(
              "flex size-4 shrink-0 items-center justify-center rounded-full border",
              value === "wayfern"
                ? "border-foreground"
                : "border-muted-foreground/50",
            )}
          >
            {value === "wayfern" && (
              <span className="size-2 rounded-full bg-foreground" />
            )}
          </span>
          {t("engines.wayfern.name")}
        </span>
        <span className="text-xs text-muted-foreground">
          {t("engines.wayfern.description")}
        </span>
        {wayfern?.available === true && wayfern.version && (
          <span className="truncate font-mono text-[11px] text-muted-foreground">
            {wayfern.version}
          </span>
        )}
        {wayfernStatus}
      </div>

      <div
        role="radio"
        aria-checked={value === "chrome"}
        aria-disabled={disabled || undefined}
        tabIndex={disabled ? -1 : 0}
        data-slot="engine-option-chrome"
        className={optionClass(value === "chrome")}
        onClick={() => choose("chrome")}
        onKeyDown={(event) => {
          if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            choose("chrome");
          }
        }}
      >
        <span className="flex items-center gap-2 text-sm font-medium">
          <span
            aria-hidden="true"
            className={cn(
              "flex size-4 shrink-0 items-center justify-center rounded-full border",
              value === "chrome"
                ? "border-foreground"
                : "border-muted-foreground/50",
            )}
          >
            {value === "chrome" && (
              <span className="size-2 rounded-full bg-foreground" />
            )}
          </span>
          {t("engines.chrome.name")}
        </span>
        <span className="text-xs text-muted-foreground">
          {t("engines.chrome.description")}
        </span>
        <span
          data-slot="chrome-engine-status"
          data-state={
            chromeBusy ? "checking" : chrome.available ? "detected" : "missing"
          }
          className="truncate text-[11px] text-muted-foreground"
          title={chrome.executable ?? undefined}
        >
          {chromeBusy
            ? t("engines.chrome.checking")
            : chrome.available
              ? t("engines.chrome.detected", {
                  name: chromeName,
                  version: chrome.version ?? "",
                })
              : t("engines.chrome.notDetected")}
        </span>
        {!chromeBusy && !chrome.available && (
          <span className="flex flex-wrap items-center gap-1.5">
            <Button
              type="button"
              size="sm"
              variant="soft"
              data-slot="chrome-engine-install"
              className="h-7 rounded-md text-xs"
              onClick={(event) => {
                event.stopPropagation();
                void openUrl(CHROME_DOWNLOAD_URL);
              }}
            >
              <LuExternalLink aria-hidden="true" className="size-3.5" />
              {t("engines.chrome.install")}
            </Button>
            {onRecheck && (
              <Button
                type="button"
                size="sm"
                variant="subtle"
                data-slot="chrome-engine-recheck"
                className="h-7 rounded-md text-xs"
                disabled={chromeChecking}
                onClick={(event) => {
                  event.stopPropagation();
                  void onRecheck();
                }}
              >
                <LuRefreshCw
                  aria-hidden="true"
                  className={cn("size-3.5", chromeChecking && "animate-spin")}
                />
                {t("engines.chrome.recheck")}
              </Button>
            )}
          </span>
        )}
      </div>
    </div>
  );
}
