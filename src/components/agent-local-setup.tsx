import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import {
  checkLocalCapabilities,
  useLocalCapabilities,
} from "@/hooks/use-local-capabilities";

/**
 * Why the local agent is not usable yet, shown on the signed-out panel of a
 * community install. It reads the same snapshot as every other local gate,
 * so it cannot disagree with the switches in Community services; a `ready`
 * state renders nothing because the workspace would already be open.
 */
export function LocalAgentSetup({
  onOpenSettings,
}: {
  onOpenSettings: () => void;
}) {
  const { t } = useTranslation();
  const capabilities = useLocalCapabilities();
  const [checking, setChecking] = useState(false);

  if (!capabilities.active) return null;
  const state = capabilities.agent;
  if (state.state === "ready") return null;

  const fields =
    state.state === "needsSetup"
      ? state.missing
          .map((field) =>
            t(`agent.local.missing.${field}`, { defaultValue: field }),
          )
          .join(", ")
      : "";

  return (
    <div
      data-slot="local-agent-setup"
      className="flex max-w-md flex-col items-center gap-2 rounded-xl bg-foreground/5 px-3 py-2.5"
    >
      <p className="text-xs font-medium text-foreground">
        {t("agent.local.title")}
      </p>
      <p className="text-xs leading-relaxed text-pretty text-muted-foreground">
        {state.state === "off" && t("agent.local.switchedOff")}
        {state.state === "needsSetup" && t("agent.local.setupBody", { fields })}
        {state.state === "degraded" &&
          t("agent.local.degraded", { detail: state.detail })}
        {state.state === "unreachable" &&
          t("agent.local.unreachable", { detail: state.detail })}
      </p>
      <div className="flex items-center gap-2">
        <Button
          type="button"
          variant="soft"
          size="sm"
          disabled={checking}
          data-slot="local-agent-check"
          className="h-7 rounded-lg text-xs"
          onClick={() => {
            setChecking(true);
            void checkLocalCapabilities().finally(() => {
              setChecking(false);
            });
          }}
        >
          {checking ? t("agent.local.checking") : t("agent.local.check")}
        </Button>
        <Button
          type="button"
          variant="link"
          size="sm"
          data-slot="local-agent-open-settings"
          className="h-7 text-xs"
          onClick={onOpenSettings}
        >
          {t("agent.local.openSettings")}
        </Button>
      </div>
    </div>
  );
}
