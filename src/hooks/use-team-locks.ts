import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useState } from "react";
import type { ProfileLockInfo } from "@/types";

/** Fallback re-read while the window is visible, for locks taken or freed
 *  from another device (the local lease does not reach this app). */
const POLL_MS = 30_000;

export function useTeamLocks(currentUserId?: string) {
  const [locks, setLocks] = useState<ProfileLockInfo[]>([]);

  const fetchLocks = useCallback(async () => {
    try {
      const result = await invoke<ProfileLockInfo[]>("get_team_locks");
      setLocks(result);
    } catch {
      // Not connected to a team or not logged in
    }
  }, []);

  useEffect(() => {
    // A changed signed-in identity re-reads the list: a local member's id is
    // what lets `isProfileLocked` ignore their own lock.
    void currentUserId;
    void fetchLocks();

    const unlistenChanged = listen<{
      profileId: string | null;
      action: string;
    }>("profile-lock-changed", () => void fetchLocks());

    const pollWhenVisible = () => {
      if (document.visibilityState === "visible") void fetchLocks();
    };
    const timer = window.setInterval(pollWhenVisible, POLL_MS);
    document.addEventListener("visibilitychange", pollWhenVisible);

    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", pollWhenVisible);
      void unlistenChanged.then((fn) => {
        fn();
      });
    };
  }, [fetchLocks, currentUserId]);

  const isProfileLocked = useCallback(
    (profileId: string): boolean => {
      const lock = locks.find((l) => l.profileId === profileId);
      if (!lock) return false;
      if (currentUserId && lock.lockedBy === currentUserId) return false;
      return true;
    },
    [locks, currentUserId],
  );

  const getLockInfo = useCallback(
    (profileId: string): ProfileLockInfo | undefined => {
      return locks.find((l) => l.profileId === profileId);
    },
    [locks],
  );

  return { locks, isProfileLocked, getLockInfo, refetchLocks: fetchLocks };
}
