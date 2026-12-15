import assert from "node:assert/strict";
import test from "node:test";
import {
  activeLocalTeam,
  localIdentityLoggedIn,
  localIdentitySelected,
  localRoleCanManage,
  localRoleIsLauncher,
  localRoleIsOwner,
  NONE_LOCAL_IDENTITY_STATUS,
} from "./community-identity.ts";
import {
  capabilityReady,
  NONE_LOCAL_CAPABILITIES,
} from "./local-capabilities.ts";

const user = (role = "member") => ({
  userId: "u1",
  email: "a@example.com",
  name: "A",
  teamId: "t1",
  teamName: "Team",
  teamRole: role,
  groupIds: null,
  isOwner: role === "owner",
});

test("only a signed-in local session exposes a local team", () => {
  assert.equal(activeLocalTeam(NONE_LOCAL_IDENTITY_STATUS), null);
  assert.equal(
    activeLocalTeam({ ...NONE_LOCAL_IDENTITY_STATUS, loggedIn: true }),
    null,
    "loggedIn without a user is not a usable team",
  );
  assert.equal(localIdentityLoggedIn(NONE_LOCAL_IDENTITY_STATUS), false);
  const status = {
    ...NONE_LOCAL_IDENTITY_STATUS,
    configured: true,
    loggedIn: true,
    user: user("owner"),
  };
  assert.equal(activeLocalTeam(status)?.teamRole, "owner");
});

test("localIdentitySelected mirrors capabilityReady for the team gate", () => {
  const teamStates = [
    { state: "off" },
    { state: "ready" },
    { state: "needsSetup", missing: ["authUrl"] },
    { state: "needsSetup", missing: ["localLogin"] },
    { state: "degraded", code: "LOCAL_TEAM_UNREACHABLE", detail: "x" },
    { state: "unreachable", detail: "timeout" },
  ];
  for (const active of [true, false]) {
    for (const team of teamStates) {
      const caps = { ...NONE_LOCAL_CAPABILITIES, active, team };
      assert.equal(
        localIdentitySelected(caps),
        capabilityReady(caps, "team"),
        `active=${active} team=${JSON.stringify(team)}`,
      );
      assert.equal(
        localIdentitySelected(caps),
        active && team.state === "ready",
      );
    }
  }
});

test("local roles read owner, manager and launcher", () => {
  assert.equal(localRoleIsOwner("owner"), true);
  assert.equal(localRoleIsOwner("admin"), false);
  assert.equal(localRoleCanManage("owner"), true);
  assert.equal(localRoleCanManage("admin"), true);
  assert.equal(localRoleCanManage("member"), false);
  assert.equal(localRoleIsLauncher("launcher"), true);
  assert.equal(localRoleIsLauncher("owner"), false);
  assert.equal(localRoleIsLauncher(null), false);
});
