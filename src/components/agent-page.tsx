import { useCallback, useState } from "react";
import { useTranslation } from "react-i18next";
import { LuLogIn } from "react-icons/lu";
import {
  type AgentView,
  AgentWorkspace,
  type ChatSeed,
} from "@/components/agent-chat/workspace";
import { SetupPanel } from "@/components/agent-console-parts";
import { LocalAgentSetup } from "@/components/agent-local-setup";
import { AgentShell } from "@/components/agent-shell";
import { CommunityNotice } from "@/components/community-notice";
import {
  ConnectedAgentsNav,
  ConnectedAgentsPane,
  type ConsoleTab,
  useConnectedAgents,
} from "@/components/connected-agents";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { SoftFields } from "@/components/ui/field-variant";
import type { AgentConsole } from "@/hooks/use-agent-console";
import type { AgentAvailability } from "@/hooks/use-agent-tasks";
import { useCloudAuth } from "@/hooks/use-cloud-auth";
import { useLocalCapabilityReady } from "@/hooks/use-local-capabilities";
import {
  canUseScheduledAutomation,
  hasAgentIntegrations,
} from "@/lib/entitlements";
import type { BrowserProfile, CloudUser } from "@/types";

export type { AgentView };

interface AgentPageProps {
  isOpen: boolean;
  onClose: () => void;
  subPage?: boolean;
  /** The view asked for; null leaves the page on its default. */
  initialView: AgentView | null;
  /** Reports the person's own moves, so Mod+J toggles from where they are. */
  onViewChange?: (view: AgentView) => void;
  profiles: BrowserProfile[];
  cloudUser: CloudUser | null;
  agentConsole: AgentConsole;
  /** Opens Integrations on its remote tab. */
  onConnectAgent: () => void;
  onOpenAccount: () => void;
  /** Opens Settings, where the community install's switches and endpoints live. */
  onOpenSettings: () => void;
  agent: AgentAvailability;
  /**
   * Opens a new chat, from a profile's menu or the command palette, or a run
   * on the profiles table selection.
   */
  chatSeed: ChatSeed | null;
}

/**
 * The agent page. With the agent: chats first, and connected agents from the
 * sidebar. Without it: the console of agents connected over remote control.
 */
export function AgentPage({
  isOpen,
  onClose,
  subPage,
  initialView,
  onViewChange,
  profiles,
  cloudUser,
  agentConsole,
  onConnectAgent,
  onOpenAccount,
  onOpenSettings,
  agent,
  chatSeed,
}: AgentPageProps) {
  const { t } = useTranslation();
  const { communityMode } = useCloudAuth();
  const localScheduler = useLocalCapabilityReady("scheduler");
  // A community install's own relay is the remote-control face too; without
  // it, the console stays unreachable for a signed-out install.
  const localRemoteControl = useLocalCapabilityReady("remoteControl");
  // A local-only install has chats but no connected-agent console: the
  // console is the remote-control face, which a community build reaches
  // through its own wave. Stay on the chat view and do not offer it.
  const localOnly = agent.local && !agent.official;
  const fallback: AgentView = agent.entitled ? "chat" : "conversation";
  const asked = initialView ?? fallback;
  const [view, setView] = useState<AgentView>(asked);
  const [adopted, setAdopted] = useState(asked);
  if (adopted !== asked) {
    setAdopted(asked);
    setView(asked);
  }
  const changeView = useCallback(
    (next: AgentView) => {
      setView(next);
      onViewChange?.(next);
    },
    [onViewChange],
  );
  const consoleState = useConnectedAgents({
    enabled: isOpen && (cloudUser !== null || localRemoteControl),
    cloudUser,
    agentConsole,
  });
  const shownView: AgentView = localOnly
    ? "chat"
    : view === "chat" && !agent.entitled
      ? "conversation"
      : view;

  const body = () => {
    if (agent.entitled) {
      return (
        <AgentWorkspace
          enabled={isOpen}
          view={shownView}
          onViewChange={changeView}
          profiles={profiles}
          agentConsole={agentConsole}
          consoleState={consoleState}
          canSchedule={canUseScheduledAutomation(cloudUser) || localScheduler}
          integrations={agent.official && hasAgentIntegrations(cloudUser)}
          local={localOnly}
          seed={chatSeed}
          onConnectAgent={onConnectAgent}
          onOpenAccount={onOpenAccount}
          communityMode={communityMode}
          onOpenCommunity={onOpenSettings}
        />
      );
    }
    if (!cloudUser && !localRemoteControl) {
      return (
        <SetupPanel
          testId="agent-setup-signed-out"
          icon={<LuLogIn />}
          title={t(
            communityMode
              ? "community.agent.signedOutTitle"
              : "agent.setup.signedOutTitle",
          )}
          body={
            communityMode
              ? t("community.agent.signedOutBody")
              : t("agent.setup.signedOutBody")
          }
        >
          <CommunityNotice />
          <LocalAgentSetup onOpenSettings={onOpenSettings} />
          <Button
            size="sm"
            className="h-8 rounded-lg text-xs"
            data-testid="agent-setup-sign-in"
            onClick={communityMode ? onOpenSettings : onOpenAccount}
          >
            {t(
              communityMode
                ? "community.agent.signedOutAction"
                : "agent.setup.signedOutAction",
            )}
          </Button>
        </SetupPanel>
      );
    }
    const tab = shownView as ConsoleTab;
    return (
      <AgentShell
        label={t("agent.console.title")}
        sidebar={
          <ConnectedAgentsNav
            tab={tab}
            onTab={changeView}
            state={consoleState}
            agentConsole={agentConsole}
            onConnectAgent={onConnectAgent}
          />
        }
      >
        <ConnectedAgentsPane
          tab={tab}
          onTab={changeView}
          state={consoleState}
          agentConsole={agentConsole}
          profiles={profiles}
          onConnectAgent={onConnectAgent}
          onOpenAccount={onOpenAccount}
          communityMode={communityMode}
          onOpenCommunity={onOpenSettings}
        />
      </AgentShell>
    );
  };

  return (
    <Dialog open={isOpen} onOpenChange={onClose} subPage={subPage}>
      <DialogContent className="flex h-[85vh] max-w-[min(80rem,calc(100%-4rem))] flex-col">
        {!subPage && (
          <DialogTitle className="sr-only">{t("rail.agent")}</DialogTitle>
        )}
        <SoftFields>
          <div
            data-testid="agent-page"
            data-view={shownView}
            className="flex min-h-0 w-full flex-1 flex-col"
          >
            {body()}
          </div>
        </SoftFields>
      </DialogContent>
    </Dialog>
  );
}
