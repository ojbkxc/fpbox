export interface ThemeColors extends Record<string, string> {
  "--background": string;
  "--foreground": string;
  "--card": string;
  "--card-foreground": string;
  "--popover": string;
  "--popover-foreground": string;
  "--primary": string;
  "--primary-foreground": string;
  "--secondary": string;
  "--secondary-foreground": string;
  "--muted": string;
  "--muted-foreground": string;
  "--accent": string;
  "--accent-foreground": string;
  "--destructive": string;
  "--destructive-foreground": string;
  "--success": string;
  "--success-foreground": string;
  "--warning": string;
  "--warning-foreground": string;
  "--border": string;
  "--chart-1": string;
  "--chart-2": string;
  "--chart-3": string;
  "--chart-4": string;
  "--chart-5": string;
}

export interface Theme {
  id: string;
  name: string;
  mode: "light" | "dark";
  colors: ThemeColors;
}

/**
 * The built-in palettes: a neutral light and a neutral dark with a single
 * low-saturation accent. Surfaces mix the theme foreground, so one palette
 * stays quiet everywhere without per-theme tuning.
 */
export const THEMES: Theme[] = [
  {
    id: "light",
    name: "Light",
    mode: "light",
    colors: {
      "--background": "#ffffff",
      "--foreground": "#1f2328",
      "--card": "#ffffff",
      "--card-foreground": "#1f2328",
      "--popover": "#ffffff",
      "--popover-foreground": "#1f2328",
      "--primary": "#3667cf",
      "--primary-foreground": "#ffffff",
      "--secondary": "#f4f4f5",
      "--secondary-foreground": "#1f2328",
      "--muted": "#f4f4f5",
      "--muted-foreground": "#5c6370",
      "--accent": "#f0f1f3",
      "--accent-foreground": "#1f2328",
      "--destructive": "#c4362b",
      "--destructive-foreground": "#ffffff",
      "--success": "#1b7f4b",
      "--success-foreground": "#ffffff",
      "--warning": "#8a5a00",
      "--warning-foreground": "#ffffff",
      "--border": "#e3e5e8",
      "--chart-1": "#3b6fd9",
      "--chart-2": "#1b7f4b",
      "--chart-3": "#8a5a00",
      "--chart-4": "#7a5bd1",
      "--chart-5": "#b3542b",
    },
  },
  {
    id: "dark",
    name: "Dark",
    mode: "dark",
    colors: {
      "--background": "#141415",
      "--foreground": "#ececec",
      "--card": "#1b1b1d",
      "--card-foreground": "#ececec",
      "--popover": "#1b1b1d",
      "--popover-foreground": "#ececec",
      "--primary": "#7aa2f7",
      "--primary-foreground": "#141415",
      "--secondary": "#26262a",
      "--secondary-foreground": "#ececec",
      "--muted": "#26262a",
      "--muted-foreground": "#a3a6ad",
      "--accent": "#2d2d32",
      "--accent-foreground": "#f2f2f2",
      "--destructive": "#f07a6f",
      "--destructive-foreground": "#141415",
      "--success": "#6cc28a",
      "--success-foreground": "#141415",
      "--warning": "#e6b45a",
      "--warning-foreground": "#141415",
      "--border": "rgba(255,255,255,0.09)",
      "--chart-1": "#7aa2f7",
      "--chart-2": "#6cc28a",
      "--chart-3": "#e6b45a",
      "--chart-4": "#b18cf2",
      "--chart-5": "#f08a7a",
    },
  },
];

/** Accents offered for the custom theme; the accent becomes `--primary`. */
export const ACCENT_CHOICES = [
  "#3b6fd9",
  "#2f9e6e",
  "#a15a00",
  "#8250df",
  "#c4362b",
  "#0f766e",
];

/** Preset ids from earlier versions, mapped to the palette they became. */
const LEGACY_THEME_IDS: Record<string, "light" | "dark"> = {
  "donut-mono": "dark",
  "tokyo-night": "dark",
  dracula: "dark",
  matchalk: "dark",
  houston: "dark",
  "ayu-dark": "dark",
  "ayu-light": "light",
  "catppuccin-latte": "light",
  "catppuccin-mocha": "dark",
  nord: "dark",
  "gruvbox-dark": "dark",
  "gruvbox-light": "light",
  "solarized-dark": "dark",
  "solarized-light": "light",
  "one-dark": "dark",
  "monokai-pro": "dark",
  "rose-pine": "dark",
  "rose-pine-dawn": "light",
  "github-dark": "dark",
  "github-light": "light",
};

/**
 * A stored theme mode, with old preset ids folded into the palette they became
 * (and anything unknown falling back to the system setting).
 */
