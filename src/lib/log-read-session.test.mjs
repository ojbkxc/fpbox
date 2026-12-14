import assert from "node:assert/strict";
import test from "node:test";
import { createLogReadSession } from "./log-read-session.ts";
import {
  filterLogLines,
  formatLogLine,
  sameLogLines,
} from "./log-viewer-tools.ts";

test("log searches work on severity and timestamp while preserving target, text and order", () => {
  const lines = [
    {
      key: "1",
      time: "2026-12-12 11:43:01",
      level: "warn",
      target: "start",
      message: "Ready",
    },
    {
      key: "2",
      time: "2026-12-12 11:44:01",
      level: "info",
      target: "start",
      message: "Closed",
    },
  ];
  assert.equal(
    filterLogLines(lines, " START ")
      .map((line) => line.key)
      .join(","),
    "1,2",
  );
  assert.deepEqual(filterLogLines(lines, "wArN"), [lines[0]]);
  assert.deepEqual(filterLogLines(lines, "11:44"), [lines[1]]);
  assert.deepEqual(filterLogLines(lines, "closed"), [lines[1]]);
  assert.equal(filterLogLines(lines, "  "), lines);
  assert.equal(
    formatLogLine(lines[0]),
    "[2026-12-12 11:43:01][start][WARN] Ready",
  );
});

test("switching log views discards a late result and a late error", async () => {
  const delivered = [];
  for (const fail of [false, true]) {
    const oldRead = Promise.withResolvers();
    const old = createLogReadSession(
      () => oldRead.promise,
      (value) => delivered.push(value),
      (error) => delivered.push(error),
    );
    const pending = old.refresh();
    old.dispose();
    const current = createLogReadSession(
      async () => "active view",
      (value) => delivered.push(value),
      (error) => delivered.push(error),
    );
    await current.refresh();
    if (fail) oldRead.reject(new Error("stale error"));
    else oldRead.resolve("stale view");
    await pending;
    await old.refresh();
  }
  assert.deepEqual(delivered, ["active view", "active view"]);
});

test("poll ticks are coalesced while a read is pending and can retry after failure", async () => {
  const firstRead = Promise.withResolvers();
  let reads = 0;
  const delivered = [];
  const session = createLogReadSession(
    () => (++reads === 1 ? firstRead.promise : Promise.resolve("recovered")),
    (value) => delivered.push(value),
    (error) => delivered.push(error.message),
  );
  const pending = session.refresh();
  await session.refresh();
  await session.refresh();
  assert.equal(reads, 1);
  firstRead.reject(new Error("temporary read failure"));
  await pending;
  await session.refresh();
  assert.equal(reads, 2);
  assert.deepEqual(delivered, ["temporary read failure", "recovered"]);
});

test("an unchanged log window compares equal without hiding updates or rotation", () => {
  const first = {
    key: "1",
    time: "10:00:01",
    level: "warn",
    target: "core",
    message: "Old",
  };
  const second = {
    key: "2",
    time: "10:00:02",
    level: "info",
    target: "core",
    message: "New",
  };
  const window = [first, second];

  assert.equal(sameLogLines([], []), true);
  assert.equal(sameLogLines(window, [{ ...first }, { ...second }]), true);
  assert.equal(sameLogLines(window, [second, first]), false);
  assert.equal(sameLogLines(window, [second]), false);
  assert.equal(sameLogLines(window, [second, { ...first, key: "3" }]), false);
  for (const update of [
    { key: "3" },
    { time: "10:01:01" },
    { level: "error" },
    { target: "service" },
    { message: "Updated" },
  ]) {
    assert.equal(
      sameLogLines(window, [{ ...first, ...update }, second]),
      false,
    );
  }
});
