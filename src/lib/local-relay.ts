import { invoke } from "@tauri-apps/api/core";

/**
 * This install's own relay, as the backend reports it.
 *
 * Mirrors `src-tauri/src/local_relay/pair.rs` (`RelayPairingStatus`,
 * `RelayTest`) and `health.rs` (`RelayHealth`). The bearer never crosses this
 * boundary: pairing answers with the stored status, and every call the relay
 * refuses arrives as a `{"code":…}` envelope the UI translates.
 */
export interface LocalRelayHealth {
  /** Unix seconds this answer was taken. */
  checkedAt: number;
  reachable: boolean;
  /** `null` when the authenticated read could not say. */
  authorized: boolean | null;
  httpStatus: number | null;
  hostsStatus: number | null;
  protocol: string | null;
  hosts: number | null;
  /** Last failure as the `{"code":…}` envelope `translateBackendError` reads. */
  lastError: string | null;
}

export interface LocalRelayStatus {
  /** A relay address is stored in the community settings. */
  configured: boolean;
  /** A binding for that exact relay is sealed on disk. */
  bound: boolean;
  relayUrl: string | null;
  relayName: string | null;
  deviceName: string | null;
  deviceId: string | null;
  role: string | null;
  protocol: string | null;
  pairedAt: number | null;
  health: LocalRelayHealth | null;
}

/** What one explicit connection test answered; a receipt, not stored state. */
export interface LocalRelayTest {
  configured: boolean;
  bound: boolean;
  reachable: boolean;
  authorized: boolean | null;
  httpStatus: number | null;
  hostsStatus: number | null;
  protocol: string | null;
  hosts: number | null;
  relayName: string | null;
  checkedAt: number;
  ms: number;
  error: string | null;
}

/** What this install is paired with, plus the cached health answer. */
export function getLocalRelayStatus(): Promise<LocalRelayStatus> {
  return invoke<LocalRelayStatus>("local_relay_status");
}

/**
 * Redeem a one-time code from the relay's admin page. Rejects with
 * `LOCAL_RELAY_PAIRING_REFUSED` / `LOCAL_RELAY_UNREACHABLE` and leaves any
 * previous binding untouched.
 */
export function pairLocalRelay(
  code: string,
  name?: string,
): Promise<LocalRelayStatus> {
  return invoke<LocalRelayStatus>("local_relay_pair", {
    code,
    name: name?.trim() ? name.trim() : null,
  });
}

/** Forget the sealed binding and the cached health answer. */
export function unpairLocalRelay(): Promise<LocalRelayStatus> {
  return invoke<LocalRelayStatus>("local_relay_unpair");
}

/** Probe the relay once; the settings card renders the receipt. */
export function testLocalRelay(): Promise<LocalRelayTest> {
  return invoke<LocalRelayTest>("local_relay_test");
}