export function normalizeThemeId(value: string | null | undefined): string {
  const id = (value ?? "").trim();
  if (id === "light" || id === "dark" || id === "system" || id === "custom") {
    return id;
  }
  return LEGACY_THEME_IDS[id] ?? "system";
}

export const THEME_VARIABLES: Array<{ key: keyof ThemeColors; label: string }> =
  [
    { key: "--background", label: "Background" },
    { key: "--foreground", label: "Foreground" },
    { key: "--card", label: "Card" },
    { key: "--card-foreground", label: "Card FG" },
    { key: "--popover", label: "Popover" },
    { key: "--popover-foreground", label: "Popover FG" },
    { key: "--primary", label: "Primary" },
    { key: "--primary-foreground", label: "Primary FG" },
    { key: "--secondary", label: "Secondary" },
    { key: "--secondary-foreground", label: "Secondary FG" },
    { key: "--muted", label: "Muted" },
    { key: "--muted-foreground", label: "Muted FG" },
    { key: "--accent", label: "Accent" },
    { key: "--accent-foreground", label: "Accent FG" },
    { key: "--destructive", label: "Destructive" },
    { key: "--destructive-foreground", label: "Destructive FG" },
    { key: "--success", label: "Success" },
    { key: "--success-foreground", label: "Success FG" },
    { key: "--warning", label: "Warning" },
    { key: "--warning-foreground", label: "Warning FG" },
    { key: "--border", label: "Border" },
    { key: "--chart-1", label: "Chart 1" },
    { key: "--chart-2", label: "Chart 2" },
    { key: "--chart-3", label: "Chart 3" },
    { key: "--chart-4", label: "Chart 4" },
    { key: "--chart-5", label: "Chart 5" },
  ];

export function getThemeById(id: string): Theme | undefined {
  const direct = THEMES.find((theme) => theme.id === id);
  if (direct) return direct;
  const mode = LEGACY_THEME_IDS[id];
  return mode ? THEMES.find((theme) => theme.mode === mode) : undefined;
}

export function getThemeByColors(
  colors: Record<string, string>,
): Theme | undefined {
  return THEMES.find((theme) =>
    THEME_VARIABLES.every(({ key }) => theme.colors[key] === colors[key]),
  );
}

export function normalizeThemeColors(
  colors: Record<string, string>,
): Record<string, string> {
  return getThemeByColors(colors)?.colors ?? colors;
}

/**
 * A custom palette: a base palette (light or dark) with one accent color as
 * `--primary`, its text picked to read on the accent (near-black or white,
 * whichever contrasts more).
 */
export function withAccent(
  base: Record<string, string>,
  accent: string,
): ThemeColors {
  const parsed = parseCssColor(accent);
  const foreground =
    parsed &&
    contrastRatio({ r: 20, g: 20, b: 21, a: 1 }, parsed) >=
      contrastRatio({ r: 255, g: 255, b: 255, a: 1 }, parsed)
      ? "#111111"
      : "#ffffff";
  return {
    ...(base as ThemeColors),
    "--primary": accent,
    "--primary-foreground": foreground,
  };
}

interface RgbaColor {
  r: number;
  g: number;
  b: number;
  a: number;
}

export const DERIVED_THEME_VARIABLES = [
  "--primary-text",
  "--destructive-text",
  "--success-text",
  "--warning-text",
  "--input",
  "--ring",
  "--sidebar",
  "--sidebar-foreground",
  "--sidebar-primary",
  "--sidebar-primary-foreground",
  "--sidebar-accent",
  "--sidebar-accent-foreground",
  "--sidebar-border",
  "--sidebar-ring",
] as const;

