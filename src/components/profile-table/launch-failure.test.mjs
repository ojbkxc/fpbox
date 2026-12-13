import assert from "node:assert/strict";
import test from "node:test";
import { visibleProfileLaunchFailure } from "./launch-failure.ts";

const idle = { isRunning: false, isLaunching: false, isStopping: false };

test("a stopped profile keeps its last recorded launch failure", () => {
  assert.equal(
    visibleProfileLaunchFailure("PROFILE_OTHER_OS", idle),
    "PROFILE_OTHER_OS",
  );
  assert.equal(visibleProfileLaunchFailure(undefined, idle), null);
  assert.equal(visibleProfileLaunchFailure("", idle), null);
});

test("running, launching and stopping take precedence over an older failure", () => {
  for (const state of ["isRunning", "isLaunching", "isStopping"]) {
    assert.equal(
      visibleProfileLaunchFailure("PROFILE_OTHER_OS", {
        ...idle,
        [state]: true,
      }),
      null,
    );
  }
});
