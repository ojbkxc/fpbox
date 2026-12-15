/**
 * The local identity layer of a community install, mirroring
 * `src-tauri/src/community_identity/types.rs`.
 *
 * This is deliberately separate from `@/lib/entitlements` and
 * `@/hooks/use-cloud-auth`: an official `CloudUser` is never rewritten into a
 * local identity, and the official feature contract is never extended. Local
 * team gates OR this layer against the official answer. Pure module state with
 * no Tauri import, so `community-identity.test.mjs` can exercise it in Node;
 * `use-community-identity.ts` owns the invoke and event plumbing.
 */

import type { LocalCapabilities } from "./local-capabilities";

/** The role names a local team member can hold. */
export type LocalTeamRole = "owner" | "admin" | "member" | "launcher";

/** A local account as its server's `/v1/auth/me` describes it. */
export interface LocalTeamIdentity {
  userId: string;
  email: string;
  name?: string | null;
  teamId: string;
  teamName: string;
  teamRole: string;
  groupIds: string[] | null;
  isOwner: boolean;
}

/** The team record the local identity service owns. */
export interface LocalTeam {
  id: string;
  name: string;
  ownerId?: string;
  role?: string | null;
  groupIds?: string[] | null;
  memberCount?: number | null;
}

export interface LocalIdentityHealth {
  /** Unix seconds this answer was taken. */
  checkedAt: number;
  /** The identity service answered. */
  reachable: boolean;
  /** The access token was accepted; null when it could not be judged. */
  authorized: boolean | null;
  /** Last failure as the `{"code":…}` envelope the UI translates. */
  lastError: string | null;
}

/** What the account and sync dialogs read for the local identity row. */
export interface LocalIdentityStatus {
  configured: boolean;
  baseUrl: string | null;
  loggedIn: boolean;
  user: LocalTeamIdentity | null;
  expiresAt: number | null;
  health: LocalIdentityHealth | null;
}

/** What the explicit local identity connection test answered. */
export interface LocalIdentityTest {
  configured: boolean;
  loggedIn: boolean;
  reachable: boolean;
  authorized: boolean | null;
  checkedAt: number;
  ms: number;
  /** Last failure as the `{"code":…}` envelope the UI translates. */
  error: string | null;
}

/** The answer before the backend has spoken: nothing is claimed. */
export const NONE_LOCAL_IDENTITY_STATUS: LocalIdentityStatus = {
  configured: false,
  baseUrl: null,
  loggedIn: false,
  user: null,
  expiresAt: null,
  health: null,
};

let snapshot: LocalIdentityStatus = NONE_LOCAL_IDENTITY_STATUS;
const listeners = new Set<() => void>();

export function getLocalIdentityStatus(): LocalIdentityStatus {
  return snapshot;
}

export function setLocalIdentityStatus(next: LocalIdentityStatus): void {
  snapshot = next;
  for (const listener of listeners) listener();
}

export function subscribeLocalIdentity(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/**
 * Whether the local identity plane is switched on and ready. Mirrors
 * `capabilityReady(capabilities, "team")` without a runtime import so the
 * helpers stay exercisable by the Node tests.
 */
export function localIdentitySelected(
  capabilities: LocalCapabilities,
): boolean {
  return capabilities.active && capabilities.team.state === "ready";
}

export function localRoleIsOwner(role: string | null | undefined): boolean {
  return role === "owner";
}

export function localRoleCanManage(role: string | null | undefined): boolean {
  return role === "owner" || role === "admin";
}

export function localRoleIsLauncher(role: string | null | undefined): boolean {
  return role === "launcher";
}

/** Whether the local session is the one the status names. */
export function localIdentityLoggedIn(status: LocalIdentityStatus): boolean {
  return status.loggedIn && status.user !== null;
}

/**
 * The local team this install is signed in to, or null. The backend already
 * folds the selection rules (community mode, the team switch, official sign-in
 * priority) into `loggedIn`, so the UI reads that answer rather than
 * re-deriving it.
 */
export function activeLocalTeam(
  status: LocalIdentityStatus,
): LocalTeamIdentity | null {
  return localIdentityLoggedIn(status) ? status.user : null;
}
