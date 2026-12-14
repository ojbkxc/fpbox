import { invoke } from "@tauri-apps/api/core";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { motion } from "motion/react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { LuCopy, LuSearch } from "react-icons/lu";
import { Button } from "@/components/ui/button";
import { FOCUS_RING } from "@/components/ui/focus-ring";
import { Input } from "@/components/ui/input";
import { useMotionAllowed } from "@/hooks/use-motion-allowed";
import { translateBackendError } from "@/lib/backend-errors";
import { createLogReadSession } from "@/lib/log-read-session";
import {
  filterLogLines,
  formatLogLine,
  type LogLine,
  sameLogLines,
} from "@/lib/log-viewer-tools";
import { MOTION_DURATION, MOTION_EASE_OUT } from "@/lib/motion";
import { showErrorToast, showSuccessToast } from "@/lib/toast-utils";
import { cn } from "@/lib/utils";

type LevelFilter = "all" | "warn" | "error";

interface LogSnapshot {
  profileId?: string;
  level: LevelFilter;
  lines: LogLine[];
  error: string | null;
  fresh: ReadonlySet<string>;
}

const EMPTY_LINES: LogLine[] = [];
const LIMIT = 500;
const REFRESH_MS = 2000;
/** New lines animate only at the end of the list, where they arrive. */
const ANIMATED_TAIL = 40;
const STICK_DISTANCE_PX = 24;

const LEVEL_FILTERS: LevelFilter[] = ["all", "warn", "error"];

const LEVEL_CLASS: Record<LogLine["level"], string> = {
  trace: "text-muted-foreground",
  debug: "text-muted-foreground",
  info: "text-muted-foreground",
  warn: "text-warning",
  error: "text-destructive",
};

