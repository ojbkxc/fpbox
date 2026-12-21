import assert from "node:assert/strict";
import test from "node:test";
import { FaChrome, FaExclamationTriangle } from "react-icons/fa";
import {
  getBrowserDisplayName,
  getBrowserIcon,
  getCurrentOS,
  getProfileIcon,
  isCrossOsProfile,
} from "./browser-utils.ts";

test("Google Chrome has a display name and its own icon, not a warning", () => {
  assert.equal(getBrowserDisplayName("wayfern"), "Wayfern");
  assert.equal(getBrowserDisplayName("chrome"), "Google Chrome");
  // Unknown engines keep the raw id and the warning triangle.
  assert.equal(getBrowserDisplayName("future-engine"), "future-engine");
  assert.equal(getBrowserIcon("wayfern"), FaChrome);
  assert.equal(getBrowserIcon("chrome"), FaChrome);
  assert.equal(getBrowserIcon("future-engine"), FaExclamationTriangle);
  assert.equal(getProfileIcon({ browser: "chrome" }), FaChrome);
  assert.equal(
    getProfileIcon({ browser: "chrome", password_protected: true }),
    getProfileIcon({ browser: "wayfern", password_protected: true }),
  );
  assert.equal(
    getProfileIcon({ browser: "chrome", ephemeral: true }),
    getProfileIcon({ browser: "wayfern", ephemeral: true }),
  );
});

test("a Chrome profile is cross-OS exactly when it was made on another OS", () => {
  const here = getCurrentOS();
  const elsewhere = here === "windows" ? "macos" : "windows";
  assert.equal(isCrossOsProfile({ browser: "chrome", host_os: here }), false);
  assert.equal(
    isCrossOsProfile({ browser: "chrome", host_os: elsewhere }),
    true,
  );
  // Wayfern runs everywhere, so it is never cross-OS.
  assert.equal(
    isCrossOsProfile({ browser: "wayfern", host_os: elsewhere }),
    false,
  );
  assert.equal(isCrossOsProfile({ browser: "wayfern" }), false);
  // Without an OS there is nothing to compare.
  assert.equal(isCrossOsProfile({ browser: "chrome" }), false);
});
