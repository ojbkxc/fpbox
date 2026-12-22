import assert from "node:assert/strict";
import test from "node:test";
import {
  isExperimentalEnabled,
  setExperimentalEnabled,
} from "./experimental-features.ts";

function withStorage(run) {
  const store = new Map();
  const listeners = new Map();
  const previous = {
    localStorage: globalThis.localStorage,
    window: globalThis.window,
  };
  globalThis.localStorage = {
    getItem: (key) => (store.has(key) ? store.get(key) : null),
    setItem: (key, value) => {
      store.set(key, String(value));
    },
    removeItem: (key) => {
      store.delete(key);
    },
  };
  globalThis.window = {
    addEventListener: (type, listener) => {
      listeners.set(type, [...(listeners.get(type) ?? []), listener]);
    },
    removeEventListener: (type, listener) => {
      listeners.set(
        type,
        (listeners.get(type) ?? []).filter((entry) => entry !== listener),
      );
    },
    dispatchEvent: (event) => {
      for (const listener of listeners.get(event.type) ?? []) listener(event);
      return true;
    },
  };
  try {
    run(store, listeners);
  } finally {
    if (previous.localStorage === undefined) {
      delete globalThis.localStorage;
    } else {
      globalThis.localStorage = previous.localStorage;
    }
    if (previous.window === undefined) {
      delete globalThis.window;
    } else {
      globalThis.window = previous.window;
    }
  }
}

test("experimental surfaces start off and remember being turned on", () => {
  withStorage((store, listeners) => {
    assert.equal(isExperimentalEnabled("previews"), false);
    assert.equal(isExperimentalEnabled("groupBookmarks"), false);
    const changed = [];
    globalThis.window.addEventListener("fpbox:experimental-changed", () =>
      changed.push("changed"),
    );
    setExperimentalEnabled("previews", true);
    assert.equal(isExperimentalEnabled("previews"), true);
    assert.equal(isExperimentalEnabled("groupBookmarks"), false);
    assert.equal(store.get("fpbox.experimental.previews"), "1");
    assert.equal(changed.length, 1);
    assert.ok((listeners.get("fpbox:experimental-changed") ?? []).length > 0);
    setExperimentalEnabled("previews", false);
    assert.equal(isExperimentalEnabled("previews"), false);
    assert.equal(store.has("fpbox.experimental.previews"), false);
    assert.equal(changed.length, 2);
  });
});

test("missing storage reads as off instead of throwing", () => {
  withStorage(() => {
    globalThis.localStorage = null;
    assert.equal(isExperimentalEnabled("previews"), false);
    assert.doesNotThrow(() => setExperimentalEnabled("previews", true));
    assert.equal(isExperimentalEnabled("previews"), false);
  });
});
