import { useSyncExternalStore } from "react";

/**
 * Surfaces that ship off by default so the app stays quiet on first run.
 * Turning one on from Settings → Advanced makes its entry appear; the
 * underlying commands and routes stay available either way.
 */
export type ExperimentalFeature = "previews" | "groupBookmarks";

const STORAGE_KEYS: Record<ExperimentalFeature, string> = {
  previews: "fpbox.experimental.previews",
  groupBookmarks: "fpbox.experimental.groupBookmarks",
};

const CHANGE_EVENT = "fpbox:experimental-changed";

function storage(): Storage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

/** Whether the feature's entry is shown; off unless the person turned it on. */
export function isExperimentalEnabled(feature: ExperimentalFeature): boolean {
  try {
    return storage()?.getItem(STORAGE_KEYS[feature]) === "1";
  } catch {
    return false;
  }
}

export function setExperimentalEnabled(
  feature: ExperimentalFeature,
  enabled: boolean,
): void {
  try {
    if (enabled) storage()?.setItem(STORAGE_KEYS[feature], "1");
    else storage()?.removeItem(STORAGE_KEYS[feature]);
  } catch {
    // Storage unavailable: the toggle still works for this render tree.
  }
  if (typeof window !== "undefined") {
    window.dispatchEvent(new Event(CHANGE_EVENT));
  }
}

function subscribe(callback: () => void): () => void {
  if (typeof window === "undefined") return () => {};
  const onStorage = (event: StorageEvent) => {
    if (event.key === null || Object.values(STORAGE_KEYS).includes(event.key)) {
      callback();
    }
  };
  window.addEventListener(CHANGE_EVENT, callback);
  window.addEventListener("storage", onStorage);
  return () => {
    window.removeEventListener(CHANGE_EVENT, callback);
    window.removeEventListener("storage", onStorage);
  };
}

export function useExperimentalFeature(feature: ExperimentalFeature): boolean {
  return useSyncExternalStore(
    subscribe,
    () => isExperimentalEnabled(feature),
    () => false,
  );
}
