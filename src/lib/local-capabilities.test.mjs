import assert from "node:assert/strict";
import test from "node:test";
import {
  capabilityReady,
  getLocalCapabilities,
  localCapability,
  NONE_LOCAL_CAPABILITIES,
  setLocalCapabilities,
  subscribeLocalCapabilities,
} from "./local-capabilities.ts";

/**
 * The local capability layer of a community install. This is a separate layer
 * from `entitlements.ts`: the official 14-field contract is never extended,
 * and only an active, `ready` capability may open a consumer gate. The Rust
 * side (`src-tauri/src/local_capabilities.rs`) pins the same rules.
 */

const capabilities = (overrides = {}) => ({
  active: true,
  mode: "local",
  cookieBot: { state: "off" },
  agent: { state: "off" },
  scheduler: { state: "off" },
  remoteControl: { state: "off" },
  remoteSession: { state: "off" },
  team: { state: "off" },
  checkedAt: 1,
  ...overrides,
});

test.afterEach(() => {
  setLocalCapabilities(NONE_LOCAL_CAPABILITIES);
});

test("nothing is ready before the backend answers", () => {
  const initial = getLocalCapabilities();
  assert.equal(initial.active, false);
  assert.equal(capabilityReady(initial, "cookieBot"), false);
  assert.equal(capabilityReady(initial, "agent"), false);
});

test("only an active, ready capability opens a gate", () => {
  const caps = capabilities({ cookieBot: { state: "ready" } });
  assert.equal(capabilityReady(caps, "cookieBot"), true);
  assert.equal(capabilityReady(caps, "agent"), false);
  // The backend turns the whole layer off when community mode is off or an
  // account is signed in. A stale `ready` must not survive that.
  assert.equal(capabilityReady({ ...caps, active: false }, "cookieBot"), false);
});

test("every other state stays shut", () => {
  const states = [
    { state: "off" },
    { state: "needsSetup", missing: ["relayUrl"] },
    { state: "degraded", code: "LOCAL_CAPABILITY_UNAVAILABLE", detail: "x" },
    { state: "unreachable", detail: "timeout" },
  ];
  for (const state of states) {
    const caps = capabilities({ remoteControl: state });
    assert.equal(capabilityReady(caps, "remoteControl"), false);
    assert.deepEqual(localCapability(caps, "remoteControl"), state);
  }
});

test("the team capability opens only when the local identity is ready", () => {
  const ready = capabilities({ team: { state: "ready" } });
  assert.equal(capabilityReady(ready, "team"), true);
  // A team switch that is on without a server address, or with no session
  // yet, is setup work, not a working local team.
  const needsServer = capabilities({
    team: { state: "needsSetup", missing: ["authUrl"] },
  });
  assert.equal(capabilityReady(needsServer, "team"), false);
  const needsLogin = capabilities({
    team: { state: "needsSetup", missing: ["localLogin"] },
  });
  assert.equal(capabilityReady(needsLogin, "team"), false);
  const degraded = capabilities({
    team: {
      state: "degraded",
      code: "LOCAL_TEAM_UNREACHABLE",
      detail: "connection refused",
    },
  });
  assert.equal(capabilityReady(degraded, "team"), false);
  const unreachable = capabilities({
    team: { state: "unreachable", detail: "timeout" },
  });
  assert.equal(capabilityReady(unreachable, "team"), false);
  // Community mode off or an official account signed in turns the layer off.
  assert.equal(capabilityReady({ ...ready, active: false }, "team"), false);
});

test("subscribers hear about a new snapshot and can leave", () => {
  let calls = 0;
  const unsubscribe = subscribeLocalCapabilities(() => {
    calls += 1;
  });
  setLocalCapabilities(capabilities());
  assert.equal(calls, 1);
  unsubscribe();
  setLocalCapabilities(NONE_LOCAL_CAPABILITIES);
  assert.equal(calls, 1);
  assert.equal(getLocalCapabilities(), NONE_LOCAL_CAPABILITIES);
});
