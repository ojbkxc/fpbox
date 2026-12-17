import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useSyncExternalStore } from "react";
import {
  getLocalIdentityStatus,
  type LocalIdentityStatus,
  type LocalIdentityTest,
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
 * Re-read on mount, on every local identity change/expiry, on a capability
 * snapshot change (settings that select the plane or set its address), and
 * whenever the official account changes: official sign-in takes priority and
 * turns the local plane dormant.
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
      // Settings that select the local identity plane or name its base also
      // change what the backend's status answers.
      listen(
        "local-capabilities-changed",
        () => void refreshLocalIdentity(true),
      ),
    ];
    return () => {
      void Promise.all(offs).then((stops) => {
        for (const stop of stops) stop();
      });
    };
  }, []);

  return status;
}

/**
 * Sign in to this install's own team service. Every mutation answers the new
 * status, which replaces the shared snapshot right away; the backend also
 * emits a change event, so other surfaces re-read it.
 */
export async function localIdentityLogin(
  email: string,
  password: string,
  deviceName?: string,
): Promise<LocalIdentityStatus> {
  const status = await invoke<LocalIdentityStatus>("local_identity_login", {
    email,
    password,
    deviceName: deviceName ?? null,
  });
  setLocalIdentityStatus(status);
  return status;
}

/** Create the first owner and team on a fresh identity service. */
export async function localIdentityBootstrap(
  email: string,
  password: string,
  options: {
    name?: string;
    teamName?: string;
    setupToken?: string;
    deviceName?: string;
  } = {},
): Promise<LocalIdentityStatus> {
  const status = await invoke<LocalIdentityStatus>("local_identity_bootstrap", {
    email,
    password,
    name: options.name ?? null,
    teamName: options.teamName ?? null,
    setupToken: options.setupToken ?? null,
    deviceName: options.deviceName ?? null,
  });
  setLocalIdentityStatus(status);
  return status;
}

/** Redeem a team invite: creates the member account and signs it in. */
export async function localIdentityAcceptInvite(
  inviteToken: string,
  email: string,
  password: string,
  options: { name?: string; deviceName?: string } = {},
): Promise<LocalIdentityStatus> {
  const status = await invoke<LocalIdentityStatus>(
    "local_identity_accept_invite",
    {
      inviteToken,
      email,
      password,
      name: options.name ?? null,
      deviceName: options.deviceName ?? null,
    },
  );
  setLocalIdentityStatus(status);
  return status;
}

/** Rotate the local session tokens now. */
export async function localIdentityRefresh(): Promise<LocalIdentityStatus> {
  const status = await invoke<LocalIdentityStatus>("local_identity_refresh");
  setLocalIdentityStatus(status);
  return status;
}

/**
 * Change the signed-in account's password. The service revokes every session
 * of the account, so the backend signs this device back in with the new
 * password before it answers.
 */
export async function localIdentityChangePassword(
  currentPassword: string,
  newPassword: string,
): Promise<LocalIdentityStatus> {
  const status = await invoke<LocalIdentityStatus>(
    "local_identity_change_password",
    { currentPassword, newPassword },
  );
  setLocalIdentityStatus(status);
  return status;
}

/** Sign out and forget the sealed local session. */
export async function localIdentityLogout(): Promise<LocalIdentityStatus> {
  const status = await invoke<LocalIdentityStatus>("local_identity_logout");
  setLocalIdentityStatus(status);
  return status;
}

/** Probe the configured identity service once and answer a receipt. */
export function localIdentityTest(): Promise<LocalIdentityTest> {
  return invoke<LocalIdentityTest>("local_identity_test");
}
