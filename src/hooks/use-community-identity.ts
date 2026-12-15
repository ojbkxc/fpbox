import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useSyncExternalStore } from "react";
import {
  getLocalIdentityStatus,
  type LocalIdentityStatus,
  setLocalIdentityStatus,
  subscribeLocalIdentity,
} from "@/lib/community-identity";

/** Edits close together share one read; events force a new one. */
const FRESH_MS = 2_000;

let inFlight: Promise<void> | null = null;
let loadedAt = 0;

/** Re-read the local identity status from the backend. */
export function refreshLocalIdentity(force: boolean): Promise<void> {
  if (!force && Date.now() - loadedAt < FRESH_MS) return Promise.resolve();
  if (inFlight) return inFlight;
  inFlight = invoke<LocalIdentityStatus>("local_identity_status")
    .then((status) => {
      setLocalIdentityStatus(status);
      loadedAt = Date.now();
    })
    .catch((error: unknown) => {
      // A backend without the command or any read failure leaves the status
      // closed: nothing local is claimed until the backend speaks.
      console.error("Failed to read the local identity status:", error);
    })
    .finally(() => {
      inFlight = null;
    });
  return inFlight;
}

/**
 * The local identity status, shared by the account and sync dialogs.
 *
 * Re-read on mount, on every local identity change/expiry, and whenever the
 * official account changes: official sign-in takes priority and turns the
 * local plane dormant.
 */
export function useCommunityIdentity(): LocalIdentityStatus {
  const status = useSyncExternalStore(
    subscribeLocalIdentity,
    getLocalIdentityStatus,
    getLocalIdentityStatus,
  );

  useEffect(() => {
    void refreshLocalIdentity(false);
    const offs = [
      listen(
        "community-identity-changed",
        () => void refreshLocalIdentity(true),
      ),
      listen(
        "community-identity-expired",
        () => void refreshLocalIdentity(true),
      ),
      listen("cloud-auth-changed", () => void refreshLocalIdentity(true)),
      listen("cloud-auth-expired", () => void refreshLocalIdentity(true)),
    ];
    return () => {
      void Promise.all(offs).then((stops) => {
        for (const stop of stops) stop();
      });
    };
  }, []);

  return status;
}
