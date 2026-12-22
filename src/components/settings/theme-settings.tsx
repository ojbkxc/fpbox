import Color from "color";
import type { CSSProperties, ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { LuMonitor, LuMoon, LuPalette, LuSun } from "react-icons/lu";
import {
  ChoiceCard,
  ChoiceGroup,
} from "@/components/settings/settings-primitives";
import {
  ColorPicker,
  ColorPickerEyeDropper,
  ColorPickerHue,
  ColorPickerSelection,
} from "@/components/ui/color-picker";
import { FOCUS_RING } from "@/components/ui/focus-ring";
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover";
import { ACCENT_CHOICES } from "@/lib/themes";
import { cn } from "@/lib/utils";

/**
 * A small drawing of the app in one palette: the rail, a header with its
 * primary button, and a few profile rows. `scheme` scopes the built-in light
 * or dark palette; `colors` scopes a custom accent palette's.
 */
export function ThemePreview({
  scheme,
  colors,
  className,
}: {
  scheme?: "light" | "dark";
  colors?: Record<string, string>;
  className?: string;
}) {
  return (
    <div
      aria-hidden="true"
      className={cn(
        scheme,
        "flex aspect-[16/10] w-full overflow-hidden rounded-lg bg-background text-foreground ring-1 ring-foreground/10",
        className,
      )}
      style={colors as CSSProperties | undefined}
    >
      <div className="flex w-[17%] flex-col items-center gap-[9%] bg-foreground/5 pt-[9%]">
        <span className="size-[22%] rounded-full bg-primary" />
        <span className="size-[18%] rounded-full bg-foreground/25" />
        <span className="size-[18%] rounded-full bg-foreground/25" />
        <span className="size-[18%] rounded-full bg-foreground/25" />
      </div>
      <div className="flex flex-1 flex-col gap-[7%] p-[7%]">
        <div className="flex items-center gap-[6%]">
          <span className="h-1.5 w-[38%] rounded-full bg-foreground/80" />
          <span className="ml-auto h-2.5 w-[24%] rounded-[3px] bg-primary" />
        </div>
        {[0.55, 0.4, 0.48].map((width, index) => (
          <div
            key={width}
            className="flex items-center gap-[5%] rounded-[3px] bg-card px-[5%] py-[4%] ring-1 ring-border"
          >
            <span
              className={cn(
                "size-1.5 shrink-0 rounded-full",
                index === 1 ? "bg-warning" : "bg-success",
              )}
            />
            <span
              className="h-1 rounded-full bg-foreground/45"
              style={{ width: `${width * 100}%` }}
            />
            <span className="ml-auto h-1 w-[14%] rounded-full bg-muted-foreground/40" />
          </div>
        ))}
      </div>
    </div>
  );
}

function SystemPreview() {
  return (
    <div className="relative">
      <ThemePreview scheme="light" />
      <ThemePreview
        scheme="dark"
        className="absolute inset-0 [clip-path:polygon(62%_0,100%_0,100%_100%,38%_100%)]"
      />
    </div>
  );
}

function CardCaption({
  icon,
  children,
}: {
  icon?: ReactNode;
  children: ReactNode;
}) {
  return (
    <span className="flex min-w-0 items-center gap-1.5 px-1 pt-2 pb-0.5 text-xs font-medium text-muted-foreground transition-colors duration-150 group-hover/choice:text-foreground group-data-[state=checked]/choice:text-foreground [&_svg]:size-3.5 [&_svg]:shrink-0">
      {icon}
      <span className="truncate">{children}</span>
    </span>
  );
}

const CARD_CLASS =
  "p-1.5 hover:bg-foreground/5 data-[state=unchecked]:hover:-translate-y-px";

/** Light, Dark, System and Custom (one accent color), drawn in their palettes. */
export function ThemeModePicker({
  value,
  onValueChange,
  customColors,
}: {
  value: string;
  onValueChange: (value: string) => void;
  customColors: Record<string, string>;
}) {
  const { t } = useTranslation();
  return (
    <ChoiceGroup
      value={value}
      onValueChange={onValueChange}
      label={t("settings.appearance.theme")}
      slot="settings-theme"
      className="grid grid-cols-2 gap-2 @lg:grid-cols-4"
    >
      <ChoiceCard
        value="light"
        slot="settings-theme-option"
        className={CARD_CLASS}
      >
        <ThemePreview scheme="light" />
        <CardCaption icon={<LuSun />}>
          {t("settings.appearance.light")}
        </CardCaption>
      </ChoiceCard>
      <ChoiceCard
        value="dark"
        slot="settings-theme-option"
        className={CARD_CLASS}
      >
        <ThemePreview scheme="dark" />
        <CardCaption icon={<LuMoon />}>
          {t("settings.appearance.dark")}
        </CardCaption>
      </ChoiceCard>
      <ChoiceCard
        value="system"
        slot="settings-theme-option"
        className={CARD_CLASS}
      >
        <SystemPreview />
        <CardCaption icon={<LuMonitor />}>
          {t("settings.appearance.system")}
        </CardCaption>
      </ChoiceCard>
      <ChoiceCard
        value="custom"
        slot="settings-theme-option"
        className={CARD_CLASS}
      >
        <ThemePreview colors={customColors} />
        <CardCaption icon={<LuPalette />}>
          {t("settings.appearance.accent")}
        </CardCaption>
      </ChoiceCard>
    </ChoiceGroup>
  );
}

/**
 * The one choice a custom theme offers: its accent color, as a row of swatches
 * plus a picker for any other color.
 */
export function ThemeAccentPicker({
  colors,
  onAccent,
}: {
  colors: Record<string, string>;
  onAccent: (accent: string) => void;
}) {
  const { t } = useTranslation();
  const current = (colors["--primary"] ?? "").toLowerCase();
  return (
    <div className="flex flex-wrap items-center gap-2">
      <div
        role="radiogroup"
        aria-label={t("settings.appearance.accent")}
        data-slot="settings-theme-accent-choices"
        className="flex flex-wrap items-center gap-1.5"
      >
        {ACCENT_CHOICES.map((accent) => {
          const selected = current === accent.toLowerCase();
          return (
            <button
              key={accent}
              type="button"
              role="radio"
              aria-checked={selected}
              aria-label={accent}
              data-slot="settings-theme-accent-option"
              data-value={accent}
              onClick={() => onAccent(accent)}
              className={cn(
                "size-6 rounded-full ring-1 ring-foreground/15 transition-shadow duration-150",
                selected &&
                  "ring-2 ring-foreground/60 ring-offset-2 ring-offset-background",
                FOCUS_RING,
              )}
              style={{ backgroundColor: accent }}
            />
          );
        })}
      </div>
      <Popover>
        <PopoverTrigger asChild>
          <button
            type="button"
            data-slot="settings-theme-accent"
            aria-label={t("settings.appearance.accent")}
            className={cn(
              "flex h-7 items-center gap-2 rounded-lg bg-foreground/5 px-2.5 text-xs font-medium text-muted-foreground transition-colors duration-150 hover:bg-foreground/8 hover:text-foreground",
              FOCUS_RING,
            )}
          >
            <span
              className="size-4 rounded-full ring-1 ring-foreground/15"
              style={{ backgroundColor: colors["--primary"] ?? "#3b6fd9" }}
            />
            {t("settings.appearance.customAccent")}
          </button>
        </PopoverTrigger>
        <PopoverContent className="w-[280px] p-3" sideOffset={6}>
          <ColorPicker
            className="rounded-md border bg-background p-3 shadow-sm"
            value={colors["--primary"] ?? "#3b6fd9"}
            onColorChange={([r, g, b]) => {
              onAccent(Color({ r, g, b }).hex().toLowerCase());
            }}
          >
            <ColorPickerSelection className="h-32 rounded" />
            <div className="mt-3 flex items-center gap-3">
              <ColorPickerEyeDropper />
              <ColorPickerHue className="flex-1" />
            </div>
          </ColorPicker>
        </PopoverContent>
      </Popover>
    </div>
  );
}
