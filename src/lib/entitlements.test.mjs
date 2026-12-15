import assert from "node:assert/strict";
import test from "node:test";
import {
  canUseCookieBot,
  canUseScheduledAutomation,
  canUseTeamEncryption,
  canViewTeamActivity,
  getEntitlements,
  hasAgentAccess,
  hasAgentIntegrations,
  isCommunityMode,
  isTeamLauncher,
  isTeamOwner,
  setCommunityMode,
} from "./entitlements.ts";

/**
 * The community-mode resolution for signed-out installs
 * (docs/entitlement-gates.md). `getEntitlements` is the single point every UI
 * consumer goes through, so this file pins exactly which capabilities open
 * without a Donut cloud account and — more importantly — which must not.
 *
 * The set here mirrors `community_entitlements()` in
 * `src-tauri/src/cloud_auth.rs`; the Rust side has its own tests.
 */

const user = (overrides = {}) => ({
  id: "u1",
  email: "a@b.c",
  plan: "pro",
  subscriptionStatus: "active",
  profileLimit: 20,
  cloudProfilesUsed: 1,
  proxyBandwidthLimitMb: 0,
  proxyBandwidthUsedMb: 0,
  ...overrides,
});

test.afterEach(() => {
  setCommunityMode(false);
});

test("community mode is off until the backend says otherwise", () => {
  assert.equal(isCommunityMode(), false);
  const entitlements = getEntitlements(null);
  assert.equal(entitlements.active, false);
  assert.equal(entitlements.browserAutomation, false);
});

test("a signed-out community install gets the locally implemented set", () => {
  setCommunityMode(true);
  assert.equal(isCommunityMode(), true);
  const entitlements = getEntitlements(null);
  assert.equal(entitlements.active, true);
  assert.equal(
    entitlements.browserAutomation,
    true,
    "the local REST API and MCP automation are implemented in this app",
  );
  assert.ok(
    entitlements.requestsPerHour > 0,
    "the shared limiter must not degrade to unlimited",
  );
  // Everything that needs Donut's own infrastructure stays off.
  for (const field of [
    "crossOsFingerprints",
    "cloudBackup",
    "teamCollaboration",
    "cookieBot",
    "remoteInteractive",
    "remoteControl",
    "scheduledAutomation",
    "agent",
  ]) {
    assert.equal(
      entitlements[field],
      false,
      `${field} must stay official-cloud only`,
    );
  }
  assert.equal(entitlements.agentIntegrations ?? false, false);
  assert.equal(canUseCookieBot(null), false);
  assert.equal(canUseScheduledAutomation(null), false);
  assert.equal(hasAgentAccess(null), false);
  assert.equal(hasAgentIntegrations(null), false);
});

test("server entitlements win over community mode, verbatim", () => {
  setCommunityMode(true);
  const server = {
    active: true,
    browserAutomation: true,
    crossOsFingerprints: true,
    cloudBackup: true,
    teamCollaboration: false,
    cookieBot: true,
    remoteInteractive: true,
    remoteControl: true,
    scheduledAutomation: true,
    agent: true,
    profileLimit: 50,
    requestsPerHour: 250,
    remoteBrowserHours: 3,
  };
  const entitlements = getEntitlements(user({ entitlements: server }));
  assert.deepEqual(entitlements, {
    ...server,
    cookieBot: true,
    remoteInteractive: true,
    remoteControl: true,
    scheduledAutomation: true,
    agent: true,
    remoteBrowserHours: 3,
  });
  assert.equal(canUseCookieBot(user({ entitlements: server })), true);
});

test("a signed-in free account on the official cloud stays locked", () => {
  setCommunityMode(true);
  const free = user({
    plan: "free",
    subscriptionStatus: null,
    profileLimit: 3,
  });
  const entitlements = getEntitlements(free);
  assert.equal(entitlements.active, false);
  assert.equal(entitlements.browserAutomation, false);
});

