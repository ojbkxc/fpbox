import type { TFunction } from "i18next";
import { useState } from "react";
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
import { useCloudAuth } from "@/hooks/use-cloud-auth";
import {
  checkLocalCapabilities,
  useLocalCapabilities,
} from "@/hooks/use-local-capabilities";
import {
  type CapabilityState,
  type LocalCapabilityName,
} from "@/lib/local-capabilities";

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

function stateText(t: TFunction, state: CapabilityState): string {
  switch (state.state) {
    case "off":
      return t("community.capability.off");
    case "ready":
      return t("community.capability.ready");
    case "needsSetup":
      return t("community.capability.missing", {
        fields: state.missing.join(", "),
      });
    case "degraded":
      return state.code === "LOCAL_CAPABILITY_UNAVAILABLE"
        ? t("community.capability.unavailable")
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
