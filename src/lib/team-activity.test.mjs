import assert from "node:assert/strict";
import test from "node:test";
import {
  ACTIVITY_TARGET_TYPES,
  actionKey,
  actorKind,
  actorVia,
  canChangeAccess,
  fieldKeys,
  memberChangeSummary,
  sinceFor,
  targetLabel,
} from "./team-activity.ts";

test("known actions have words and unknown ones do not", () => {
  assert.equal(actionKey("profile.bulk_update"), "profileBulkUpdate");
  assert.equal(actionKey("extension.group_create"), "extensionGroupCreate");
  assert.equal(actionKey("member.role_change"), "memberRoleChange");
  assert.equal(actionKey("member.login"), "memberLogin");
  assert.equal(actionKey("invitation.cancel"), "invitationCancel");
  assert.equal(actionKey("profile.teleport"), null);
});

test("the log can be narrowed to invitations as well as members", () => {
  assert.ok(ACTIVITY_TARGET_TYPES.includes("invitation"));
  assert.ok(ACTIVITY_TARGET_TYPES.includes("member"));
});

test("only the fields this build can name are shown", () => {
  assert.deepEqual(fieldKeys({ fields: ["tags", "dns_server", "secret"] }), [
    "tags",
    "dnsServer",
  ]);
  assert.deepEqual(fieldKeys({ fields: "tags" }), []);
  assert.deepEqual(fieldKeys(null), []);
});

test("a target reads as its local name first, then the log's, then a short id", () => {
  const names = new Map([["p1", "Shop"]]);
  assert.equal(
    targetLabel({ type: "profile", id: "p1", name: "Old" }, names),
    "Shop",
  );
  assert.equal(
    targetLabel({ type: "profile", id: "p2", name: "Old" }, names),
    "Old",
  );
  assert.equal(
    targetLabel({ type: "profile", id: "0123456789abcdef", name: null }, names),
    "01234567…",
  );
  assert.equal(
    targetLabel({ type: "member", id: null, name: "a@b.c" }, names),
    "a@b.c",
  );
  assert.equal(targetLabel({ type: null, id: null, name: null }, names), null);
});

test("an actor kind this build does not know is not shown", () => {
  assert.equal(actorKind("mcp"), "mcp");
  assert.equal(actorKind("satellite"), null);
});

test("a server-recorded service actor is not named as an API key", () => {
  assert.equal(
    actorVia({ actor: { kind: "service" }, source: "server" }),
    null,
    "the team service recording an event is not an API-key caller",
  );
  assert.equal(
    actorVia({ actor: { kind: "service" }, source: "client" }),
    "service",
    "a client event from an API key keeps its via note",
  );
  assert.equal(
    actorVia({ actor: { kind: "desktop" }, source: "server" }),
    "desktop",
  );
  assert.equal(actorVia({ actor: { kind: "system" }, source: "server" }), null);
  assert.equal(
    actorVia({ actor: { kind: "satellite" }, source: "client" }),
    null,
  );
});

test("member details read the cloud shape and the earlier spellings", () => {
  assert.deepEqual(
    memberChangeSummary("member.role_change", {
      from: "member",
      to: "launcher",
    }),
    { kind: "role", from: "member", to: "launcher" },
  );
  assert.deepEqual(
    memberChangeSummary("member.role_change", {
      previousRole: "member",
      role: "admin",
    }),
    { kind: "role", from: "member", to: "admin" },
  );
  assert.equal(
    memberChangeSummary("member.role_change", { from: "member" }),
    null,
  );
  assert.deepEqual(
    memberChangeSummary("member.access_change", { groups: "all" }),
    {
      kind: "groups",
      groups: "all",
    },
  );
  assert.deepEqual(memberChangeSummary("member.access_change", { groups: 2 }), {
    kind: "groups",
    groups: 2,
  });
  assert.deepEqual(
    memberChangeSummary("member.access_change", { groupIds: null }),
    { kind: "groups", groups: "all" },
  );
  assert.deepEqual(
    memberChangeSummary("member.access_change", { groupIds: ["g1", "g2"] }),
    { kind: "groups", groups: 2 },
  );
  assert.equal(
    memberChangeSummary("profile.update", { from: "a", to: "b" }),
    null,
  );
  assert.equal(memberChangeSummary("member.role_change", null), null);
});

test("a period reads back that many days, and all reads everything", () => {
  const now = new Date("2026-10-12T12:00:00Z");
  assert.equal(sinceFor("1", now), "2026-10-11T12:00:00.000Z");
  assert.equal(sinceFor("30", now), "2026-09-12T12:00:00.000Z");
  assert.equal(sinceFor("all", now), undefined);
});

test("the owner is never limited, and an admin limits only members below it", () => {
  const member = (role) => ({
    userId: "u",
    email: null,
    role,
    groupAccess: null,
  });
  assert.equal(canChangeAccess("owner", member("owner")), false);
  assert.equal(canChangeAccess("owner", member("admin")), true);
  assert.equal(canChangeAccess("admin", member("admin")), false);
  assert.equal(canChangeAccess("admin", member("launcher")), true);
  assert.equal(canChangeAccess("member", member("launcher")), false);
});
