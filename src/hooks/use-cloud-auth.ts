import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useState } from "react";
import { setCommunityMode } from "@/lib/entitlements";
import type { CloudAuthState, CloudUser } from "@/types";

interface UseCloudAuthReturn {
  user: CloudUser | null;
  /** When this desktop signed in, as the backend recorded it. */
  loggedInAt: string | null;
  isLoggedIn: boolean;
  isLoading: boolean;
  /**
   * This build resolves signed-out capabilities as community mode: the local
   * feature set (docs/entitlement-gates.md). False on an upstream build.
   */
  communityMode: boolean;
  exchangeDeviceCode: (code: string) => Promise<CloudAuthState>;
  logout: () => Promise<void>;
  refreshProfile: () => Promise<CloudUser>;
}

export function useCloudAuth(): UseCloudAuthReturn {
  const [authState, setAuthState] = useState<CloudAuthState | null>(null);
  const [isLoading, setIsLoading] = useState(true);
  const [communityMode, setCommunityFlag] = useState(false);

  // Every entitlement consumer already mounts this hook, so the module flag
  // `getEntitlements` reads is configured here — once per consumer, before
  // its first post-load render — instead of in a second app-wide fetch.
  useEffect(() => {
    let cancelled = false;
    invoke<boolean>("get_community_mode")
      .then((enabled) => {
        setCommunityMode(enabled);
        if (!cancelled) setCommunityFlag(enabled);
      })
      .catch(() => {
        if (!cancelled) setCommunityFlag(false);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const loadUser = useCallback(async () => {
    try {
      const state = await invoke<CloudAuthState | null>("cloud_get_user");
      setAuthState(state);
    } catch (error) {
      console.error("Failed to load cloud auth state:", error);
      setAuthState(null);
    } finally {
      setIsLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadUser();

    const unlistenExpired = listen("cloud-auth-expired", () => {
      setAuthState(null);
    });

    const unlistenChanged = listen("cloud-auth-changed", () => {
      void loadUser();
    });

    return () => {
      void unlistenExpired.then((unlisten) => {
        unlisten();
      });
      void unlistenChanged.then((unlisten) => {
        unlisten();
      });
    };
  }, [loadUser]);

  const exchangeDeviceCode = useCallback(
    async (code: string): Promise<CloudAuthState> => {
      const state = await invoke<CloudAuthState>("cloud_exchange_device_code", {
        code,
      });
      setAuthState(state);
      return state;
    },
    [],
  );

  const logout = useCallback(async () => {
    await invoke("cloud_logout");
    setAuthState(null);
  }, []);

  const refreshProfile = useCallback(async (): Promise<CloudUser> => {
    const user = await invoke<CloudUser>("cloud_refresh_profile");
    setAuthState((prev) =>
      prev
        ? { ...prev, user }
        : { user, logged_in_at: new Date().toISOString() },
    );
    return user;
  }, []);

  return {
    user: authState?.user ?? null,
    loggedInAt: authState?.logged_in_at ?? null,
    isLoggedIn: authState !== null,
    isLoading,
    communityMode,
    exchangeDeviceCode,
    logout,
    refreshProfile,
  };
}
