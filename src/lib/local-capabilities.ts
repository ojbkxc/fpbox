/**
 * The local capability layer of a community install, mirroring
 * `src-tauri/src/local_capabilities.rs`.
 *
 * This is deliberately separate from `@/lib/entitlements`: the official
 * `Entitlements` contract is never extended with local switches, and no
 * consumer writes a local answer into a `CloudUser`. Gates OR the two layers:
 * `官方判定 || capabilityReady(caps, name)`. Only `ready` opens a gate.
 *
 * Pure module state with no Tauri import, so `local-capabilities.test.mjs`
 * can exercise it in Node. `use-local-capabilities.ts` owns the invoke and
 * event plumbing.
 */

export type CommunityServiceMode = "official" | "selfhosted" | "local";

export type CapabilityState =
  | { state: "off" }
  | { state: "ready"; detail?: string }
  | { state: "needsSetup"; missing: string[] }
  | { state: "degraded"; code: string; detail: string }
  | { state: "unreachable"; detail: string };

export type LocalCapabilityName =
  | "cookieBot"
  | "agent"
  | "scheduler"
  | "remoteControl"
  | "remoteSession"
  | "team";

export interface LocalCapabilities {
  /** Community mode on and no Donut account signed in. */
  active: boolean;
  mode: CommunityServiceMode;
  cookieBot: CapabilityState;
  agent: CapabilityState;
  scheduler: CapabilityState;
  remoteControl: CapabilityState;
  remoteSession: CapabilityState;
  team: CapabilityState;
  /** Unix seconds the backend computed this snapshot. */
  checkedAt: number;
}

export const LOCAL_CAPABILITY_NAMES: readonly LocalCapabilityName[] = [
  "cookieBot",
  "agent",
  "scheduler",
  "remoteControl",
  "remoteSession",
  "team",
];

const OFF: CapabilityState = { state: "off" };

/** The answer before the backend has spoken: nothing is claimed. */
export const NONE_LOCAL_CAPABILITIES: LocalCapabilities = {
  active: false,
  mode: "official",
  cookieBot: OFF,
  agent: OFF,
  scheduler: OFF,
  remoteControl: OFF,
  remoteSession: OFF,
  team: OFF,
  checkedAt: 0,
};

let snapshot: LocalCapabilities = NONE_LOCAL_CAPABILITIES;
const listeners = new Set<() => void>();

export function getLocalCapabilities(): LocalCapabilities {
  return snapshot;
}

export function setLocalCapabilities(next: LocalCapabilities): void {
  snapshot = next;
  for (const listener of listeners) listener();
}

export function subscribeLocalCapabilities(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Whether this capability is implemented, configured and healthy right now. */
export function capabilityReady(
  capabilities: LocalCapabilities,
  name: LocalCapabilityName,
): boolean {
  return capabilities.active && capabilities[name].state === "ready";
}

/** One capability's state, for a page that wants to explain why it is shut. */
export function localCapability(
  capabilities: LocalCapabilities,
  name: LocalCapabilityName,
): CapabilityState {
  return capabilities[name];
}
