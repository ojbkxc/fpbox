import type { CloudUser, Entitlements } from "@/types";
import type { LocalTeamIdentity } from "./community-identity";

const DEFAULT_REQUESTS_PER_HOUR = 100;

/** A local team seat the backend has signed this install in to. */
function hasLocalTeam(
  team: LocalTeamIdentity | null | undefined,
): team is LocalTeamIdentity {
  return Boolean(team?.teamId && team?.teamRole);
}

interface Capabilities {
  browserAutomation: boolean;
  crossOsFingerprints: boolean;
  cloudBackup: boolean;
  teamCollaboration: boolean;
  cookieBot: boolean;
  remoteInteractive: boolean;
  remoteControl: boolean;
  scheduledAutomation: boolean;
}

const NONE: Entitlements = {
  active: false,
  browserAutomation: false,
  crossOsFingerprints: false,
  cloudBackup: false,
  teamCollaboration: false,
  cookieBot: false,
  remoteInteractive: false,
  remoteControl: false,
  scheduledAutomation: false,
  agent: false,
  profileLimit: 0,
  requestsPerHour: 0,
  remoteBrowserHours: 0,
};

/**
 * What a signed-out install works with in community mode (docs/entitlement-gates.md).
 * Mirrors `community_entitlements()` in `src-tauri/src/cloud_auth.rs`: every
 * capability this app implements locally, and nothing that needs Donut's own
 * infrastructure. Keep the two in sync.
 */
const COMMUNITY: Entitlements = {
  active: true,
  browserAutomation: true,
  crossOsFingerprints: false,
  cloudBackup: false,
  teamCollaboration: false,
  cookieBot: false,
  remoteInteractive: false,
  remoteControl: false,
  scheduledAutomation: false,
  agent: false,
  profileLimit: 0,
  requestsPerHour: 100,
  remoteBrowserHours: 0,
};

/**
 * Community mode, as the backend reports it (`get_community_mode`). Off until
 * the app has heard back, so an upstream build — where the backend answers
 * `false` — never renders the community set even for one frame.
 */
let communityMode = false;

/** Called once per app load by `useCloudAuth`; see `getEntitlements`. */
export function setCommunityMode(enabled: boolean): void {
  communityMode = enabled;
}

/** Whether this install resolves signed-out capabilities as community mode. */
export function isCommunityMode(): boolean {
  return communityMode;
}

// Mirror of the plan capability matrix the API resolves. Keep in sync — a new
// plan must be declared here too, or it falls back to DEFAULT_PAID.
const PLAN_CAPABILITIES: Record<string, Capabilities> = {
  // Solo pays for a nightly bot and MCP without browser automation.
  solo: {
    browserAutomation: false,
    crossOsFingerprints: false,
    cloudBackup: true,
    teamCollaboration: false,
    cookieBot: true,
    remoteInteractive: false,
    remoteControl: true,
    scheduledAutomation: true,
  },
  pro: {
    browserAutomation: true,
    crossOsFingerprints: true,
    cloudBackup: true,
    teamCollaboration: false,
    cookieBot: true,
    remoteInteractive: true,
    remoteControl: true,
    scheduledAutomation: true,
  },
  team: {
    browserAutomation: true,
    crossOsFingerprints: true,
    cloudBackup: true,
    teamCollaboration: true,
    cookieBot: true,
    remoteInteractive: true,
    remoteControl: true,
    scheduledAutomation: true,
  },
  enterprise: {
    browserAutomation: true,
    crossOsFingerprints: true,
    cloudBackup: true,
    teamCollaboration: true,
    cookieBot: true,
    remoteInteractive: true,
    remoteControl: true,
    scheduledAutomation: true,
  },
};

// Unknown paid plan -> pro-level (never team), the conservative reading.
// remoteControl is the one exception and is withheld: an unrecognised plan
// string must not open an internet-facing hook into this machine.
const DEFAULT_PAID: Capabilities = {
  browserAutomation: true,
  crossOsFingerprints: true,
  cloudBackup: true,
  teamCollaboration: false,
  cookieBot: true,
  remoteInteractive: true,
  remoteControl: false,
  scheduledAutomation: false,
};

/**
 * The user's effective entitlements. Prefers the backend-resolved object the
 * desktop attaches to CloudUser; only falls back to deriving from the plan
 * fields when it's missing (older cached state). The fallback mirrors the
 * capability matrix the API resolves.
 */
