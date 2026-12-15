import assert from "node:assert/strict";
import test from "node:test";
import {
  activeLocalTeam,
  localIdentityLoggedIn,
  localRoleCanManage,
  localRoleIsLauncher,
  localRoleIsOwner,
  NONE_LOCAL_IDENTITY_STATUS,
} from "./community-identity.ts";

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
