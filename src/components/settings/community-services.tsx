import type { TFunction } from "i18next";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  SegmentedControl,
  SettingBlock,
  SettingRow,
  SettingsCard,
} from "@/components/settings/settings-primitives";
import type {
  AppSettings,
  CommunityServiceMode,
  CommunityServicesSettings,
} from "@/components/settings/use-autosaved-settings";
import { AnimatedSwitch } from "@/components/ui/animated-switch";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { LocalBadge } from "@/components/ui/local-badge";
import { useCloudAuth } from "@/hooks/use-cloud-auth";
import {
  checkLocalCapabilities,
  useLocalCapabilities,
} from "@/hooks/use-local-capabilities";
import {
  type AgentLlmKeyStatus,
  clearAgentLlmApiKey,
  getAgentLlmKeyStatus,
  setAgentLlmApiKey,
  testAgentLlmConnection,
} from "@/lib/agent-llm";
import { translateBackendError } from "@/lib/backend-errors";
import {
  type CapabilityState,
  type LocalCapabilityName,
} from "@/lib/local-capabilities";
import {
  getLocalRelayStatus,
  type LocalRelayStatus,
  type LocalRelayTest,
  pairLocalRelay,
  testLocalRelay,
  unpairLocalRelay,
} from "@/lib/local-relay";
import { showErrorToast, showSuccessToast } from "@/lib/toast-utils";

const DEFAULTS: CommunityServicesSettings = {
  mode: "official",
  cookie_bot_local: false,
  // Mirrors `default_cookie_bot_headless()` in settings_manager.rs: a local
  // run that pops a browser window on top of whatever the user is doing is
  // the surprise, so the quiet default is the one the backend ships.
  cookie_bot_headless: true,
  agent_local: false,
  scheduler_local: false,
  remote_control_local: false,
  remote_session_local: false,
  team_local: false,
};

type SwitchField =
  | "cookie_bot_local"
  | "agent_local"
  | "scheduler_local"
  | "remote_control_local"
  | "remote_session_local"
  | "team_local";

type EndpointField =
  | "api_url"
  | "relay_url"
  | "auth_url"
  | "agent_llm_base_url"
  | "agent_llm_model";

const SWITCHES: Array<{ field: SwitchField; capability: LocalCapabilityName }> =
  [
    { field: "cookie_bot_local", capability: "cookieBot" },
    { field: "agent_local", capability: "agent" },
    { field: "scheduler_local", capability: "scheduler" },
    { field: "remote_control_local", capability: "remoteControl" },
    { field: "remote_session_local", capability: "remoteSession" },
    { field: "team_local", capability: "team" },
  ];

const ENDPOINTS: Array<{ field: EndpointField; labelKey: string }> = [
  { field: "api_url", labelKey: "community.services.apiUrl" },
  { field: "relay_url", labelKey: "community.services.relayUrl" },
  { field: "auth_url", labelKey: "community.services.authUrl" },
  {
    field: "agent_llm_base_url",
    labelKey: "community.services.agentLlmBaseUrl",
  },
  { field: "agent_llm_model", labelKey: "community.services.agentLlmModel" },
];

/** A degraded state with a code this screen can name gets its own sentence. */
const DEGRADED_ERROR_KEYS: Record<string, string> = {
  LOCAL_CAPABILITY_UNAVAILABLE: "community.capability.unavailable",
  LOCAL_RELAY_NO_HOST: "backendErrors.localRelayNoHost",
  LOCAL_RELAY_UNAUTHORIZED: "backendErrors.localRelayUnauthorized",
  LOCAL_RELAY_UNREACHABLE: "backendErrors.localRelayUnreachable",
  LOCAL_TEAM_NOT_CONFIGURED: "backendErrors.localTeamNotConfigured",
  LOCAL_TEAM_NOT_LOGGED_IN: "backendErrors.localTeamNotLoggedIn",
  LOCAL_TEAM_UNREACHABLE: "backendErrors.localTeamUnreachable",
  LOCAL_TEAM_NOT_READY: "backendErrors.localTeamNotReady",
};

/**
 * Readable names for the fields a local capability can report missing. Only
 * the relay and identity names are translated; every other wave's tokens stay
 * verbatim, as they always have.
 */
