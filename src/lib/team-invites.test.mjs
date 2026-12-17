import assert from "node:assert/strict";
import test from "node:test";
import { invitableRoles } from "./team-invites.ts";

test("an owner can invite every invitable role, an admin cannot invite an admin", () => {
  assert.deepEqual(invitableRoles("owner"), ["admin", "member", "launcher"]);
  assert.deepEqual(invitableRoles("admin"), ["member", "launcher"]);
});

test("members, launchers and an unknown role cannot invite anyone", () => {
  assert.deepEqual(invitableRoles("member"), []);
  assert.deepEqual(invitableRoles("launcher"), []);
  assert.deepEqual(invitableRoles(undefined), []);
  assert.deepEqual(invitableRoles(null), []);
});