function parseCssColor(value: string | undefined): RgbaColor | null {
  if (!value) return null;
  const normalized = value.trim().toLowerCase();
  const hex = normalized.match(/^#([\da-f]{3,8})$/)?.[1];
  if (hex) {
    if (hex.length === 3 || hex.length === 4) {
      return {
        r: Number.parseInt(`${hex[0]}${hex[0]}`, 16),
        g: Number.parseInt(`${hex[1]}${hex[1]}`, 16),
        b: Number.parseInt(`${hex[2]}${hex[2]}`, 16),
        a:
          hex.length === 4
            ? Number.parseInt(`${hex[3]}${hex[3]}`, 16) / 255
            : 1,
      };
    }
    if (hex.length === 6 || hex.length === 8) {
      return {
        r: Number.parseInt(hex.slice(0, 2), 16),
        g: Number.parseInt(hex.slice(2, 4), 16),
        b: Number.parseInt(hex.slice(4, 6), 16),
        a: hex.length === 8 ? Number.parseInt(hex.slice(6, 8), 16) / 255 : 1,
      };
    }
  }

  const rgb = normalized.match(
    /^rgba?\(\s*([\d.]+)\s*[, ]\s*([\d.]+)\s*[, ]\s*([\d.]+)(?:\s*[,/]\s*([\d.]+%?))?\s*\)$/,
  );
  if (!rgb) return null;
  const alpha = rgb[4]?.endsWith("%")
    ? Number.parseFloat(rgb[4]) / 100
    : Number.parseFloat(rgb[4] ?? "1");
  const channels = rgb.slice(1, 4).map(Number);
  if (
    channels.some((channel) => !Number.isFinite(channel)) ||
    !Number.isFinite(alpha)
  ) {
    return null;
  }
  return {
    r: Math.min(255, Math.max(0, channels[0])),
    g: Math.min(255, Math.max(0, channels[1])),
    b: Math.min(255, Math.max(0, channels[2])),
    a: Math.min(1, Math.max(0, alpha)),
  };
}

function mixColor(from: RgbaColor, to: RgbaColor, amount: number): RgbaColor {
  return {
    r: from.r + (to.r - from.r) * amount,
    g: from.g + (to.g - from.g) * amount,
    b: from.b + (to.b - from.b) * amount,
    a: from.a + (to.a - from.a) * amount,
  };
}

function compositeColor(foreground: RgbaColor, background: RgbaColor) {
  const alpha = foreground.a + background.a * (1 - foreground.a);
  if (alpha === 0) return { r: 0, g: 0, b: 0, a: 0 };
  return {
    r:
      (foreground.r * foreground.a +
        background.r * background.a * (1 - foreground.a)) /
      alpha,
    g:
      (foreground.g * foreground.a +
        background.g * background.a * (1 - foreground.a)) /
      alpha,
    b:
      (foreground.b * foreground.a +
        background.b * background.a * (1 - foreground.a)) /
      alpha,
    a: alpha,
  };
}

function relativeLuminance(color: RgbaColor) {
  const linear = [color.r, color.g, color.b].map((channel) => {
    const value = channel / 255;
    return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2];
}

function contrastRatio(foreground: RgbaColor, background: RgbaColor) {
  const opaqueForeground = compositeColor(foreground, background);
  const foregroundLuminance = relativeLuminance(opaqueForeground);
  const backgroundLuminance = relativeLuminance(background);
  const lighter = Math.max(foregroundLuminance, backgroundLuminance);
  const darker = Math.min(foregroundLuminance, backgroundLuminance);
  return (lighter + 0.05) / (darker + 0.05);
}

function colorToCss(color: RgbaColor) {
  const channels = [color.r, color.g, color.b].map((channel) =>
    Math.round(channel).toString(16).padStart(2, "0"),
  );
  if (color.a >= 0.999) return `#${channels.join("")}`;
  return `rgba(${Math.round(color.r)}, ${Math.round(color.g)}, ${Math.round(
    color.b,
  )}, ${color.a.toFixed(3)})`;
}

function findReadableColor(
  sourceValue: string | undefined,
  surfaceValues: Array<string | undefined>,
  minimumContrast: number,
  fallback: string,
  includeTintedSurfaces = false,
  tintSurfaceValues = surfaceValues,
) {
  const source = parseCssColor(sourceValue);
  const surfaces = surfaceValues
    .map(parseCssColor)
    .filter((surface): surface is RgbaColor => surface !== null);
  const tintSurfaces = tintSurfaceValues
    .map(parseCssColor)
    .filter((surface): surface is RgbaColor => surface !== null);
  if (!source || surfaces.length === 0) return fallback;

  const testedSurfaces = includeTintedSurfaces
    ? [
        ...surfaces,
        ...tintSurfaces.flatMap((surface) =>
          [0.1, 0.2].map((opacity) =>
            compositeColor({ ...source, a: source.a * opacity }, surface),
          ),
        ),
      ]
    : surfaces;
  const targetContrast = minimumContrast + 0.05;
  const isReadable = (candidate: RgbaColor) =>
    testedSurfaces.every(
      (surface) => contrastRatio(candidate, surface) >= targetContrast,
    );
  if (isReadable(source)) return sourceValue ?? fallback;

  const targets: RgbaColor[] = [
    { r: 0, g: 0, b: 0, a: 1 },
    { r: 255, g: 255, b: 255, a: 1 },
  ];
  for (let step = 1; step <= 1000; step += 1) {
    const amount = step / 1000;
    for (const target of targets) {
      const candidate = mixColor(source, target, amount);
      if (isReadable(candidate)) return colorToCss(candidate);
    }
  }
  return fallback;
}

export function getThemeMode(colors: Record<string, string>): "light" | "dark" {
  const preset = getThemeByColors(colors);
  if (preset) return preset.mode;

  const background = parseCssColor(colors["--background"]);
  if (!background) return "dark";
  const opaqueBackground = compositeColor(background, {
    r: 255,
    g: 255,
    b: 255,
    a: 1,
  });
  const blackContrast = contrastRatio(
    { r: 0, g: 0, b: 0, a: 1 },
    opaqueBackground,
  );
  const whiteContrast = contrastRatio(
    { r: 255, g: 255, b: 255, a: 1 },
    opaqueBackground,
  );
  return blackContrast >= whiteContrast ? "light" : "dark";
}

export function getDerivedThemeColors(
  colors: Record<string, string>,
): Record<(typeof DERIVED_THEME_VARIABLES)[number], string> {
  const surfaces = [
    colors["--background"],
    colors["--card"],
    colors["--popover"],
    colors["--muted"],
  ];
  const tintSurfaces = surfaces.slice(0, 3);
  const foreground = colors["--foreground"] ?? "#ffffff";
  const primaryText = findReadableColor(
    colors["--primary"],
    surfaces,
    4.5,
    foreground,
    true,
    tintSurfaces,
  );
  const destructiveText = findReadableColor(
    colors["--destructive"],
    surfaces,
    4.5,
    foreground,
    true,
    tintSurfaces,
  );
  const successText = findReadableColor(
    colors["--success"],
    surfaces,
    4.5,
    foreground,
    true,
    tintSurfaces,
  );
  const warningText = findReadableColor(
    colors["--warning"],
    surfaces,
    4.5,
    foreground,
    true,
    tintSurfaces,
  );
  const input = findReadableColor(colors["--border"], surfaces, 3, foreground);

  return {
    "--primary-text": primaryText,
    "--destructive-text": destructiveText,
    "--success-text": successText,
    "--warning-text": warningText,
    "--input": input,
    "--ring": primaryText,
    "--sidebar": colors["--background"],
    "--sidebar-foreground": colors["--foreground"],
    "--sidebar-primary": colors["--primary"],
    "--sidebar-primary-foreground": colors["--primary-foreground"],
    "--sidebar-accent": colors["--accent"],
    "--sidebar-accent-foreground": colors["--accent-foreground"],
    "--sidebar-border": colors["--border"],
    "--sidebar-ring": primaryText,
  };
}

export function applyThemeColors(colors: Record<string, string>): void {
  const normalizedColors = normalizeThemeColors(colors);
  const root = document.documentElement;
  root.classList.remove("light", "dark");
  root.classList.add(getThemeMode(normalizedColors));
  Object.entries(normalizedColors).forEach(([key, value]) => {
    root.style.setProperty(key, value, "important");
  });
  Object.entries(getDerivedThemeColors(normalizedColors)).forEach(
    ([key, value]) => {
      root.style.setProperty(key, value, "important");
    },
  );
}

export function clearThemeColors(): void {
  const root = document.documentElement;
  THEME_VARIABLES.forEach(({ key }) => {
    root.style.removeProperty(key as string);
  });
  DERIVED_THEME_VARIABLES.forEach((key) => {
    root.style.removeProperty(key);
  });
}

/**
 * WebKitGTK, which is the webview on Linux and nowhere else.
 *
 * Windows runs WebView2 (a Chromium user agent) and macOS runs WKWebView
 * (`Macintosh`), so an `AppleWebKit` user agent claiming X11/Linux is
 * WebKitGTK and only WebKitGTK.
 */
function isWebKitGtk(): boolean {
  if (typeof navigator === "undefined") {
    return false;
  }
  const ua = navigator.userAgent;
  return /\b(?:X11|Linux)\b/.test(ua) && ua.includes("AppleWebKit");
}

/**
 * Run a theme mutation inside a View Transition so the whole UI cross-fades
 * (~200ms, tuned in globals.css) instead of hard-cutting between palettes.
 * Falls back to an instant switch when the API is unavailable, the user
 * prefers reduced motion, or the webview is WebKitGTK.
 *
 * A view transition asks the engine to snapshot the whole document into
 * compositor layers and hold rendering until it can cross-fade them. That is
 * the newest and least-exercised path in WebKitGTK, and it is reached from
 * exactly one screen here, which is the screen a Linux user reported the app
 * segfaulting on. The cross-fade is decoration; not taking that path on Linux
 * costs nothing anyone will miss.
 */
export function withThemeTransition(mutate: () => void): void {
  if (typeof document === "undefined") {
    mutate();
    return;
  }
  const reduced =
    typeof window !== "undefined" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  const doc = document as Document & {
    startViewTransition?: (callback: () => void) => unknown;
  };
  if (
    reduced ||
    isWebKitGtk() ||
    typeof doc.startViewTransition !== "function"
  ) {
    mutate();
    return;
  }
  doc.startViewTransition(mutate);
}
