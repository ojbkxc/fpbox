import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";
import {
  BUILTIN_ENGINES,
  type EngineDescriptor,
  type LocalChromeStatus,
  normalizeEngines,
  normalizeLocalChromeStatus,
} from "@/lib/engines";

/**
 * One shared read of the engine registry (`get_local_engines`) and the host
 * Chrome probe (`get_local_chrome_status`). The create dialog, About and
 * profile views all read this snapshot so opening them does not re-probe.
 */
export interface LocalEnginesSnapshot {
  engines: readonly EngineDescriptor[];
  chrome: LocalChromeStatus;
  /** True once the backend has answered at least once. */
  loaded: boolean;
}

/** Reads close together share one call; Recheck passes `force`. */
const FRESH_MS = 5_000;

const EMPTY_CHROME = normalizeLocalChromeStatus(null);
const INITIAL: LocalEnginesSnapshot = {
  engines: BUILTIN_ENGINES,
  chrome: EMPTY_CHROME,
  loaded: false,
};

let snapshot: LocalEnginesSnapshot = INITIAL;
const listeners = new Set<() => void>();
let inFlight: Promise<void> | null = null;
let loadedAt = 0;

function publish(next: LocalEnginesSnapshot) {
  snapshot = next;
  for (const listener of listeners) listener();
}

function refresh(force: boolean): Promise<void> {
  if (!force && snapshot.loaded && Date.now() - loadedAt < FRESH_MS) {
    return Promise.resolve();
  }
  if (inFlight) return inFlight;
  inFlight = Promise.all([
    invoke<unknown>("get_local_engines", { force })
      .then((raw) => normalizeEngines(raw))
      .catch((error: unknown) => {
        console.error("Failed to read local engines:", error);
        return null;
      }),
    invoke<unknown>("get_local_chrome_status", { force })
      .then((raw) => normalizeLocalChromeStatus(raw))
      .catch((error: unknown) => {
        console.error("Failed to read the local Chrome status:", error);
        return null;
      }),
  ])
    .then(([engines, chrome]) => {
      loadedAt = Date.now();
      publish({
        engines: engines ?? snapshot.engines,
        chrome: chrome ?? snapshot.chrome,
        loaded: engines !== null || chrome !== null || snapshot.loaded,
      });
    })
    .finally(() => {
      inFlight = null;
    });
  return inFlight;
}

/** Force a fresh backend probe, shared by every mounted consumer. */
export function recheckLocalEngines(): Promise<void> {
  return refresh(true);
}

export function useLocalEngines() {
  const [state, setState] = useState<LocalEnginesSnapshot>(snapshot);

  useEffect(() => {
    const onChange = () => setState(snapshot);
    listeners.add(onChange);
    onChange();
    void refresh(false);
    return () => {
      listeners.delete(onChange);
    };
  }, []);

  const recheck = useCallback(() => refresh(true), []);

  return {
    engines: state.engines,
    chrome: state.chrome,
    loaded: state.loaded,
    recheck,
  };
}