function missingFieldLabel(t: TFunction, field: string): string {
  switch (field) {
    case "relayUrl":
      return t("community.services.relayUrl");
    case "relayPairing":
      return t("community.services.relayPairingField");
    case "authUrl":
      return t("community.services.authUrl");
    case "localLogin":
      return t("community.services.localTeamLoginField");
    default:
      return field;
  }
}

function stateText(t: TFunction, state: CapabilityState): string {
  switch (state.state) {
    case "off":
      return t("community.capability.off");
    case "ready":
      return t("community.capability.ready");
    case "needsSetup":
      return t("community.capability.missing", {
        fields: state.missing
          .map((field) => missingFieldLabel(t, field))
          .join(", "),
      });
    case "degraded":
      return DEGRADED_ERROR_KEYS[state.code]
        ? t(DEGRADED_ERROR_KEYS[state.code])
        : t("community.capability.degraded");
    case "unreachable":
      return t("community.capability.unreachable");
  }
}

/**
 * The Community services section: where local services live, which local
 * capabilities are switched on, and what each one still needs. The switches
 * are not entitlements; only a `ready` capability opens a consumer gate, and
 * until a wave ships its implementation an enabled switch reads as degraded
 * with an honest explanation.
 */
export function CommunityServicesSettings({
  settings,
  update,
}: {
  settings: AppSettings;
  update: (patch: Partial<AppSettings>) => void;
}) {
  const { t } = useTranslation();
  const { user } = useCloudAuth();
  const capabilities = useLocalCapabilities();
  const [checking, setChecking] = useState(false);
  const services = settings.community_services ?? DEFAULTS;
  const signedIn = user !== null;

  // The model key never enters the settings draft: the backend seals it in its
  // own file and answers with a presence flag and the last four characters.
  const [keyStatus, setKeyStatus] = useState<AgentLlmKeyStatus | null>(null);
  const [keyDraft, setKeyDraft] = useState("");
  const [keyBusy, setKeyBusy] = useState<"save" | "clear" | "test" | null>(
    null,
  );
  const [keyTest, setKeyTest] = useState<
    | { ok: true; status: number | null; ms: number }
    | { ok: false; detail: string }
    | null
  >(null);

  // The relay card. Pairing answers with the stored status; the health answer
  // is a cache the backend refreshes on demand, so this card never probes the
  // relay by merely rendering.
  const [relayStatus, setRelayStatus] = useState<LocalRelayStatus | null>(null);
  const [pairCode, setPairCode] = useState("");
  const [deviceName, setDeviceName] = useState("");
  const [relayBusy, setRelayBusy] = useState<"pair" | "unpair" | "test" | null>(
    null,
  );
  const [relayTest, setRelayTest] = useState<LocalRelayTest | null>(null);

  useEffect(() => {
    let cancelled = false;
    getLocalRelayStatus()
      .then((status) => {
        if (!cancelled) setRelayStatus(status);
      })
      .catch((error: unknown) => {
        console.warn("Failed to read the relay pairing status:", error);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  // The relay address is autosaved after a short pause. Re-read the backend's
  // view once that pause has passed, so "configured" follows the draft instead
  // of the value from when the page opened.
  // biome-ignore lint/correctness/useExhaustiveDependencies: the address is the trigger
  useEffect(() => {
    let cancelled = false;
    const handle = setTimeout(() => {
      getLocalRelayStatus()
        .then((status) => {
          if (!cancelled) setRelayStatus(status);
        })
        .catch(() => {
          // The mount read already logged; a stale status is not worth a toast.
        });
    }, 500);
    return () => {
      cancelled = true;
      clearTimeout(handle);
    };
  }, [services.relay_url]);

  useEffect(() => {
    let cancelled = false;
    getAgentLlmKeyStatus()
      .then((status) => {
        if (!cancelled) setKeyStatus(status);
      })
      .catch((error: unknown) => {
        console.warn("Failed to read the agent API key status:", error);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const saveKey = async () => {
    const key = keyDraft.trim();
    if (!key) return;
    setKeyBusy("save");
    try {
      setKeyStatus(await setAgentLlmApiKey(key));
      setKeyDraft("");
      setKeyTest(null);
      showSuccessToast(t("community.services.agentLlmApiKeySaved"));
    } catch (error) {
      showErrorToast(translateBackendError(t, error));
    } finally {
      setKeyBusy(null);
    }
  };

  const removeKey = async () => {
    setKeyBusy("clear");
    try {
      setKeyStatus(await clearAgentLlmApiKey());
      setKeyDraft("");
      setKeyTest(null);
    } catch (error) {
      showErrorToast(translateBackendError(t, error));
    } finally {
      setKeyBusy(null);
    }
  };

  const testKey = async () => {
    setKeyBusy("test");
    setKeyTest(null);
    const started = performance.now();
    try {
      const result = await testAgentLlmConnection();
      setKeyTest({
        ok: true,
        status: result.status,
        ms: Math.round(performance.now() - started),
      });
    } catch (error) {
      setKeyTest({ ok: false, detail: translateBackendError(t, error) });
    } finally {
      setKeyBusy(null);
    }
  };

  const pairRelay = async () => {
    const code = pairCode.trim();
    if (!code) return;
    setRelayBusy("pair");
    try {
      setRelayStatus(await pairLocalRelay(code, deviceName));
      setRelayTest(null);
      setPairCode("");
      showSuccessToast(t("community.services.relayPaired"));
    } catch (error) {
      showErrorToast(translateBackendError(t, error));
    } finally {
      setRelayBusy(null);
    }
  };

  const unpairRelay = async () => {
    setRelayBusy("unpair");
    try {
      setRelayStatus(await unpairLocalRelay());
      setRelayTest(null);
      showSuccessToast(t("community.services.relayUnpaired"));
    } catch (error) {
      showErrorToast(translateBackendError(t, error));
    } finally {
      setRelayBusy(null);
    }
  };

  const testRelay = async () => {
    setRelayBusy("test");
    setRelayTest(null);
    try {
      const result = await testLocalRelay();
      setRelayTest(result);
      // The test also refreshes the cached health answer, so the status line
      // and the receipt cannot disagree after one click.
      setRelayStatus(await getLocalRelayStatus());
    } catch (error) {
      showErrorToast(translateBackendError(t, error));
    } finally {
      setRelayBusy(null);
    }
  };

  const relayHealth = relayStatus?.health ?? null;
  const relayStateText = !relayStatus
    ? null
    : !relayStatus.configured
      ? t("community.services.relayStatusUnconfigured")
      : !relayStatus.bound
        ? t("community.services.relayStatusNotPaired", {
            url: relayStatus.relayUrl ?? "",
          })
        : t("community.services.relayStatusPaired", {
            name: relayStatus.relayName ?? relayStatus.relayUrl ?? "",
          });
  const relayHostsText =
    relayHealth === null
      ? null
      : relayHealth.hosts === null
        ? t("community.services.relayHostsUnknown")
        : relayHealth.hosts === 0
          ? t("backendErrors.localRelayNoHost")
          : t("community.services.relayHosts", { count: relayHealth.hosts });
  const relayHealthText =
    relayHealth === null
      ? null
      : !relayHealth.reachable
        ? t("backendErrors.localRelayUnreachable")
        : relayHealth.authorized === false
          ? t("backendErrors.localRelayUnauthorized")
          : t("community.services.relayHealthOk");
  const testHostsText =
    relayTest === null
      ? null
      : relayTest.hosts === null
        ? t("community.services.relayHostsUnknown")
        : relayTest.hosts === 0
          ? t("backendErrors.localRelayNoHost")
          : t("community.services.relayHosts", { count: relayTest.hosts });

  const set = <K extends keyof CommunityServicesSettings>(
    field: K,
    value: CommunityServicesSettings[K],
  ) => {
    update({
      community_services: { ...services, [field]: value },
    });
  };

  return (
    <>
      <p className="px-1 text-xs leading-relaxed text-pretty text-muted-foreground">
        {t("community.services.description")}
      </p>
      <SettingsCard>
        <SettingRow
          label={t("community.services.mode")}
          description={
            signedIn
              ? t("community.services.signedIn")
              : t("community.services.modeDescription")
          }
        >
          <SegmentedControl<CommunityServiceMode>
            value={services.mode}
            onValueChange={(mode) => set("mode", mode)}
            label={t("community.services.mode")}
            options={[
              {
                value: "official",
                label: t("community.services.modeOfficial"),
              },
              {
                value: "selfhosted",
                label: t("community.services.modeSelfhosted"),
              },
              { value: "local", label: t("community.services.modeLocal") },
            ]}
          />
        </SettingRow>
        {ENDPOINTS.map(({ field, labelKey }) => (
          <SettingBlock
            key={field}
            label={t(labelKey)}
            description={t("community.services.endpointDescription")}
          >
            <Input
              variant="soft"
              value={services[field] ?? ""}
              disabled={signedIn}
              spellCheck={false}
              onChange={(event) => set(field, event.target.value)}
            />
          </SettingBlock>
        ))}
        <SettingBlock
          label={t("community.services.agentLlmApiKey")}
          description={t("community.services.agentLlmApiKeyDescription")}
        >
          <div className="flex flex-col gap-2">
            <Input
              type="password"
              variant="soft"
              value={keyDraft}
              disabled={signedIn || keyBusy !== null}
              autoComplete="off"
              spellCheck={false}
              placeholder={t("community.services.agentLlmApiKeyPlaceholder")}
              data-slot="agent-llm-key"
              onChange={(event) => setKeyDraft(event.target.value)}
            />
            <div className="flex flex-wrap items-center gap-2">
              <Button
                variant="soft"
                size="sm"
                disabled={signedIn || keyBusy !== null || !keyDraft.trim()}
                data-slot="agent-llm-key-save"
                onClick={() => void saveKey()}
              >
                {t("community.services.agentLlmApiKeySave")}
              </Button>
              {keyStatus?.present && (
                <Button
                  variant="link"
                  size="sm"
                  disabled={signedIn || keyBusy !== null}
                  data-slot="agent-llm-key-clear"
                  onClick={() => void removeKey()}
                >
                  {t("community.services.agentLlmApiKeyClear")}
                </Button>
              )}
              <Button
                variant="soft"
                size="sm"
                disabled={signedIn || keyBusy !== null}
                data-slot="agent-llm-test"
                onClick={() => void testKey()}
              >
                {keyBusy === "test"
                  ? t("community.services.agentLlmTestRunning")
                  : t("community.services.agentLlmTest")}
              </Button>
            </div>
            {keyStatus?.present && keyStatus.hint && (
              <p
                data-slot="agent-llm-key-status"
                className="text-xs text-muted-foreground"
              >
                {t("community.services.agentLlmApiKeyConfigured", {
                  hint: keyStatus.hint,
                })}
              </p>
            )}
            {keyTest && (
              <p
                data-slot="agent-llm-test-result"
                className={
                  keyTest.ok
                    ? "text-xs text-muted-foreground"
                    : "text-xs text-destructive-text"
                }
              >
                {keyTest.ok
                  ? t("community.services.agentLlmTestOk", {
                      status: keyTest.status ?? "—",
                      ms: keyTest.ms,
                    })
                  : t("community.services.agentLlmTestFailed", {
                      detail: keyTest.detail,
                    })}
              </p>
            )}
          </div>
        </SettingBlock>
      </SettingsCard>

      <SettingsCard>
        <SettingRow
          slot="local-relay-title"
          label={
            <span className="flex items-center gap-2">
              {t("community.services.relayTitle")}
              {relayStatus?.bound && <LocalBadge />}
            </span>
          }
          description={t("community.services.relayDescription")}
        >
          <span
            data-slot="local-relay-state"
            className="max-w-64 text-right text-xs text-muted-foreground"
          >
            {relayStateText}
          </span>
        </SettingRow>
        <SettingBlock label={t("community.services.relayCode")}>
          <div className="flex flex-col gap-2">
            <Input
              variant="soft"
              value={pairCode}
              disabled={signedIn || relayBusy !== null}
              autoComplete="off"
              spellCheck={false}
              aria-label={t("community.services.relayCode")}
              placeholder={t("community.services.relayCodePlaceholder")}
              data-slot="local-relay-code"
              onChange={(event) => setPairCode(event.target.value)}
            />
            <Input
              variant="soft"
              value={deviceName}
              disabled={signedIn || relayBusy !== null}
              autoComplete="off"
              spellCheck={false}
              aria-label={t("community.services.relayDeviceName")}
              placeholder={t("community.services.relayDeviceNamePlaceholder")}
              data-slot="local-relay-device-name"
              onChange={(event) => setDeviceName(event.target.value)}
            />
            <div className="flex flex-wrap items-center gap-2">
              <Button
                variant="soft"
                size="sm"
                disabled={
                  signedIn ||
                  relayBusy !== null ||
                  !relayStatus?.configured ||
                  !pairCode.trim()
                }
                data-slot="local-relay-pair"
                onClick={() => void pairRelay()}
              >
                {relayBusy === "pair"
                  ? t("community.services.relayPairing")
                  : t("community.services.relayPair")}
              </Button>
              {relayStatus?.bound && (
                <Button
                  variant="link"
                  size="sm"
                  disabled={signedIn || relayBusy !== null}
                  data-slot="local-relay-unpair"
                  onClick={() => void unpairRelay()}
                >
                  {t("community.services.relayUnpair")}
                </Button>
              )}
              <Button
                variant="soft"
                size="sm"
                disabled={
                  signedIn || relayBusy !== null || !relayStatus?.configured
                }
                data-slot="local-relay-test"
                onClick={() => void testRelay()}
              >
                {relayBusy === "test"
                  ? t("community.services.relayTesting")
                  : t("community.services.relayTest")}
              </Button>
            </div>
            {relayStatus?.bound && relayHealthText && (
              <p
                data-slot="local-relay-health"
                className={
                  relayHealth?.reachable && relayHealth.authorized !== false
                    ? "text-xs text-muted-foreground"
                    : "text-xs text-destructive-text"
                }
              >
                {relayHealthText}
                {relayHealth?.reachable &&
                  relayHealth.authorized !== false &&
                  relayHostsText && <> · {relayHostsText}</>}
              </p>
            )}
            {relayTest && (
              <p
                data-slot="local-relay-test-result"
                className={
                  relayTest.reachable && relayTest.authorized !== false
                    ? "text-xs text-muted-foreground"
                    : "text-xs text-destructive-text"
                }
              >
                {relayTest.reachable && relayTest.authorized !== false
                  ? [t("community.services.relayTestOk", { ms: relayTest.ms })]
                      .concat(testHostsText ? [testHostsText] : [])
                      .join(" · ")
                  : t("community.services.relayTestFailed", {
                      detail: relayTest.error
                        ? translateBackendError(t, relayTest.error)
                        : t("backendErrors.localRelayUnreachable"),
                    })}
              </p>
            )}
          </div>
        </SettingBlock>
      </SettingsCard>

      <SettingsCard>
        <SettingRow
          label={t("community.services.check")}
          description={t("community.services.checkDescription")}
        >
          <Button
            variant="soft"
            size="sm"
            disabled={checking || signedIn}
            onClick={() => {
              setChecking(true);
              void checkLocalCapabilities().finally(() => setChecking(false));
            }}
          >
            {t("community.services.check")}
          </Button>
        </SettingRow>
        {SWITCHES.map(({ field, capability }) => (
          <SettingRow
            key={field}
            htmlFor={`community-${field}`}
            label={t(`community.local.${capability}`)}
            description={
              <span data-slot="community-capability-state">
                {stateText(t, capabilities[capability])}
              </span>
            }
          >
            <AnimatedSwitch
              id={`community-${field}`}
              checked={services[field]}
              disabled={signedIn}
              onCheckedChange={(checked) => set(field, checked)}
            />
          </SettingRow>
        ))}
        <SettingRow
          htmlFor="community-cookie_bot_headless"
          label={t("community.services.cookieBotHeadless")}
          description={t("community.services.cookieBotHeadlessDescription")}
        >
          <AnimatedSwitch
            id="community-cookie_bot_headless"
            checked={services.cookie_bot_headless}
            disabled={signedIn || !services.cookie_bot_local}
            onCheckedChange={(checked) => set("cookie_bot_headless", checked)}
          />
        </SettingRow>
      </SettingsCard>
    </>
  );
}