test("the plan fallback is unchanged for a paid user without a server object", () => {
  setCommunityMode(true);
  const entitlements = getEntitlements(user());
  assert.equal(entitlements.active, true);
  assert.equal(entitlements.browserAutomation, true);
  assert.equal(entitlements.cloudBackup, true);
  assert.equal(entitlements.profileLimit, 20);
  assert.equal(entitlements.requestsPerHour, 100);
});

test("community mode off returns the upstream signed-out set exactly", () => {
  setCommunityMode(false);
  const entitlements = getEntitlements(null);
  assert.deepEqual(entitlements, {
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
  });
});

const localTeam = (role, overrides = {}) => ({
  userId: "lu1",
  email: "local@example.com",
  name: "Local",
  teamId: "lt1",
  teamName: "Local Team",
  teamRole: role,
  groupIds: null,
  isOwner: role === "owner",
  ...overrides,
});

test("a local team seat ORs the official role gates", () => {
  setCommunityMode(true);
  assert.equal(isTeamOwner(null), false);
  assert.equal(isTeamOwner(null, localTeam("owner")), true);
  assert.equal(isTeamOwner(null, localTeam("admin")), false);
  assert.equal(isTeamOwner(null, localTeam("owner", { teamId: "" })), false);

  assert.equal(isTeamLauncher(null), false);
  assert.equal(isTeamLauncher(null, localTeam("launcher")), true);
  assert.equal(isTeamLauncher(null, localTeam("member")), false);
  assert.equal(
    isTeamLauncher(null, localTeam("launcher", { teamId: "" })),
    false,
  );

  assert.equal(canViewTeamActivity(null), false);
  assert.equal(canViewTeamActivity(null, localTeam("owner")), true);
  assert.equal(canViewTeamActivity(null, localTeam("admin")), true);
  assert.equal(canViewTeamActivity(null, localTeam("member")), false);
  assert.equal(canViewTeamActivity(null, localTeam("launcher")), false);
});

test("the official gates keep their existing answers with a local team present", () => {
  setCommunityMode(false);
  const proMember = user({ teamId: "t1", teamRole: "member" });
  assert.equal(canUseTeamEncryption(proMember), true);
  assert.equal(canUseTeamEncryption(proMember, localTeam("member")), true);
  const teamEntitlements = {
    active: true,
    browserAutomation: true,
    crossOsFingerprints: true,
    cloudBackup: true,
    teamCollaboration: true,
    cookieBot: true,
    remoteInteractive: true,
    remoteControl: true,
    scheduledAutomation: true,
    agent: false,
    profileLimit: 50,
    requestsPerHour: 100,
    remoteBrowserHours: 0,
  };
  const teamOwner = user({
    plan: "free",
    effectivePlan: "team",
    teamId: "t1",
    teamRole: "owner",
    entitlements: teamEntitlements,
  });
  const teamAdmin = user({
    plan: "free",
    effectivePlan: "team",
    teamId: "t1",
    teamRole: "admin",
    entitlements: teamEntitlements,
  });
  assert.equal(isTeamOwner(teamOwner), true);
  assert.equal(isTeamOwner(teamAdmin), false);
  assert.equal(canViewTeamActivity(teamOwner), true);
  assert.equal(canViewTeamActivity(teamAdmin), true);
  assert.equal(canUseTeamEncryption(teamOwner), true);
  assert.equal(canUseTeamEncryption(teamAdmin), false);
});

test("encryption is owner-only on a local team", () => {
  setCommunityMode(true);
  assert.equal(canUseTeamEncryption(null), true);
  assert.equal(canUseTeamEncryption(null, localTeam("owner")), true);
  assert.equal(canUseTeamEncryption(null, localTeam("admin")), false);
  assert.equal(canUseTeamEncryption(null, localTeam("member")), false);
  assert.equal(canUseTeamEncryption(null, localTeam("launcher")), false);
  assert.equal(
    canUseTeamEncryption(null, localTeam("owner", { teamId: "" })),
    true,
  );
});