export function getEntitlements(
  user: CloudUser | null | undefined,
): Entitlements {
  if (user?.entitlements) {
    const server = user.entitlements;
    // A backend (or a cached login) older than the current release omits these
    // keys. Reading them as `undefined` would hide a paid feature from a paying
    // customer with nothing logged anywhere, so resolve them here — the one
    // place every caller already goes through.
    //
    // Both absent flags fall back to `browserAutomation`, which is what they
    // were derived from before solo existed: on every plan a pre-solo backend
    // knows about, automation implied both the bot and interactive remote
    // control. A solo user never hits this branch — the backend that can put
    // them on solo is by definition new enough to send both keys.
    //
    // `remoteBrowserHours` stays 0 because the spendable figure is whatever
    // `get_remote_hours_quota` reports, never a client guess.
    return {
      ...server,
      cookieBot: server.cookieBot ?? server.browserAutomation,
      remoteInteractive: server.remoteInteractive ?? server.browserAutomation,
      // Not back-filled from anything. A backend too old to send this key is a
      // backend with no remote-control endpoint to be entitled to, so `false`
      // is the true answer rather than a conservative guess.
      remoteControl: server.remoteControl ?? false,
      scheduledAutomation: server.scheduledAutomation ?? false,
      agent: server.agent ?? false,
      remoteBrowserHours: server.remoteBrowserHours ?? 0,
    };
  }
  if (!user) return communityMode ? COMMUNITY : NONE;

  const active =
    user.plan !== "free" &&
    (user.subscriptionStatus === "active" || user.planPeriod === "lifetime");
  if (!active) return NONE;

  const caps = PLAN_CAPABILITIES[user.plan] ?? DEFAULT_PAID;
  return {
    active: true,
    browserAutomation: caps.browserAutomation,
    crossOsFingerprints: caps.crossOsFingerprints,
    cloudBackup: caps.cloudBackup,
    teamCollaboration: caps.teamCollaboration,
    cookieBot: caps.cookieBot,
    remoteInteractive: caps.remoteInteractive,
    remoteControl: caps.remoteControl,
    scheduledAutomation: caps.scheduledAutomation,
    // A hidden rollout flag: only the server grants it, never the plan.
    agent: false,
    profileLimit: user.profileLimit,
    requestsPerHour: caps.browserAutomation ? DEFAULT_REQUESTS_PER_HOUR : 0,
    remoteBrowserHours: 0,
  };
}

/**
 * The plan this account is served under. A team member's own `plan` is
 * `"free"` (the owner pays) while the backend resolves `effectivePlan` to the
 * owner's tier. The login response and an older backend omit the key, and then
 * the row's own plan is the only answer there is. Every "what plan is this?"
 * label or gate goes through here; billing surfaces keep reading `plan`,
 * because a seat has no subscription of its own.
 */
export function effectivePlanOf(user: CloudUser | null | undefined): string {
  return user?.effectivePlan ?? user?.plan ?? "free";
}

/**
 * Whether this user may enrol profiles in Cookie Bot. Every gate in the UI
 * goes through here so a plan change is one edit, and so the Pro badge and the
 * control it guards can never disagree.
 */
/** Recipes on a schedule: Solo, Pro, Team and Enterprise. */
export function canUseScheduledAutomation(
  user: CloudUser | null | undefined,
): boolean {
  const entitlements = getEntitlements(user);
  return entitlements.active && entitlements.scheduledAutomation;
}

/**
 * Whether the account has the agent rollout flag. Any plan, including free;
 * signed out is never.
 */
export function hasAgentAccess(user: CloudUser | null | undefined): boolean {
  if (!user) return false;
  return getEntitlements(user).agent;
}

/** Agent webhooks and result subscriptions: a rollout flag on top of the agent. */
export function hasAgentIntegrations(
  user: CloudUser | null | undefined,
): boolean {
  if (!user) return false;
  const entitlements = getEntitlements(user);
  return entitlements.agent && entitlements.agentIntegrations === true;
}

export function canUseCookieBot(user: CloudUser | null | undefined): boolean {
  const entitlements = getEntitlements(user);
  return entitlements.active && entitlements.cookieBot;
}

/**
 * Whether this user may drive this desktop from donutbrowser.com.
 *
 * The bridge itself does not read this, the server decides who may send work,
 * and a cached entitlement that is a refresh cycle out of date must not be what
 * refuses a customer their own machine. This is what the UI reads to explain
 * WHY a connected desktop cannot be driven.
 */
export function canUseRemoteControl(
  user: CloudUser | null | undefined,
): boolean {
  const entitlements = getEntitlements(user);
  return entitlements.active && entitlements.remoteControl;
}

/**
 * Only a team owner sees per-member attribution. An admin can change team
 * settings but the pooled spend is the owner's bill.
 */
export function isTeamOwner(
  user: CloudUser | null | undefined,
  localTeam?: LocalTeamIdentity | null,
): boolean {
  return (
    (getEntitlements(user).teamCollaboration &&
      user?.teamRole === "owner" &&
      Boolean(user.teamId)) ||
    (hasLocalTeam(localTeam) && localTeam.teamRole === "owner")
  );
}

/**
 * A team seat that may open the team's profiles and keep what a session
 * changes, but not change the team's profiles, proxies or groups.
 */
export function isTeamLauncher(
  user: CloudUser | null | undefined,
  localTeam?: LocalTeamIdentity | null,
): boolean {
  return (
    (Boolean(user?.teamId) && user?.teamRole === "launcher") ||
    (hasLocalTeam(localTeam) && localTeam.teamRole === "launcher")
  );
}

/** Owners and admins read the team's activity log. The cloud checks again. */
export function canViewTeamActivity(
  user: CloudUser | null | undefined,
  localTeam?: LocalTeamIdentity | null,
): boolean {
  return (
    (getEntitlements(user).teamCollaboration &&
      Boolean(user?.teamId) &&
      (user?.teamRole === "owner" || user?.teamRole === "admin")) ||
    (hasLocalTeam(localTeam) &&
      (localTeam.teamRole === "owner" || localTeam.teamRole === "admin"))
  );
}

/**
 * Whether this account may turn on end-to-end encryption. The official rule
 * is unchanged: a team plan's non-owner member cannot. A local team mirrors
 * the backend's own owner check (`TEAM_OWNER_ONLY`): only its owner can.
 * Official sign-in takes priority because the local plane is dormant then.
 */
export function canUseTeamEncryption(
  user: CloudUser | null | undefined,
  localTeam?: LocalTeamIdentity | null,
): boolean {
  if (user) {
    return effectivePlanOf(user) !== "team" || user.teamRole === "owner";
  }
  if (hasLocalTeam(localTeam)) {
    return localTeam.teamRole === "owner";
  }
  return true;
}
