import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useSyncExternalStore } from "react";
import {
  capabilityReady,
  getLocalCapabilities,
  type LocalCapabilities,
  type LocalCapabilityName,
  setLocalCapabilities,
  subscribeLocalCapabilities,
} from "@/lib/local-capabilities";

/** Edits close together share one read; events force a new one. */
const FRESH_MS = 2_000;

let inFlight: Promise<void> | null = null;
let loadedAt = 0;

function refresh(force: boolean): Promise<void> {
  if (!force && Date.now() - loadedAt < FRESH_MS) return Promise.resolve();
  if (inFlight) return inFlight;
  inFlight = invoke<LocalCapabilities>("get_local_capabilities")
    .then((capabilities) => {
      setLocalCapabilities(capabilities);
      loadedAt = Date.now();
    })
    .catch((error: unknown) => {
      // A community build whose backend predates the command, or any read
      // failure, leaves every gate closed: the snapshot stays "nothing is
      // claimed", never a stale `ready`.
      console.error("Failed to read local capabilities:", error);
    })
    .finally(() => {
      inFlight = null;
    });
  return inFlight;
}

/**
 * Force a fresh backend check and publish it. The settings page's "check now"
 * uses this; the event listeners and mount read use `get_local_capabilities`.
 */
export async function checkLocalCapabilities(): Promise<void> {
  try {
    const capabilities = await invoke<LocalCapabilities>(
      "check_local_capabilities",
    );
    setLocalCapabilities(capabilities);
    loadedAt = Date.now();
  } catch (error) {
    console.error("Failed to check local capabilities:", error);
  }
}

/**
 * The local capability snapshot, shared by every consumer.
 *
 * Re-read on mount, whenever settings save, and whenever the official account
 * changes: signing in turns the layer off server-side, signing out turns it
 * back on.
 */
export function useLocalCapabilities(): LocalCapabilities {
  const capabilities = useSyncExternalStore(
    subscribeLocalCapabilities,
    getLocalCapabilities,
    getLocalCapabilities,
  );

  useEffect(() => {
    void refresh(false);
    const offs = [
      listen("local-capabilities-changed", () => void refresh(true)),
      listen("cloud-auth-changed", () => void refresh(true)),
      listen("cloud-auth-expired", () => void refresh(true)),
    ];
    return () => {
      void Promise.all(offs).then((stops) => {
        for (const stop of stops) stop();
      });
    };
  }, []);

  return capabilities;
}

/** One gate answer: this local capability is ready on this install. */
export function useLocalCapabilityReady(name: LocalCapabilityName): boolean {
  return capabilityReady(useLocalCapabilities(), name);
}