/** Visible on screen and in a window the person is looking at. */
function useOnScreen(ref: React.RefObject<HTMLElement | null>): boolean {
  const [intersecting, setIntersecting] = useState(true);
  const [pageVisible, setPageVisible] = useState(
    typeof document === "undefined" || document.visibilityState === "visible",
  );
  useEffect(() => {
    const element = ref.current;
    if (!element || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver(([entry]) => {
      setIntersecting(entry?.isIntersecting ?? true);
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [ref]);
  useEffect(() => {
    const onChange = () =>
      setPageVisible(document.visibilityState === "visible");
    document.addEventListener("visibilitychange", onChange);
    return () => document.removeEventListener("visibilitychange", onChange);
  }, []);
  return intersecting && pageVisible;
}

export function LogViewer({ profileId }: { profileId?: string }) {
  const { t } = useTranslation();
  const motionAllowed = useMotionAllowed();
  const [level, setLevel] = useState<LevelFilter>("all");
  const [search, setSearch] = useState("");
  const [snapshot, setSnapshot] = useState<LogSnapshot | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const stickToEnd = useRef(true);
  const refreshRef = useRef<(() => Promise<void>) | null>(null);
  const onScreen = useOnScreen(rootRef);

  // Never show or copy rows from the previous profile or severity while the
  // new query is loading, including the render before effects run.
  const current =
    snapshot?.profileId === profileId && snapshot?.level === level
      ? snapshot
      : null;
  const lines = current?.lines ?? EMPTY_LINES;
  const loaded = current !== null;
  const error = current?.error;

  useEffect(() => {
    stickToEnd.current = true;
    let previous: LogLine[] | null = null;
    let lastError: string | null = null;
    const session = createLogReadSession(
      () =>
        invoke<LogLine[]>("read_app_log", {
          profileId: profileId ?? null,
          level: level === "all" ? null : level,
          limit: LIMIT,
        }),
      (next) => {
        // Idle polling frequently returns the same retained window. Keep the
        // current row DOM, selection, and scroll position intact on those ticks.
        if (lastError === null && previous && sameLogLines(previous, next)) {
          return;
        }
        lastError = null;
        const known = previous && new Set(previous.map((line) => line.key));
        const fresh = new Set(
          known
            ? next
                .filter((line) => !known.has(line.key))
                .map((line) => line.key)
            : [],
        );
        previous = next;
        setSnapshot({ profileId, level, lines: next, error: null, fresh });
      },
      (err) => {
        const error = translateBackendError(t, err);
        if (error === lastError) return;
        lastError = error;
        setSnapshot({
          profileId,
          level,
          lines: previous ?? EMPTY_LINES,
          error,
          fresh: new Set(),
        });
      },
    );
    refreshRef.current = session.refresh;
    void session.refresh();
    return () => {
      session.dispose();
      refreshRef.current = null;
    };
  }, [profileId, level, t]);

  useEffect(() => {
    if (!onScreen) return;
    const id = window.setInterval(
      () => void refreshRef.current?.(),
      REFRESH_MS,
    );
    return () => window.clearInterval(id);
  }, [onScreen]);

  const shown = useMemo(() => filterLogLines(lines, search), [lines, search]);

  useLayoutEffect(() => {
    const element = scrollRef.current;
    if (element && stickToEnd.current && shown.length > 0) {
      element.scrollTop = element.scrollHeight;
    }
  }, [shown]);

  const onScroll = () => {
    const element = scrollRef.current;
    if (!element) return;
    stickToEnd.current =
      element.scrollHeight - element.scrollTop - element.clientHeight <
      STICK_DISTANCE_PX;
  };

  const copy = async () => {
    try {
      await writeText(shown.map(formatLogLine).join("\n"));
      showSuccessToast(t("logViewer.copied"), {
        description: t("logViewer.copiedDescription", { count: shown.length }),
      });
    } catch (err) {
      showErrorToast(t("logViewer.copyFailed"), {
        description: translateBackendError(t, err),
      });
    }
  };

  const filterLabel: Record<LevelFilter, string> = {
    all: t("logViewer.levels.all"),
    warn: t("logViewer.levels.warn"),
    error: t("logViewer.levels.error"),
  };

  const emptyText = !loaded
    ? t("common.buttons.loading")
    : lines.length === 0
      ? profileId
        ? t("logViewer.emptyProfile")
        : t("logViewer.empty")
      : t("logViewer.noMatches");

  return (
    <div ref={rootRef} className="flex min-h-0 flex-col gap-2">
      <div className="flex flex-wrap items-center gap-2">
        <fieldset
          aria-label={t("logViewer.levelFilter")}
          className="flex items-center gap-0.5 rounded-full bg-foreground/5 p-0.5"
        >
          {LEVEL_FILTERS.map((value) => (
            <button
              key={value}
              type="button"
              aria-pressed={level === value}
              onClick={() => setLevel(value)}
              className={cn(
                "h-7 rounded-full px-3 text-xs transition-colors",
                FOCUS_RING,
                level === value
                  ? "bg-background font-medium text-foreground"
                  : "text-muted-foreground hover:bg-foreground/5 hover:text-foreground",
              )}
            >
              {filterLabel[value]}
            </button>
          ))}
        </fieldset>
        <div className="relative min-w-36 flex-1">
          <LuSearch
            aria-hidden
            className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground"
          />
          <Input
            variant="soft"
            type="search"
            value={search}
            onChange={(event) => setSearch(event.target.value)}
            placeholder={t("logViewer.searchPlaceholder")}
            aria-label={t("logViewer.searchPlaceholder")}
            className="h-8 rounded-full pl-8 text-xs md:text-xs"
          />
        </div>
        <Button
          type="button"
          variant="soft"
          size="sm"
          onClick={() => void copy()}
          disabled={shown.length === 0}
          aria-label={t("logViewer.copyAria", { count: shown.length })}
        >
          <LuCopy aria-hidden className="size-3.5" />
          {t("common.buttons.copy")}
        </Button>
      </div>

      {error && (
        <div className="flex items-center justify-between gap-3 rounded-lg border border-border px-3 py-2">
          <p
            role="status"
            className="min-w-0 break-words text-xs text-destructive"
          >
            {error}
          </p>
          <Button
            type="button"
            variant="soft"
            size="sm"
            onClick={() => void refreshRef.current?.()}
          >
            {t("common.buttons.retry")}
          </Button>
        </div>
      )}
      <div
        ref={scrollRef}
        onScroll={onScroll}
        role="log"
        aria-live="off"
        aria-label={t("logViewer.title")}
        // biome-ignore lint/a11y/noNoninteractiveTabindex: the scrolling log takes keyboard scrolling
        tabIndex={0}
        className={cn(
          "h-80 overflow-y-auto overflow-x-hidden rounded-xl border border-border bg-background py-1.5 font-mono text-[11px] leading-[1.45]",
          FOCUS_RING,
        )}
      >
        {shown.length === 0
          ? !error && (
              <p className="px-3 py-6 text-center font-sans text-xs text-muted-foreground">
                {emptyText}
              </p>
            )
          : shown.map((line, index) => {
              const content = (
                <>
                  <span className="shrink-0 text-muted-foreground tabular-nums">
                    {line.time.slice(11)}
                  </span>
                  <span
                    className={cn(
                      "w-10 shrink-0 font-medium uppercase",
                      LEVEL_CLASS[line.level],
                    )}
                  >
                    {line.level}
                  </span>
                  <span className="min-w-0 flex-1 whitespace-pre-wrap break-words">
                    <span className="text-muted-foreground">
                      {line.target}{" "}
                    </span>
                    <span
                      className={
                        line.level === "error"
                          ? "text-destructive"
                          : "text-foreground"
                      }
                    >
                      {line.message}
                    </span>
                  </span>
                </>
              );
              const rowClass =
                "flex gap-2 px-3 py-px hover:bg-foreground/5 select-text";
              const animate =
                motionAllowed &&
                current?.fresh.has(line.key) &&
                index >= shown.length - ANIMATED_TAIL;
              return animate ? (
                <motion.div
                  key={line.key}
                  className={rowClass}
                  title={line.time}
                  initial={{ opacity: 0.6, y: 6 }}
                  animate={{ opacity: 1, y: 0 }}
                  transition={{
                    duration: MOTION_DURATION.base,
                    ease: MOTION_EASE_OUT,
                  }}
                >
                  {content}
                </motion.div>
              ) : (
                <div key={line.key} className={rowClass} title={line.time}>
                  {content}
                </div>
              );
            })}
      </div>
      {lines.length >= LIMIT && (
        <p className="text-[11px] text-muted-foreground">
          {t("logViewer.capped", { count: LIMIT })}
        </p>
      )}
    </div>
  );
}
