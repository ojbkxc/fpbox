import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import {
  mkdir,
  open,
  readdir,
  readFile,
  realpath,
  writeFile,
} from "node:fs/promises";
import http from "node:http";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import { withApp } from "../lib/app.mjs";
import {
  CRX_EXTENSION_NAME,
  CRX_EXTENSION_VERSION,
  extensionIconPngBase64,
  extensionZipBase64,
  TEST_BROWSER_VERSION,
  TEST_IDENTITY_ID,
  wireGuardFixture,
  writeChromiumCookies,
  writeChromiumHistory,
  writeUnpackedExtension,
} from "../lib/fixtures.mjs";

async function createProfile(app, name = "Entity Profile") {
  return app.invoke("create_browser_profile_new", {
    name,
    browserStr: "wayfern",
    version: TEST_BROWSER_VERSION,
    releaseType: "stable",
    proxyId: null,
    vpnId: null,
    // CRUD-focused suites use a deterministic stored fingerprint. The browser
    // suite separately exercises real Wayfern fingerprint generation.
    wayfernConfig: { identity_id: TEST_IDENTITY_ID },
    groupId: null,
    ephemeral: false,
    dnsBlocklist: null,
    launchHook: null,
  });
}

test("profile, group, proxy, tag, metadata, clone, and bulk-delete lifecycle", async () => {
  // Profile import derives its browser version from the downloaded-browsers
  // registry, so without an entry every import fails with
  // BROWSER_NOT_DOWNLOADED before it touches a single file.
  await withApp(
    "entities-core",
    async (app) => {
      const group = await app.invoke("create_profile_group", {
        name: "Research",
      });
      assert.equal(group.name, "Research");
      const renamedGroup = await app.invoke("update_profile_group", {
        groupId: group.id,
        name: "Research Team",
      });
      assert.equal(renamedGroup.name, "Research Team");

      const duplicateError = await app.invokeError("create_profile_group", {
        name: "Research Team",
      });
      assert.match(duplicateError, /GROUP_ALREADY_EXISTS|already exists/i);

      const proxy = await app.invoke("create_stored_proxy", {
        name: "Local Dead Proxy",
        proxySettings: {
          proxy_type: "http",
          host: "127.0.0.1",
          port: 9,
          username: "e2e-user",
          password: "e2e-pass",
        },
      });
      assert.equal(proxy.proxy_settings.password, "e2e-pass");
      const updatedProxy = await app.invoke("update_stored_proxy", {
        proxyId: proxy.id,
        name: "Updated Proxy",
        proxySettings: {
          proxy_type: "socks5",
          host: "127.0.0.1",
          port: 9,
          username: null,
          password: null,
        },
      });
      assert.equal(updatedProxy.name, "Updated Proxy");
      assert.equal(updatedProxy.updated_at >= proxy.updated_at, true);

      // The provider's change-IP link: checked when set, called on request.
      assert.match(
        await app.invokeError("rotate_proxy_ip", { proxyId: proxy.id }),
        /PROXY_ROTATION_URL_MISSING/,
      );
      assert.match(
        await app.invokeError("set_proxy_rotation_url", {
          proxyId: proxy.id,
          rotationUrl: "ftp://provider.example/change-ip",
        }),
        /PROXY_ROTATION_URL_INVALID/,
      );
      const rotationUrl = `${process.env.DONUT_E2E_FIXTURE_URL}/change-ip?key=e2e`;
      const linked = await app.invoke("set_proxy_rotation_url", {
        proxyId: proxy.id,
        rotationUrl: ` ${rotationUrl} `,
      });
      assert.equal(linked.rotation_url, rotationUrl);
      const rotated = await app.invoke("rotate_proxy_ip", {
        proxyId: proxy.id,
      });
      assert.equal(rotated.status, 200);
      assert.equal(rotated.error, null);
      const rotations = await app.invoke("rotate_proxy_ips", {
        proxyIds: [proxy.id, proxy.id, "missing-proxy"],
      });
      assert.deepEqual(
        rotations.map((result) => [result.proxy_id, result.status]),
        [
          [proxy.id, 200],
          ["missing-proxy", null],
        ],
        "duplicates are called once and each proxy gets its own result",
      );
      assert.match(rotations[1].error, /PROXY_NOT_FOUND/);
      const unlinked = await app.invoke("set_proxy_rotation_url", {
        proxyId: proxy.id,
        rotationUrl: "",
      });
      assert.equal(unlinked.rotation_url, null);

      const parsed = await app.invoke("parse_txt_proxies", {
        content: [
          "http://one.example:8080",
          "two.example:1080:user:pass",
          "not a proxy",
        ].join("\n"),
      });
      assert.equal(parsed.length, 3);
      assert.ok(parsed.some((result) => result.status === "parsed"));
      assert.ok(parsed.some((result) => result.status === "invalid"));
      const parsedProxy = parsed.find((result) => result.status === "parsed");
      const { status: _status, ...parsedProxyFields } = parsedProxy;
      const parsedImport = await app.invoke("import_proxies_from_parsed", {
        parsedProxies: [parsedProxyFields],
        namePrefix: "Parsed",
      });
      assert.equal(parsedImport.imported_count, 1);

      assert.deepEqual(
        await app.invoke("get_proxy_check_history", { proxyId: proxy.id }),
        [],
        "a proxy nobody has checked has no trail",
      );
      const validityError = await app.invokeError("check_proxy_validity", {
        proxyId: proxy.id,
        proxySettings: null,
      });
      assert.match(validityError, /Proxy check failed|Could not connect/i);
      const cachedValidity = await app.invoke("get_cached_proxy_check", {
        proxyId: proxy.id,
      });
      assert.ok(cachedValidity === null || cachedValidity.is_valid === false);

      // A check that failed is still a check, and it is recorded as one. The
      // proxy above was edited to SOCKS5 on a closed port, so the UDP probe
      // could not reach it: the honest verdict is "unknown", never "no".
      const trail = await app.invoke("get_proxy_check_history", {
        proxyId: proxy.id,
      });
      assert.equal(trail.length, 1);
      assert.equal(trail[0].ok, false);
      assert.equal(trail[0].ip, null);
      assert.equal(trail[0].udp, "unknown");
      assert.ok(
        typeof trail[0].latency_ms === "number" && trail[0].latency_ms >= 0,
      );
      assert.ok(trail[0].timestamp > 0);

      // Deleting the proxy takes the trail with it; it names exit addresses.
      const doomed = await app.invoke("create_stored_proxy", {
        name: "Trail Owner",
        proxySettings: {
          proxy_type: "http",
          host: "127.0.0.1",
          port: 9,
          username: null,
          password: null,
        },
      });
      await app.invokeError("check_proxy_validity", {
        proxyId: doomed.id,
        proxySettings: null,
      });
      const doomedTrail = await app.invoke("get_proxy_check_history", {
        proxyId: doomed.id,
      });
      assert.equal(doomedTrail.length, 1);
      // An HTTP proxy cannot carry a datagram at all, which is answered from
      // the protocol without dialling anything.
      assert.equal(doomedTrail[0].udp, "no");
      await app.invoke("delete_stored_proxy", { proxyId: doomed.id });
      assert.deepEqual(
        await app.invoke("get_proxy_check_history", { proxyId: doomed.id }),
        [],
      );

      // The form uses this to tell the user WHICH part of their setup is
      // unsupported instead of implying they mistyped, so the reason must
      // survive the IPC hop. A link Donut can use comes back as the type and
      // endpoint the form shows, VMess included, which hides them in base64.
      const goodVless =
        "vless://6d6e21a1-4829-4d2b-bc7f-1b25707b61e4@example.com:443" +
        "?security=reality&flow=xtls-rprx-vision&encryption=none&type=tcp" +
        "&sni=a.com&pbk=mQB9jxUDHO7g49VaNXLEdcNQ_jLhTbLolUsMUNwb6W4&sid=00&fp=chrome";
      assert.deepEqual(
        await app.invoke("validate_vless_uri", { uri: goodVless }),
        { proxy_type: "vless", host: "example.com", port: 443 },
      );
      const vmess = `vmess://${Buffer.from(
        JSON.stringify({
          add: "vm.example.com",
          port: "8443",
          id: "6d6e21a1-4829-4d2b-bc7f-1b25707b61e4",
          net: "ws",
          path: "/vm",
          tls: "tls",
        }),
      ).toString("base64")}`;
      assert.deepEqual(await app.invoke("validate_vless_uri", { uri: vmess }), {
        proxy_type: "vmess",
        host: "vm.example.com",
        port: 8443,
      });

      for (const [uri, reason] of [
        [goodVless.replace("security=reality", "security=xtls"), "security"],
        [goodVless.replace("type=tcp", "type=kcp"), "transport"],
        [
          goodVless.replace("flow=xtls-rprx-vision", "flow=xtls-rprx-direct"),
          "flow",
        ],
        ["hysteria2://pw@hy.example.com:443/?obfs=gost", "obfs"],
      ]) {
        // invokeError returns the command's error wrapped in a message, so match
        // rather than JSON.parse the whole string.
        const error = await app.invokeError("validate_vless_uri", { uri });
        assert.match(error, /VLESS_CONFIG_INVALID/);
        assert.match(
          error,
          new RegExp(`"reason":"${reason}"`),
          `expected reason ${reason} for ${uri}, got: ${error}`,
        );
      }

      const exported = JSON.parse(
        await app.invoke("export_proxies", { format: "json" }),
      );
      assert.equal(exported.proxies.length, 2);
      assert.ok(exported.proxies.some((item) => item.name === "Updated Proxy"));
      assert.ok(
        exported.proxies.some((item) => item.name === "Parsed Proxy 1"),
      );
      const importResult = await app.invoke("import_proxies_json", {
        content: JSON.stringify({
          version: "1",
          source: "Donut Browser",
          exported_at: new Date().toISOString(),
          proxies: [
            {
              name: "Imported Proxy",
              type: "http",
              host: "127.0.0.1",
              port: 8081,
            },
          ],
        }),
      });
      assert.equal(importResult.imported_count, 1);

      // A second batch under the same prefix continues the numbering. It used
      // to restart at 1, collide with every name of the first batch, and be
      // skipped whole as duplicates.
      const secondBatch = await app.invoke("import_proxies_from_parsed", {
        parsedProxies: [
          { ...parsedProxyFields, port: parsedProxyFields.port + 1 },
        ],
        namePrefix: "Parsed",
      });
      assert.equal(secondBatch.imported_count, 1);
      assert.equal(secondBatch.skipped_count, 0);
      assert.equal(secondBatch.proxies[0].name, "Parsed Proxy 2");

      const profile = await createProfile(app);
      assert.equal(profile.name, "Entity Profile");
      assert.equal(
        (
          await app.invoke("update_profile_proxy", {
            profileId: profile.id,
            proxyId: proxy.id,
          })
        ).proxy_id,
        proxy.id,
      );
      await app.invoke("assign_profiles_to_group", {
        profileIds: [profile.id],
        groupId: group.id,
      });
      await app.invoke("rename_profile", {
        profileId: profile.id,
        newName: "Renamed Profile",
      });
      // Its own name, another case, or extra spaces are not a conflict.
      for (const [newName, stored] of [
        ["Renamed Profile", "Renamed Profile"],
        ["  renamed profile  ", "renamed profile"],
        ["Renamed Profile ", "Renamed Profile"],
      ]) {
        assert.equal(
          (
            await app.invoke("rename_profile", {
              profileId: profile.id,
              newName,
            })
          ).name,
          stored,
        );
      }
      await app.invoke("update_profile_tags", {
        profileId: profile.id,
        tags: ["alpha", "automation"],
      });
      await app.invoke("update_profile_note", {
        profileId: profile.id,
        note: "Extensive E2E metadata",
      });
      await app.invoke("update_profile_window_color", {
        profileId: profile.id,
        windowColor: "#123456",
      });
      await app.invoke("update_profile_launch_hook", {
        profileId: profile.id,
        launchHook: `${process.env.DONUT_E2E_FIXTURE_URL}/launch-hook`,
      });
      const invalidHook = await app.invokeError("update_profile_launch_hook", {
        profileId: profile.id,
        launchHook: "file:///etc/passwd",
      });
      assert.match(invalidHook, /INVALID_LAUNCH_HOOK_URL/);
      const invalidRule = await app.invokeError(
        "update_profile_proxy_bypass_rules",
        { profileId: profile.id, rules: ["localhost", "(unclosed"] },
      );
      assert.match(invalidRule, /BYPASS_RULE_INVALID/);
      await app.invoke("update_profile_proxy_bypass_rules", {
        profileId: profile.id,
        rules: ["localhost", "*.internal.example"],
      });
      await app.invoke("update_profile_dns_blocklist", {
        profileId: profile.id,
        dnsBlocklist: "light",
      });
      // A plain address of a known resolver is described as its encrypted
      // endpoint, blank means the proxy resolves, and junk is refused.
      assert.deepEqual(
        await app.invoke("describe_dns_server", { value: "1.1.1.1" }),
        {
          transport: "https",
          server: "cloudflare-dns.com",
          encrypted: true,
          upgraded: true,
        },
      );
      assert.deepEqual(
        await app.invoke("describe_dns_server", { value: "tcp://10.0.0.53" }),
        {
          transport: "tcp",
          server: "10.0.0.53",
          encrypted: false,
          upgraded: false,
        },
      );
      assert.equal(
        await app.invoke("describe_dns_server", { value: "  " }),
        null,
      );
      assert.match(
        await app.invokeError("describe_dns_server", {
          value: "udp://1.1.1.1",
        }),
        /DNS_SERVER_INVALID/,
      );
      assert.match(
        await app.invokeError("update_profile_dns_server", {
          profileId: profile.id,
          dnsServer: "udp://9.9.9.9",
        }),
        /DNS_SERVER_INVALID/,
      );
      const withDns = await app.invoke("update_profile_dns_server", {
        profileId: profile.id,
        dnsServer: " https://dns.quad9.net/dns-query ",
      });
      assert.equal(withDns.dns_server, "https://dns.quad9.net/dns-query");

      // Statuses: a set the person defines, one per profile, removed from
      // every profile when deleted.
      const warming = await app.invoke("create_profile_status", {
        name: " Warming up ",
        color: "#EAB308",
      });
      assert.equal(warming.name, "Warming up");
      assert.equal(warming.color, "#eab308");
      const banned = await app.invoke("create_profile_status", {
        name: "Banned",
        color: "#ef4444",
      });
      assert.match(
        await app.invokeError("create_profile_status", {
          name: "banned",
          color: "#000000",
        }),
        /PROFILE_STATUS_EXISTS/,
      );
      assert.match(
        await app.invokeError("create_profile_status", {
          name: "Paused",
          color: "red",
        }),
        /PROFILE_STATUS_COLOR_INVALID/,
      );
      const renamed = await app.invoke("update_profile_status", {
        statusId: banned.id,
        name: "Suspended",
        color: "#ef4444",
      });
      assert.equal(renamed.name, "Suspended");
      assert.deepEqual(
        (await app.invoke("list_profile_statuses")).map((item) => item.name),
        ["Warming up", "Suspended"],
      );
      assert.match(
        await app.invokeError("set_profiles_status", {
          profileIds: [profile.id],
          statusId: "missing",
        }),
        /PROFILE_STATUS_NOT_FOUND/,
      );
      await app.invoke("set_profiles_status", {
        profileIds: [profile.id],
        statusId: banned.id,
      });
      assert.equal(
        (await app.invoke("list_browser_profiles")).find(
          (item) => item.id === profile.id,
        ).status_id,
        banned.id,
      );
      await app.invoke("delete_profile_status", { statusId: banned.id });
      assert.equal(
        (await app.invoke("list_browser_profiles")).find(
          (item) => item.id === profile.id,
        ).status_id,
        null,
        "deleting a status takes it off its profiles",
      );
      await app.invoke("set_profiles_status", {
        profileIds: [profile.id],
        statusId: warming.id,
      });

      // Start pages: tidied, web pages only, at most twenty.
      assert.match(
        await app.invokeError("update_profile_start_urls", {
          profileId: profile.id,
          startUrls: ["file:///etc/passwd"],
        }),
        /START_URL_INVALID/,
      );
      assert.match(
        await app.invokeError("update_profile_start_urls", {
          profileId: profile.id,
          startUrls: Array.from(
            { length: 21 },
            (_, i) => `https://${i}.example/`,
          ),
        }),
        /START_URLS_TOO_MANY/,
      );
      const withStartPages = await app.invoke("update_profile_start_urls", {
        profileId: profile.id,
        startUrls: [" https://mail.example/inbox ", "", "shop.example"],
      });
      assert.deepEqual(withStartPages.start_urls, [
        "https://mail.example/inbox",
        "https://shop.example/",
      ]);
      await app.invoke("update_profile_clear_on_close", {
        profileId: profile.id,
        clearOnClose: true,
      });

      const profiles = await app.invoke("list_browser_profiles");
      const changed = profiles.find((item) => item.id === profile.id);
      assert.deepEqual(changed.tags, ["alpha", "automation"]);
      assert.equal(changed.note, "Extensive E2E metadata");
      assert.equal(changed.window_color, "#123456");
      assert.equal(changed.group_id, group.id);
      assert.deepEqual(changed.proxy_bypass_rules, [
        "localhost",
        "*.internal.example",
      ]);
      assert.equal(changed.dns_blocklist, "light");
      assert.equal(changed.dns_server, "https://dns.quad9.net/dns-query");
      assert.equal(changed.status_id, warming.id);
      assert.deepEqual(changed.start_urls, [
        "https://mail.example/inbox",
        "https://shop.example/",
      ]);
      assert.equal(changed.clear_on_close, true);
      assert.deepEqual((await app.invoke("get_all_tags")).sort(), [
        "alpha",
        "automation",
      ]);

      assert.ok(Array.isArray(await app.invoke("detect_existing_profiles")));
      const importRoot = path.join(app.root, "profile-import-fixture");
      const importProfile = path.join(importRoot, "Default");
      await mkdir(importProfile, { recursive: true });
      await writeFile(
        path.join(importProfile, "Preferences"),
        JSON.stringify({
          profile: { name: "Imported fixture", exit_type: "Crashed" },
          download: { default_directory: "/Users/someone-else/Downloads" },
        }),
      );
      // A Secure Preferences with MACs that can never validate under Wayfern,
      // one real (relative-path) extension and one component extension that
      // belongs to the source browser's bundle.
      await writeFile(
        path.join(importProfile, "Secure Preferences"),
        JSON.stringify({
          protection: { super_mac: "deadbeef", macs: { extensions: {} } },
          extensions: {
            settings: {
              aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa: {
                path: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/1.0_0",
              },
              bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb: {
                path: "/Applications/Chromium.app/Contents/Resources/component",
              },
            },
          },
        }),
      );
      // Caches must not be copied, and site data must be.
      await mkdir(path.join(importProfile, "Cache"), { recursive: true });
      await writeFile(path.join(importProfile, "Cache", "data_0"), "junk");
      await mkdir(path.join(importProfile, "Local Storage", "leveldb"), {
        recursive: true,
      });
      await writeFile(
        path.join(importProfile, "Local Storage", "leveldb", "000003.log"),
        "site-data",
      );
      writeChromiumHistory(path.join(importProfile, "History"), [
        "https://example.com/",
        "https://example.org/",
      ]);
      writeChromiumCookies(path.join(importProfile, "Cookies"), [
        { host: "example.com", name: "sid", value: "session-token" },
        { host: "example.org", name: "pref", value: "dark" },
        // Sealed with a key this machine does not have, and stored the way
        // Chromium's own v23->v24 migration stores it (TEXT in a BLOB column).
        // It must be reported as unrecoverable, never silently blanked and
        // counted as migrated.
        {
          host: "sealed.example",
          name: "sid",
          encryptedValueText: "v10\u0001\u0002\u0003unopenable-ciphertext",
        },
      ]);

      const scanned = await app.invoke("scan_folder_for_profiles", {
        folderPath: importRoot,
      });
      assert.equal(scanned.length, 1);
      assert.equal(scanned[0].mapped_browser, "wayfern");
      const importBatch = await app.invoke("import_browser_profiles", {
        items: [
          {
            source_path: scanned[0].path,
            browser_type: scanned[0].browser,
            new_profile_name: "Imported Profile",
            proxy_id: null,
            vpn_id: null,
          },
        ],
        groupId: null,
        duplicateStrategy: "rename",
        // A stored fingerprint, as elsewhere in this suite: generating a real
        // one shells out to the Wayfern binary, which no CRUD suite installs.
        wayfernConfig: { identity_id: TEST_IDENTITY_ID },
      });
      assert.equal(
        importBatch.imported_count,
        1,
        `import must succeed: ${JSON.stringify(importBatch.results)}`,
      );

      const imported = importBatch.results[0];
      // The assertion whose absence let the layout bug ship: an import that
      // carries nothing used to be indistinguishable from a successful one.
      assert.ok(
        imported.report,
        "an imported profile must report what it carried",
      );
      assert.equal(imported.report.cookies_migrated, 2);
      assert.equal(
        imported.report.cookies_unrecoverable,
        1,
        "a cookie no key can open must be counted, not silently emptied",
      );
      assert.equal(imported.report.history_entries, 2);
      assert.equal(imported.report.extensions_migrated, 1);
      assert.ok(imported.report.local_storage_origins > 0);

      const importedDir = path.join(
        app.dataRoot,
        "data",
        "profiles",
        imported.profile_id,
        "profile",
      );
      // Chromium reads <user-data-dir>/Default/, so anything at the root is
      // invisible to the browser no matter how faithfully it was copied.
      assert.ok(
        existsSync(path.join(importedDir, "Default", "Preferences")),
        "profile content must land under Default/",
      );
      assert.ok(
        !existsSync(path.join(importedDir, "Preferences")),
        "nothing profile-scoped may sit at the user-data-dir root",
      );
      assert.ok(
        existsSync(path.join(importedDir, "os_crypt_key")),
        "Wayfern reads its key from the user-data-dir root",
      );
      assert.ok(
        !existsSync(path.join(importedDir, "Default", "Cache")),
        "caches are pure waste and must not be copied",
      );
      assert.ok(
        existsSync(
          path.join(
            importedDir,
            "Default",
            "Local Storage",
            "leveldb",
            "000003.log",
          ),
        ),
        "site data must survive",
      );

      const importedCookies = path.join(
        importedDir,
        "Default",
        process.platform === "win32"
          ? path.join("Network", "Cookies")
          : "Cookies",
      );
      assert.ok(
        existsSync(importedCookies),
        "cookies must sit where this platform's Chromium reads them",
      );
      // Chromium drops any row where both value and encrypted_value are set, so
      // a "migrated" cookie that kept its plaintext would never load.
      const cookieDb = new DatabaseSync(importedCookies, { readOnly: true });
      const rows = cookieDb
        .prepare(
          "SELECT host_key, value, length(encrypted_value) AS enc FROM cookies ORDER BY host_key",
        )
        .all();
      cookieDb.close();
      assert.equal(
        rows.length,
        2,
        "the unrecoverable row is dropped, not kept empty",
      );
      for (const row of rows) {
        assert.equal(row.value, "", `${row.host_key} kept a plaintext value`);
        assert.ok(row.enc > 0, `${row.host_key} was not re-encrypted`);
      }

      const securePrefs = JSON.parse(
        await readFile(
          path.join(importedDir, "Default", "Secure Preferences"),
          "utf8",
        ),
      );
      assert.equal(
        securePrefs.protection,
        undefined,
        "MACs from another machine can never validate and must be stripped",
      );
      assert.ok(
        securePrefs.extensions.settings.aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa,
        "the user's own extension must survive",
      );
      assert.equal(
        securePrefs.extensions.settings.bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb,
        undefined,
        "a component extension pointing into the source browser must be dropped",
      );

      const prefs = JSON.parse(
        await readFile(
          path.join(importedDir, "Default", "Preferences"),
          "utf8",
        ),
      );
      assert.equal(prefs.profile.exit_type, "Normal");
      assert.equal(prefs.download.default_directory, undefined);
      assert.equal(prefs.profile.name, "Imported fixture");

      // A Gecko profile must say why it cannot be imported instead of silently
      // producing an empty one.
      const firefoxRoot = path.join(app.root, "firefox-profile-fixture");
      await mkdir(firefoxRoot, { recursive: true });
      await writeFile(path.join(firefoxRoot, "prefs.js"), "// prefs");
      await writeFile(path.join(firefoxRoot, "places.sqlite"), "");
      const geckoBatch = await app.invoke("import_browser_profiles", {
        items: [
          {
            source_path: firefoxRoot,
            browser_type: "firefox",
            new_profile_name: "Gecko Profile",
            proxy_id: null,
            vpn_id: null,
          },
        ],
        groupId: null,
        duplicateStrategy: "rename",
        wayfernConfig: { identity_id: TEST_IDENTITY_ID },
      });
      assert.equal(geckoBatch.failed_count, 1);
      assert.match(
        geckoBatch.results[0].error,
        /IMPORT_SOURCE_NOT_CHROMIUM/,
        "a Firefox folder must be rejected by name, not imported empty",
      );
      // A cancel stops the import before its next profile; one asked before
      // the import starts leaves every item not started.
      await app.invoke("cancel_profile_import", { importId: "e2e-cancelled" });
      const cancelledBatch = await app.invoke("import_browser_profiles", {
        items: [
          {
            source_path: scanned[0].path,
            browser_type: scanned[0].browser,
            new_profile_name: "Cancelled Import",
            proxy_id: null,
            vpn_id: null,
          },
        ],
        groupId: null,
        duplicateStrategy: "rename",
        wayfernConfig: { identity_id: TEST_IDENTITY_ID },
        importId: "e2e-cancelled",
      });
      assert.equal(cancelledBatch.cancelled, true);
      assert.equal(cancelledBatch.imported_count, 0);
      assert.equal(cancelledBatch.cancelled_count, 1);
      assert.equal(cancelledBatch.results[0].status, "cancelled");
      const archivePath = path.join(app.root, "profile-import-fixture.zip");
      await writeFile(archivePath, Buffer.from(extensionZipBase64(), "base64"));
      const archiveScan = await app.invoke("scan_profile_archive", {
        archivePath,
      });
      assert.ok(Array.isArray(archiveScan.profiles));
      await app.invoke("cleanup_profile_import_scratch", {
        extractedDir: archiveScan.extracted_dir,
      });

      // A copy gets a new device unless its source draws one at each launch.
      // This suite has no browser to generate one; the browser suite does.
      await app.invoke("update_wayfern_config", {
        profileId: profile.id,
        config: {
          ...profile.wayfern_config,
          randomize_fingerprint_on_launch: true,
        },
      });
      const clone = await app.invoke("clone_profile", {
        profileId: profile.id,
        name: "Cloned Profile",
      });
      assert.equal(clone.wayfern_config.identity_id ?? null, null);
      assert.notEqual(clone.id, profile.id);
      assert.equal(clone.name, "Cloned Profile");
      assert.equal(clone.dns_server, "https://dns.quad9.net/dns-query");
      assert.equal(clone.status_id, warming.id, "a clone keeps the status");
      const counts = await app.invoke("get_groups_with_profile_counts");
      assert.equal(counts.find((item) => item.id === group.id).count, 2);
      assert.equal((await app.invoke("get_profile_groups")).length, 1);

      const createDnsArgs = {
        name: "DNS Profile",
        browserStr: "wayfern",
        version: TEST_BROWSER_VERSION,
        releaseType: "stable",
        proxyId: null,
        vpnId: null,
        wayfernConfig: { identity_id: TEST_IDENTITY_ID },
        groupId: null,
        ephemeral: false,
        dnsBlocklist: null,
        launchHook: null,
      };
      assert.match(
        await app.invokeError("create_browser_profile_new", {
          ...createDnsArgs,
          dnsServer: "quic://dns.example",
        }),
        /DNS_SERVER_INVALID/,
      );
      assert.match(
        await app.invokeError("create_browser_profile_new", {
          ...createDnsArgs,
          startUrls: ["chrome://settings"],
        }),
        /START_URL_INVALID/,
      );
      assert.ok(
        !(await app.invoke("list_browser_profiles")).some(
          (item) => item.name === "DNS Profile",
        ),
        "a refused DNS server must not leave a profile behind",
      );
      const dnsProfile = await app.invoke("create_browser_profile_new", {
        ...createDnsArgs,
        dnsServer: "9.9.9.9",
        startUrls: ["https://start.example/"],
      });
      assert.equal(dnsProfile.dns_server, "9.9.9.9");
      assert.deepEqual(dnsProfile.start_urls, ["https://start.example/"]);
      const cleared = await app.invoke("update_profile_dns_server", {
        profileId: dnsProfile.id,
        dnsServer: "",
      });
      assert.equal(cleared.dns_server, null);

      await app.invoke("delete_selected_profiles", {
        profileIds: [profile.id, clone.id, imported.profile_id, dnsProfile.id],
      });
      assert.deepEqual(await app.invoke("list_browser_profiles"), []);
      await app.invoke("delete_profile_group", { groupId: group.id });
      await app.invoke("delete_stored_proxy", { proxyId: proxy.id });
      for (const importedProxy of (
        await app.invoke("get_stored_proxies")
      ).filter(
        (item) =>
          item.name === "Imported Proxy" ||
          item.name.startsWith("Parsed Proxy"),
      )) {
        await app.invoke("delete_stored_proxy", { proxyId: importedProxy.id });
      }
    },
    { seedDownloadedBrowser: true },
  );
});

test("extensions, extension groups, VPN storage, DNS rules, and event-backed assignments", async () => {
  await withApp("entities-network-extension", async (app) => {
    const profile = await createProfile(app, "Assignment Profile");
    const extension = await app.invoke("add_extension", {
      name: "E2E Fixture Extension",
      fileName: "fixture.zip",
      fileData: [...Buffer.from(extensionZipBase64(), "base64")],
    });
    assert.equal(extension.name, "Donut E2E Fixture");
    assert.equal(extension.version, "1.0.0");
    const extensionGroup = await app.invoke("create_extension_group", {
      name: "Automation Extensions",
    });
    const populated = await app.invoke("add_extension_to_group", {
      groupId: extensionGroup.id,
      extensionId: extension.id,
    });
    assert.deepEqual(populated.extension_ids, [extension.id]);
    await app.invoke("assign_extension_group_to_profile", {
      profileId: profile.id,
      extensionGroupId: extensionGroup.id,
    });
    assert.equal(
      (
        await app.invoke("get_extension_group_for_profile", {
          profileId: profile.id,
        })
      ).id,
      extensionGroup.id,
    );
    const renamed = await app.invoke("update_extension", {
      extensionId: extension.id,
      name: "Renamed Fixture Extension",
      fileName: null,
      fileData: null,
    });
    assert.equal(renamed.name, "Renamed Fixture Extension");
    assert.equal(
      await app.invoke("get_extension_icon", { extensionId: extension.id }),
      null,
    );
    const changedGroup = await app.invoke("update_extension_group", {
      groupId: extensionGroup.id,
      name: "Renamed Extension Group",
      extensionIds: [extension.id],
    });
    assert.equal(changedGroup.name, "Renamed Extension Group");
    assert.equal((await app.invoke("list_extensions")).length, 1);
    assert.equal((await app.invoke("list_extension_groups")).length, 1);
    await app.invoke("remove_extension_from_group", {
      groupId: extensionGroup.id,
      extensionId: extension.id,
    });
    await app.invoke("assign_extension_group_to_profile", {
      profileId: profile.id,
      extensionGroupId: null,
    });
    await app.invoke("delete_extension_group", { groupId: extensionGroup.id });
    await app.invoke("delete_extension", { extensionId: extension.id });

    // Folder imports, the "Load unpacked" flow. Copying packs the folder into
    // the store; linking loads it from where the user keeps it, which only
    // exists on this machine and therefore never syncs.
    const unpackedDir = await writeUnpackedExtension(
      path.join(app.root, "fixtures", "unpacked-extension"),
    );
    const copied = await app.invoke("add_unpacked_extension", {
      name: "Overridden By The Manifest",
      path: unpackedDir,
      link: false,
    });
    assert.equal(copied.source_kind, "unpacked");
    assert.equal(copied.linked_path, null);
    assert.equal(copied.file_type, "zip");
    assert.equal(copied.file_name, "unpacked-extension.zip");
    assert.equal(copied.name, "Donut E2E Unpacked");
    assert.equal(copied.version, "1.0.0");
    // The folder declares icons, so packing it must carry one through into the
    // store rather than dropping it the way the icon-less ZIP fixture does.
    assert.equal(
      await app.invoke("get_extension_icon", { extensionId: copied.id }),
      `data:image/png;base64,${extensionIconPngBase64()}`,
    );

    const linked = await app.invoke("add_unpacked_extension", {
      name: "Linked Fixture",
      path: unpackedDir,
      link: true,
    });
    assert.equal(linked.source_kind, "unpacked");
    assert.equal(linked.file_type, "unpacked");
    assert.equal(linked.linked_path, await realpath(unpackedDir));
    assert.equal(
      linked.sync_enabled,
      false,
      "a linked extension has no payload to upload, so it must never be synced",
    );

    const repackedDir = await writeUnpackedExtension(
      path.join(app.root, "fixtures", "unpacked-extension-v2"),
      { name: "Donut E2E Unpacked v2", version: "2.0.0" },
    );
    const repacked = await app.invoke("update_extension_from_path", {
      extensionId: copied.id,
      name: "Repacked Fixture Extension",
      path: repackedDir,
      link: false,
    });
    assert.equal(repacked.name, "Repacked Fixture Extension");
    assert.equal(repacked.version, "2.0.0");
    assert.equal(repacked.file_name, "unpacked-extension-v2.zip");
    assert.deepEqual(
      await readdir(
        path.join(app.dataRoot, "data", "extensions", copied.id, "file"),
      ),
      ["unpacked-extension-v2.zip"],
      "re-importing replaces the stored payload instead of stacking a second one",
    );

    // Re-importing a linked extension as a copy ends the link, which is what
    // makes it portable again. With no explicit name the manifest names it.
    const unlinked = await app.invoke("update_extension_from_path", {
      extensionId: linked.id,
      name: null,
      path: repackedDir,
      link: false,
    });
    assert.equal(unlinked.linked_path, null);
    assert.equal(unlinked.source_kind, "unpacked");
    assert.equal(unlinked.name, "Donut E2E Unpacked v2");

    assert.match(
      await app.invokeError("add_unpacked_extension", {
        name: "Not An Extension",
        path: app.root,
        link: false,
      }),
      /EXTENSION_MANIFEST_MISSING/,
    );
    assert.match(
      await app.invokeError("update_extension_from_path", {
        extensionId: unlinked.id,
        name: null,
        path: path.join(app.root, "fixtures", "absent"),
        link: false,
      }),
      /EXTENSION_DIR_NOT_FOUND/,
    );

    for (const id of [copied.id, unlinked.id]) {
      await app.invoke("delete_extension", { extensionId: id });
    }
    assert.deepEqual(await app.invoke("list_extensions"), []);
    assert.ok(
      existsSync(path.join(unpackedDir, "manifest.json")),
      "importing a folder must never move or consume the user's copy of it",
    );

    // Importing from a link. The fixture server answers with a real CRX3
    // container, so this proves the importer unwraps the signed container to
    // the ZIP the store keeps rather than filing the container itself.
    const fixtureBase = process.env.DONUT_E2E_FIXTURE_URL;
    assert.ok(fixtureBase, "the fixture server URL has to reach the suite");
    const fetched = await app.invoke("fetch_extension_from_url", {
      url: `${fixtureBase}/extension.crx`,
    });
    assert.equal(fetched.name, CRX_EXTENSION_NAME);
    assert.equal(fetched.version, CRX_EXTENSION_VERSION);
    assert.equal(fetched.from_web_store, false);
    assert.equal(
      fetched.file_name,
      "extension.zip",
      "the stored payload is the ZIP, so it must not still be called a .crx",
    );
    assert.deepEqual(
      fetched.file_data.slice(0, 4),
      [0x50, 0x4b, 0x03, 0x04],
      "the CRX3 header has to be stripped, not stored",
    );

    const fromLink = await app.invoke("add_extension", {
      name: "Overridden By The Manifest",
      fileName: fetched.file_name,
      fileData: fetched.file_data,
    });
    assert.equal(fromLink.name, CRX_EXTENSION_NAME);
    assert.equal(fromLink.version, CRX_EXTENSION_VERSION);
    assert.equal(fromLink.source_kind, "archive");
    assert.equal(fromLink.file_type, "zip");

    // Assignable like any other extension: the link is only how it arrived.
    const linkGroup = await app.invoke("create_extension_group", {
      name: "Downloaded Extensions",
    });
    assert.deepEqual(
      (
        await app.invoke("add_extension_to_group", {
          groupId: linkGroup.id,
          extensionId: fromLink.id,
        })
      ).extension_ids,
      [fromLink.id],
    );
    await app.invoke("assign_extension_group_to_profile", {
      profileId: profile.id,
      extensionGroupId: linkGroup.id,
    });
    assert.equal(
      (
        await app.invoke("get_extension_group_for_profile", {
          profileId: profile.id,
        })
      ).id,
      linkGroup.id,
    );

    // A body that is not an extension is refused with the code, and nothing
    // is stored for it.
    assert.match(
      await app.invokeError("fetch_extension_from_url", {
        url: `${fixtureBase}/not-an-extension.zip`,
      }),
      /EXTENSION_NOT_AN_EXTENSION/,
    );
    for (const rejected of [
      "not a link at all",
      "https://example.invalid/downloads",
      "https://example.invalid/installer.exe",
      // 32 characters, but an extension id only uses a-p.
      "abcdefghijklmnopabcdefghijklmnoz",
      // Plain HTTP off loopback never crosses the wire, whatever it points at.
      "http://files.example.invalid/pack.crx",
    ]) {
      assert.match(
        await app.invokeError("fetch_extension_from_url", { url: rejected }),
        /EXTENSION_URL_INVALID/,
        rejected,
      );
    }
    assert.match(
      await app.invokeError("fetch_extension_from_url", {
        url: `${fixtureBase}/absent-extension.crx`,
      }),
      /EXTENSION_NOT_AN_EXTENSION|EXTENSION_DOWNLOAD_FAILED/,
    );
    assert.equal((await app.invoke("list_extensions")).length, 1);

    await app.invoke("assign_extension_group_to_profile", {
      profileId: profile.id,
      extensionGroupId: null,
    });
    await app.invoke("delete_extension_group", { groupId: linkGroup.id });
    await app.invoke("delete_extension", { extensionId: fromLink.id });
    assert.deepEqual(await app.invoke("list_extensions"), []);

    const vpn = await app.invoke("create_vpn_config_manual", {
      name: "E2E WireGuard",
      vpnType: "WireGuard",
      configData: wireGuardFixture(),
    });
    assert.equal(vpn.name, "E2E WireGuard");
    assert.equal(
      (await app.invoke("get_vpn_config", { vpnId: vpn.id })).id,
      vpn.id,
    );
    assert.equal((await app.invoke("list_vpn_configs")).length, 1);
    const updatedVpn = await app.invoke("update_vpn_config", {
      vpnId: vpn.id,
      name: "Updated WireGuard",
    });
    assert.equal(updatedVpn.name, "Updated WireGuard");
    const vpnFields = await app.invoke("get_vpn_config_fields", {
      vpnId: vpn.id,
    });
    assert.ok(vpnFields.privateKey && vpnFields.peerEndpoint);
    const editedFields = {
      ...vpnFields,
      peerEndpoint: "198.51.100.7:443",
      dns: "1.1.1.1",
    };
    await app.invoke("update_vpn_config", {
      vpnId: vpn.id,
      name: "Updated WireGuard",
      fields: editedFields,
    });
    assert.deepEqual(
      await app.invoke("get_vpn_config_fields", { vpnId: vpn.id }),
      editedFields,
    );
    assert.match(
      await app.invokeError("update_vpn_config", {
        vpnId: vpn.id,
        name: "Updated WireGuard",
        fields: { ...editedFields, privateKey: "short" },
      }),
      /PrivateKey is not valid base64/,
    );
    assert.equal(
      (await app.invoke("get_vpn_status", { vpnId: vpn.id })).connected,
      false,
    );
    assert.equal(
      (
        await app.invoke("update_profile_vpn", {
          profileId: profile.id,
          vpnId: vpn.id,
        })
      ).vpn_id,
      vpn.id,
    );
    assert.deepEqual(await app.invoke("list_active_vpn_connections"), []);
    await app.invoke("disconnect_vpn", { vpnId: vpn.id });
    const unknownVpnError = await app.invokeError("check_vpn_validity", {
      vpnId: "missing-vpn",
    });
    const normalizedVpnError = unknownVpnError.toLowerCase();
    assert.ok(
      normalizedVpnError.includes("not found") ||
        normalizedVpnError.includes("failed to start vpn worker"),
    );
    const importedVpn = await app.invoke("import_vpn_config", {
      content: wireGuardFixture(),
      filename: "imported.conf",
      name: "Imported WireGuard",
    });
    assert.equal(importedVpn.success, true);
    await app.invoke("delete_vpn_config", { vpnId: importedVpn.vpn_id });
    await app.invoke("delete_vpn_config", { vpnId: vpn.id });

    const dns = await app.invoke("set_custom_dns_config", {
      sources: [`${process.env.DONUT_E2E_FIXTURE_URL}/dns.txt`],
      blockDomains: [" Ads.Example.com ", "tracker.example"],
      allowDomains: ["safe.example"],
      allowlistMode: false,
    });
    assert.deepEqual(dns.block_domains, ["ads.example.com", "tracker.example"]);
    assert.deepEqual(dns.allow_domains, ["safe.example"]);
    const textExport = await app.invoke("export_custom_dns_rules", {
      format: "txt",
    });
    assert.equal(
      textExport,
      [
        `! source: ${process.env.DONUT_E2E_FIXTURE_URL}/dns.txt`,
        "@@safe.example",
        "ads.example.com",
        "tracker.example",
        "",
      ].join("\n"),
    );
    await app.invoke("import_custom_dns_rules", {
      format: "txt",
      content: "||malware.example^\n@@||allowed.example^\n",
    });
    const importedDns = await app.invoke("get_custom_dns_config");
    assert.ok(importedDns.block_domains.includes("malware.example"));
    assert.ok(importedDns.allow_domains.includes("allowed.example"));
    await app.invoke("refresh_dns_blocklists");
    const blocklistStatus = await app.invoke("get_dns_blocklist_cache_status");
    assert.equal(blocklistStatus.length, 5);
    assert.ok(
      blocklistStatus.every(
        (entry) => entry.is_cached && entry.is_fresh && entry.entry_count === 2,
      ),
    );

    await app.invoke("delete_profile", { profileId: profile.id });
  });
});

test("cookie import/copy/export, profile encryption, and traffic-stat read/clear paths", async () => {
  await withApp("entities-cookies-password", async (app) => {
    const source = await createProfile(app, "Cookie Source");
    const target = await createProfile(app, "Cookie Target");
    const cookieJson = JSON.stringify([
      {
        name: "session",
        value: "isolated-secret-cookie",
        domain: "fixture.local",
        path: "/",
        secure: false,
        httpOnly: true,
        sameSite: "lax",
        expirationDate: 2_000_000_000,
      },
    ]);
    const imported = await app.invoke("import_pasted_cookies", {
      profileId: source.id,
      content: cookieJson,
      site: null,
      mode: "merge",
      includeExpired: false,
    });
    assert.equal(imported.added, 1);
    assert.equal(imported.overwritten, 0);
    assert.equal(imported.deleted, 0);
    const cookies = await app.invoke("read_profile_cookies", {
      profileId: source.id,
    });
    assert.equal(cookies.total_count, 1);
    assert.equal(cookies.domains[0].cookies[0].value, "isolated-secret-cookie");
    const stats = await app.invoke("get_profile_cookie_stats", {
      profileId: source.id,
    });
    assert.equal(stats.total_count, 1);
    const copied = await app.invoke("copy_profile_cookies", {
      request: {
        source_profile_id: source.id,
        target_profile_ids: [target.id],
        selected_cookies: [{ domain: "fixture.local", name: "session" }],
      },
    });
    assert.equal(copied[0].cookies_copied, 1);
    assert.match(
      await app.invoke("export_profile_cookies", {
        profileId: target.id,
        format: "json",
      }),
      /isolated-secret-cookie/,
    );
    assert.match(
      await app.invoke("export_profile_cookies", {
        profileId: target.id,
        format: "netscape",
      }),
      /fixture\.local/,
    );

    const paste = [
      "# Netscape HTTP Cookie File",
      "#HttpOnly_.fixture.local\tTRUE\t/\tFALSE\t2000000000\tpasted\tpasted-value",
    ].join("\n");
    const analysis = await app.invoke("analyze_pasted_cookies", {
      profileId: target.id,
      content: paste,
      site: null,
    });
    assert.equal(analysis.format, "netscape");
    assert.equal(analysis.cookies.length, 1);
    assert.equal(analysis.cookies[0].name, "pasted");
    assert.equal(analysis.cookies[0].isHttpOnly, true);
    assert.equal(
      analysis.cookies[0].value,
      undefined,
      "the preview must never carry the cookie value",
    );
    assert.equal(analysis.siteRequired, false);
    assert.equal(analysis.expiredCount, 0);
    assert.equal(analysis.blockedBy, null);
    // The copied fixture.local cookie is the one row replace mode would clear.
    assert.equal(analysis.replaceDeleteCount, 1);

    const merged = await app.invoke("import_pasted_cookies", {
      profileId: target.id,
      content: paste,
      site: null,
      mode: "merge",
      includeExpired: false,
    });
    assert.equal(merged.added, 1);
    assert.equal(merged.deleted, 0);
    assert.equal(merged.skipped, 0);
    assert.equal(
      (await app.invoke("get_profile_cookie_stats", { profileId: target.id }))
        .total_count,
      2,
    );

    // Both spellings of the pasted site go, and only they do.
    const replacedPaste = await app.invoke("import_pasted_cookies", {
      profileId: target.id,
      content: paste,
      site: null,
      mode: "replaceMatchingSites",
      includeExpired: false,
    });
    assert.equal(replacedPaste.deleted, 2);
    assert.equal(replacedPaste.added, 1);
    const afterReplace = await app.invoke("read_profile_cookies", {
      profileId: target.id,
    });
    assert.equal(afterReplace.total_count, 1);
    assert.equal(afterReplace.domains[0].cookies[0].name, "pasted");

    await app.invoke("set_profile_password", {
      profileId: source.id,
      password: "correct horse battery staple",
    });
    assert.equal(
      await app.invoke("is_profile_locked", { profileId: source.id }),
      false,
    );
    const wrong = await app.invokeError("verify_profile_password", {
      profileId: source.id,
      password: "wrong password",
    });
    assert.match(wrong, /INCORRECT_PASSWORD/);
    await app.invoke("verify_profile_password", {
      profileId: source.id,
      password: "correct horse battery staple",
    });
    await app.invoke("change_profile_password", {
      profileId: source.id,
      oldPassword: "correct horse battery staple",
      newPassword: "new correct horse battery staple",
    });
    await app.invoke("lock_profile", { profileId: source.id });
    assert.equal(
      await app.invoke("is_profile_locked", { profileId: source.id }),
      true,
    );
    await app.invoke("unlock_profile", {
      profileId: source.id,
      password: "new correct horse battery staple",
    });
    await app.invoke("remove_profile_password", {
      profileId: source.id,
      password: "new correct horse battery staple",
    });
    assert.equal(
      await app.invoke("is_profile_locked", { profileId: source.id }),
      false,
    );

    assert.deepEqual(
      await app.invoke("get_profile_activity", { profileId: source.id }),
      { launches: 0, run_seconds: 0 },
    );
    const sharedBookmarks = [{ title: "Docs", url: "https://docs.example" }];
    assert.deepEqual(await app.invoke("get_shared_bookmarks"), []);
    assert.deepEqual(
      await app.invoke("set_shared_bookmarks", { bookmarks: sharedBookmarks }),
      sharedBookmarks,
    );
    assert.deepEqual(await app.invoke("get_shared_bookmarks"), sharedBookmarks);
    await app.invoke("set_shared_bookmarks", { bookmarks: [] });
    const bookmarksFile = path.join(app.dataRoot, "Bookmarks");
    await writeFile(
      bookmarksFile,
      JSON.stringify({
        roots: {
          bookmark_bar: {
            type: "folder",
            name: "Bar",
            children: [
              { type: "url", name: "Docs", url: "https://docs.example" },
            ],
          },
        },
      }),
    );
    assert.deepEqual(
      await app.invoke("read_bookmarks_file", { path: bookmarksFile }),
      sharedBookmarks,
    );
    assert.match(
      await app.invokeError("read_bookmarks_file", {
        path: path.join(app.dataRoot, "missing"),
      }),
      /BOOKMARKS_FILE_INVALID/,
    );
    assert.deepEqual(await app.invoke("check_extension_updates"), []);
    assert.match(
      await app.invokeError("update_extension_from_store", {
        extensionId: "missing",
        acceptNewPermissions: false,
      }),
      /EXTENSION_NOT_FOUND/,
    );
    assert.deepEqual(await app.invoke("get_all_traffic_snapshots"), []);
    assert.equal(
      await app.invoke("get_profile_traffic_snapshot", {
        profileId: source.id,
      }),
      null,
    );
    assert.equal(
      await app.invoke("get_traffic_stats_for_period", {
        profileId: source.id,
        seconds: 3600,
      }),
      null,
    );
    await app.invoke("clear_profile_traffic_stats", { profileId: source.id });
    await app.invoke("clear_all_traffic_stats");

    await app.invoke("delete_selected_profiles", {
      profileIds: [source.id, target.id],
    });
  });
});

test("a storage state file moves cookies and Local Storage into a closed profile and back out", async () => {
  await withApp("entities-storage-state", async (app) => {
    const profile = await createProfile(app, "Storage State");
    assert.deepEqual(
      await app.invoke("get_profile_local_storage_stats", {
        profileId: profile.id,
      }),
      { origins: 0, items: 0 },
      "a new profile has no Local Storage yet",
    );

    const state = {
      cookies: [
        {
          name: "sid",
          value: "storage-state-cookie",
          domain: ".shop.example",
          path: "/",
          expires: 2_000_000_000,
          httpOnly: true,
          secure: true,
          sameSite: "Lax",
        },
      ],
      origins: [
        {
          origin: "https://shop.example",
          localStorage: [
            { name: "cart", value: "3 items" },
            { name: "lang", value: "日本語" },
          ],
        },
        // The same site spelled with its default port and a path.
        {
          origin: "https://SHOP.example:443/checkout",
          localStorage: [{ name: "step", value: "2" }],
        },
        {
          origin: "https://mail.example",
          localStorage: [{ name: "token", value: "t" }],
        },
      ],
    };
    const imported = await app.invoke("import_profile_storage_state", {
      profileId: profile.id,
      content: JSON.stringify(state),
    });
    assert.equal(imported.origins, 2);
    assert.equal(imported.items, 4);
    assert.equal(imported.cookies_imported, 1);
    assert.deepEqual(
      await app.invoke("get_profile_local_storage_stats", {
        profileId: profile.id,
      }),
      { origins: 2, items: 4 },
    );

    const exported = JSON.parse(
      await app.invoke("export_profile_storage_state", {
        profileId: profile.id,
        includeCookies: true,
      }),
    );
    const shop = exported.origins.find(
      (o) => o.origin === "https://shop.example",
    );
    assert.deepEqual(
      Object.fromEntries(shop.localStorage.map((i) => [i.name, i.value])),
      { cart: "3 items", lang: "日本語", step: "2" },
    );
    const cookie = exported.cookies.find((c) => c.name === "sid");
    assert.equal(cookie.value, "storage-state-cookie");
    assert.equal(cookie.sameSite, "Lax");
    assert.equal(cookie.httpOnly, true);
    const withoutCookies = JSON.parse(
      await app.invoke("export_profile_storage_state", {
        profileId: profile.id,
        includeCookies: false,
      }),
    );
    assert.deepEqual(withoutCookies.cookies, []);

    // A second import replaces an item by name and keeps the others.
    await app.invoke("import_profile_storage_state", {
      profileId: profile.id,
      content: JSON.stringify({
        origins: [
          {
            origin: "https://shop.example",
            localStorage: [{ name: "cart", value: "empty" }],
          },
        ],
      }),
    });
    const again = JSON.parse(
      await app.invoke("export_profile_storage_state", {
        profileId: profile.id,
        includeCookies: false,
      }),
    );
    const shopAgain = again.origins.find(
      (o) => o.origin === "https://shop.example",
    );
    assert.equal(
      shopAgain.localStorage.find((i) => i.name === "cart").value,
      "empty",
    );
    assert.equal(shopAgain.localStorage.length, 3);

    for (const [content, code] of [
      ["not json", /STORAGE_STATE_INVALID/],
      [
        JSON.stringify({
          origins: [{ origin: "file:///etc", localStorage: [] }],
        }),
        /LOCAL_STORAGE_ORIGIN_INVALID/,
      ],
    ]) {
      assert.match(
        await app.invokeError("import_profile_storage_state", {
          profileId: profile.id,
          content,
        }),
        code,
      );
    }

    const ephemeral = await app.invoke("create_browser_profile_new", {
      name: "Storage Ephemeral",
      browserStr: "wayfern",
      version: TEST_BROWSER_VERSION,
      releaseType: "stable",
      proxyId: null,
      vpnId: null,
      wayfernConfig: { identity_id: TEST_IDENTITY_ID },
      groupId: null,
      ephemeral: true,
      dnsBlocklist: null,
      launchHook: null,
    });
    assert.match(
      await app.invokeError("get_profile_local_storage_stats", {
        profileId: ephemeral.id,
      }),
      /LOCAL_STORAGE_EPHEMERAL/,
    );

    const storage = await app.invoke("get_ephemeral_storage_status");
    assert.deepEqual(Object.keys(storage).sort(), ["in_memory", "reason"]);
    if (process.platform === "win32") {
      assert.equal(storage.in_memory, storage.reason === null);
      if (storage.reason !== null) {
        assert.match(storage.reason, /^winfsp_(missing|error)$/);
      }
    } else {
      assert.deepEqual(storage, { in_memory: true, reason: null });
    }
  });
});

test("oversized site data is found, moved aside without touching logins, and its backup deleted", async () => {
  await withApp("entities-site-storage", async (app) => {
    const profile = await createProfile(app, "Site Storage");
    const dataDir = path.join(
      app.dataRoot,
      "data",
      "profiles",
      profile.id,
      "profile",
    );
    const site = path.join(
      dataDir,
      "Default",
      "IndexedDB",
      "https_studio.example_0",
    );
    await mkdir(path.join(site, "1.indexeddb.blob"), { recursive: true });
    // Sparse: 3 GiB to the size check, nothing on the disk.
    const big = await open(path.join(site, "1.indexeddb.blob", "blob"), "w");
    await big.truncate(3 * 1024 ** 3);
    await big.close();
    await mkdir(path.join(dataDir, "Default", "Network"), { recursive: true });
    await writeFile(
      path.join(dataDir, "Default", "Network", "Cookies"),
      "cookie-db",
    );
    await writeFile(path.join(dataDir, "Default", "Login Data"), "logins");

    const report = await app.invoke("get_profile_site_storage", {
      profileId: profile.id,
    });
    assert.equal(report.threshold_bytes, 2 * 1024 ** 3);
    assert.equal(report.oversized.length, 1);
    const [oversized] = report.oversized;
    assert.equal(oversized.origin, "https://studio.example");
    assert.equal(oversized.kind, "indexed_db");
    assert.equal(oversized.bytes, 3 * 1024 ** 3);

    assert.match(
      await app.invokeError("repair_profile_site_storage", {
        profileId: profile.id,
        storageIds: ["Default/IndexedDB/../../Local State"],
      }),
      /SITE_STORAGE_NOT_FOUND/,
    );

    const repaired = await app.invoke("repair_profile_site_storage", {
      profileId: profile.id,
      storageIds: [oversized.id],
    });
    assert.deepEqual(repaired.oversized, []);
    assert.equal(repaired.backups.length, 1);
    assert.equal(repaired.backups[0].origin, "https://studio.example");
    assert.equal(existsSync(site), false);
    const idb = await readdir(path.join(dataDir, "Default", "IndexedDB"));
    assert.equal(idb.length, 1);
    assert.match(idb[0], /^https_studio\.example_0\.donut-backup-\d{8}-\d{6}$/);
    assert.equal(
      await readFile(
        path.join(dataDir, "Default", "Network", "Cookies"),
        "utf8",
      ),
      "cookie-db",
    );
    assert.equal(
      await readFile(path.join(dataDir, "Default", "Login Data"), "utf8"),
      "logins",
    );

    const cleaned = await app.invoke("delete_profile_site_storage_backup", {
      profileId: profile.id,
      backupId: repaired.backups[0].id,
    });
    assert.deepEqual(cleaned.backups, []);
    assert.deepEqual(
      await readdir(path.join(dataDir, "Default", "IndexedDB")),
      [],
    );
    assert.match(
      await app.invokeError("delete_profile_site_storage_backup", {
        profileId: profile.id,
        backupId: repaired.backups[0].id,
      }),
      /SITE_STORAGE_NOT_FOUND/,
    );
  });
});

test("2FA keys stay sealed on this device, hand out codes, and go with their profile", async () => {
  await withApp("entities-two-factor", async (app) => {
    const secret = "JBSWY3DPEHPK3PXP";
    const quick = await app.invoke("generate_totp_code", {
      key: ` ${secret.toLowerCase()} `,
    });
    assert.match(quick.code, /^\d{6}$/);
    assert.equal(quick.valid_until % 30, 0);
    assert.match(
      await app.invokeError("generate_totp_code", { key: "not a key" }),
      /TOTP_KEY_INVALID/,
    );

    const profile = await createProfile(app, "Two Factor Profile");
    assert.match(
      await app.invokeError("add_profile_totp", {
        profileId: profile.id,
        label: "",
        key: "otpauth://hotp/x?secret=JBSWY3DPEHPK3PXP&counter=1",
      }),
      /TOTP_KEY_INVALID/,
    );
    const entry = await app.invoke("add_profile_totp", {
      profileId: profile.id,
      label: "",
      key: `otpauth://totp/Shop:alice@example.com?secret=${secret}&issuer=Shop&digits=8`,
    });
    assert.equal(entry.label, "Shop", "the issuer names an unlabelled key");
    assert.equal(entry.account, "alice@example.com");
    assert.equal(entry.digits, 8);
    const listed = await app.invoke("list_profile_totp", {
      profileId: profile.id,
    });
    assert.equal(listed.length, 1);
    assert.ok(
      !JSON.stringify(listed).includes(secret),
      "the window never receives the key",
    );
    const codes = await app.invoke("get_profile_totp_codes", {
      profileId: profile.id,
    });
    assert.equal(codes[0].id, entry.id);
    assert.match(codes[0].code, /^\d{8}$/);

    const sealed = path.join(
      app.dataRoot,
      "data",
      "data",
      "totp",
      `${profile.id}.dat`,
    );
    const onDisk = await readFile(sealed);
    assert.ok(
      !onDisk.toString("latin1").includes(secret) &&
        !onDisk.toString("latin1").includes("alice"),
      "the key file is sealed",
    );
    const metadata = await readFile(
      path.join(app.dataRoot, "data", "profiles", profile.id, "metadata.json"),
      "utf8",
    );
    assert.ok(
      !metadata.includes(secret),
      "profile metadata, which syncs, has no key",
    );

    await app.invoke("delete_profile_totp", {
      profileId: profile.id,
      entryId: entry.id,
    });
    assert.deepEqual(
      await app.invoke("list_profile_totp", { profileId: profile.id }),
      [],
    );
    assert.match(
      await app.invokeError("delete_profile_totp", {
        profileId: profile.id,
        entryId: entry.id,
      }),
      /TOTP_ENTRY_NOT_FOUND/,
    );

    await app.invoke("add_profile_totp", {
      profileId: profile.id,
      label: "Mail",
      key: secret,
    });
    assert.ok(existsSync(sealed));
    await app.invoke("delete_profile", { profileId: profile.id });
    await app.invoke("purge_trashed_profile", { profileId: profile.id });
    assert.ok(
      !existsSync(sealed),
      "a purged profile takes its 2FA keys with it",
    );
  });
});

test("bulk edit changes only the ticked settings, checks every value first, and skips no-ops", async () => {
  await withApp("entities-bulk-edit", async (app) => {
    const first = await createProfile(app, "Bulk One");
    const second = await createProfile(app, "Bulk Two");
    const untouched = await createProfile(app, "Bulk Untouched");
    const group = await app.invoke("create_profile_group", {
      name: "Bulk Group",
    });
    const status = await app.invoke("create_profile_status", {
      name: "Warming",
      color: "#eab308",
    });
    const ids = [first.id, second.id];
    const byId = async () =>
      new Map(
        (await app.invoke("list_browser_profiles")).map((p) => [p.id, p]),
      );

    for (const [patch, code] of [
      [{ status_id: "missing" }, /PROFILE_STATUS_NOT_FOUND/],
      [{ group_id: "missing" }, /GROUP_NOT_FOUND/],
      [{ webrtc_mode: "leak" }, /WEBRTC_MODE_INVALID/],
      [{ dns_blocklist: "everything" }, /DNS_BLOCKLIST_INVALID/],
      [{ start_urls: ["file:///etc/passwd"] }, /START_URL_INVALID/],
      [{ note: "kept?", nickname: "unknown field" }, /nickname/],
    ]) {
      assert.match(
        await app.invokeError("bulk_update_profiles", {
          profileIds: ids,
          patch,
        }),
        code,
      );
    }
    assert.match(
      await app.invokeError("bulk_update_profiles", {
        profileIds: [first.id, "00000000-0000-4000-8000-000000000000"],
        patch: { note: "never written" },
      }),
      /not found/i,
    );
    for (const profile of (await byId()).values()) {
      assert.equal(profile.note ?? null, null, "a refused batch changes none");
    }

    assert.equal(
      await app.invoke("bulk_update_profiles", {
        profileIds: ids,
        patch: {
          status_id: status.id,
          tags_add: ["bulk", "shop"],
          note: "  Bulk note  ",
          group_id: group.id,
          start_urls: ["shop.example"],
          dns_blocklist: "light",
          block_images: true,
          webrtc_mode: "block",
        },
      }),
      2,
    );
    let profiles = await byId();
    for (const id of ids) {
      const profile = profiles.get(id);
      assert.equal(profile.status_id, status.id);
      assert.deepEqual(profile.tags, ["bulk", "shop"]);
      assert.equal(profile.note, "Bulk note");
      assert.equal(profile.group_id, group.id);
      assert.deepEqual(profile.start_urls, ["https://shop.example/"]);
      assert.equal(profile.dns_blocklist, "light");
      assert.equal(profile.wayfern_config.block_images, true);
      assert.equal(profile.wayfern_config.webrtc_mode, "block");
      assert.equal(
        profile.wayfern_config.identity_id,
        TEST_IDENTITY_ID,
        "the device stays unless asked",
      );
    }
    const other = profiles.get(untouched.id);
    assert.deepEqual(other.tags ?? [], []);
    assert.equal(other.status_id ?? null, null);
    assert.equal(other.group_id ?? null, null);

    assert.equal(
      await app.invoke("bulk_update_profiles", {
        profileIds: ids,
        patch: { status_id: status.id, tags_add: ["bulk"] },
      }),
      0,
      "a patch that changes nothing saves nothing",
    );

    assert.equal(
      await app.invoke("bulk_update_profiles", {
        profileIds: ids,
        patch: {
          tags_remove: ["shop"],
          note: null,
          group_id: null,
          new_device: true,
        },
      }),
      2,
    );
    profiles = await byId();
    for (const id of ids) {
      const profile = profiles.get(id);
      assert.deepEqual(profile.tags, ["bulk"]);
      assert.equal(profile.note ?? null, null);
      assert.equal(profile.group_id ?? null, null);
      assert.equal(profile.status_id, status.id, "left out means kept");
      assert.equal(profile.wayfern_config.identity_id ?? null, null);
      assert.equal(profile.wayfern_config.block_images, true);
    }
    assert.deepEqual((await app.invoke("get_all_tags")).sort(), ["bulk"]);
  });
});

test("templates keep settings but never a device, and a batch stops at the hourly allowance", async () => {
  await withApp(
    "entities-templates",
    async (app) => {
      const status = await app.invoke("create_profile_status", {
        name: "Fresh",
        color: "#22c55e",
      });
      const profile = await createProfile(app, "Template Source");
      await app.invoke("update_profile_note", {
        profileId: profile.id,
        note: "login for one shop",
      });
      await app.invoke("bulk_update_profiles", {
        profileIds: [profile.id],
        patch: {
          status_id: status.id,
          tags_add: ["shop"],
          start_urls: ["shop.example"],
          block_images: true,
        },
      });

      const saved = await app.invoke("save_profile_template_from_profile", {
        profileId: profile.id,
        name: " Shop ",
      });
      assert.equal(saved.name, "Shop");
      assert.equal(saved.settings.status_id, status.id);
      assert.deepEqual(saved.settings.tags, ["shop"]);
      assert.deepEqual(saved.settings.start_urls, ["https://shop.example/"]);
      assert.equal(saved.settings.note, null, "a note belongs to its profile");
      assert.equal(saved.settings.wayfern_config.block_images, true);
      assert.equal(
        saved.settings.wayfern_config.fingerprint ?? null,
        null,
        "a template never carries the source profile's device",
      );
      assert.equal(saved.settings.wayfern_config.identity_id ?? null, null);

      assert.match(
        await app.invokeError("save_profile_template_from_profile", {
          profileId: profile.id,
          name: "shop",
        }),
        /TEMPLATE_EXISTS/,
      );
      for (const [settings, code] of [
        [{ proxy_id: "p", vpn_id: "v" }, /PROXY_AND_VPN_MUTUALLY_EXCLUSIVE/],
        [{ status_id: "missing" }, /PROFILE_STATUS_NOT_FOUND/],
        [{ start_urls: ["file:///etc/passwd"] }, /START_URL_INVALID/],
      ]) {
        assert.match(
          await app.invokeError("create_profile_template", {
            name: "Broken",
            settings,
          }),
          code,
        );
      }
      assert.match(
        await app.invokeError("create_profile_template", {
          name: "x".repeat(61),
          settings: {},
        }),
        /TEMPLATE_NAME_TOO_LONG/,
      );

      const mail = await app.invoke("create_profile_template", {
        name: "Mail",
        settings: {
          name_prefix: " Mail ",
          tags: ["mail", " mail "],
          ephemeral: true,
          clear_on_close: true,
          wayfern_config: { identity_id: TEST_IDENTITY_ID, os: "linux" },
        },
      });
      assert.equal(mail.settings.name_prefix, "Mail");
      assert.deepEqual(mail.settings.tags, ["mail"]);
      assert.equal(mail.settings.clear_on_close, false);
      assert.equal(mail.settings.wayfern_config.fingerprint ?? null, null);
      assert.deepEqual(
        (await app.invoke("list_profile_templates")).map((t) => t.name),
        ["Shop", "Mail"],
      );

      const renamed = await app.invoke("update_profile_template", {
        templateId: mail.id,
        name: "Webmail",
        settings: { ...mail.settings, tags: ["webmail"] },
      });
      assert.equal(renamed.name, "Webmail");
      assert.deepEqual(renamed.settings.tags, ["webmail"]);
      assert.ok(renamed.updated_at >= mail.updated_at);
      assert.match(
        await app.invokeError("update_profile_template", {
          templateId: mail.id,
          name: "SHOP",
          settings: {},
        }),
        /TEMPLATE_EXISTS/,
      );

      for (const count of [0, 101]) {
        assert.match(
          await app.invokeError("bulk_create_profiles", {
            settings: saved.settings,
            name: "Batch",
            count,
          }),
          /BULK_CREATE_COUNT_INVALID/,
        );
      }
      // Nothing to stop: cancelling with no batch running is harmless.
      await app.invoke("cancel_bulk_create_profiles");

      await app.invoke("delete_profile_template", { templateId: mail.id });
      assert.match(
        await app.invokeError("delete_profile_template", {
          templateId: mail.id,
        }),
        /TEMPLATE_NOT_FOUND/,
      );
      assert.deepEqual(
        (await app.invoke("list_profile_templates")).map((t) => t.id),
        [saved.id],
      );
    },
    { seedDownloadedBrowser: true },
  );
});

test("deleted profiles land in the trash and come back intact on restore", async () => {
  await withApp("entities-trash", async (app) => {
    assert.deepEqual(await app.invoke("list_trashed_profiles"), []);

    const group = await app.invoke("create_profile_group", {
      name: "Trash Group",
    });
    const created = await app.invoke("create_browser_profile_new", {
      name: "Recoverable",
      browserStr: "wayfern",
      version: TEST_BROWSER_VERSION,
      releaseType: "stable",
      proxyId: null,
      vpnId: null,
      wayfernConfig: {
        identity_id: "identity-e2e",
        identity_overrides: JSON.stringify({ userAgent: "Custom UA" }),
        location: JSON.stringify({
          timezone: "Europe/Berlin",
          language: "de-DE",
        }),
      },
      groupId: group.id,
      ephemeral: false,
      dnsBlocklist: null,
      launchHook: null,
    });
    await app.invoke("update_profile_tags", {
      profileId: created.id,
      tags: ["shop", "eu"],
    });
    const before = (await app.invoke("list_browser_profiles")).find(
      (item) => item.id === created.id,
    );
    assert.equal(before.wayfern_config.identity_id, "identity-e2e");
    assert.deepEqual(before.tags, ["shop", "eu"]);
    assert.equal(before.group_id, group.id);

    // Real files to carry through the move, plus a cache the trash must drop.
    const profilesDir = path.join(app.dataRoot, "data", "profiles");
    const dataDir = path.join(profilesDir, created.id, "profile");
    await mkdir(path.join(dataDir, "Default"), { recursive: true });
    await writeFile(path.join(dataDir, "Default", "Cookies"), "cookie-db");
    await mkdir(path.join(dataDir, "Cache"), { recursive: true });
    await writeFile(path.join(dataDir, "Cache", "blob"), "cache-bytes");

    await app.invoke("delete_profile", { profileId: created.id });
    assert.equal(
      (await app.invoke("list_browser_profiles")).some(
        (item) => item.id === created.id,
      ),
      false,
    );
    const trashed = await app.invoke("list_trashed_profiles");
    assert.equal(trashed.length, 1);
    assert.equal(trashed[0].id, created.id);
    assert.equal(trashed[0].name, "Recoverable");
    assert.equal(trashed[0].browser, "wayfern");
    assert.equal(trashed[0].version, TEST_BROWSER_VERSION);
    assert.equal(trashed[0].group_id, group.id);
    assert.equal(trashed[0].password_protected, false);
    assert.equal(trashed[0].sync_enabled, false);
    assert.equal(
      trashed[0].expires_at - trashed[0].deleted_at,
      30 * 24 * 60 * 60,
    );
    assert.ok(trashed[0].size_bytes > 0);
    const trashDir = path.join(app.dataRoot, "data", "trash");
    const entryDir = path.join(trashDir, created.id);
    assert.ok(existsSync(path.join(entryDir, "profile.json")));
    assert.ok(existsSync(path.join(entryDir, "manifest.json")));
    assert.equal(
      await readFile(
        path.join(entryDir, "profile", "Default", "Cookies"),
        "utf8",
      ),
      "cookie-db",
    );
    assert.equal(
      existsSync(path.join(entryDir, "profile", "Cache")),
      false,
      "caches are pruned before the move",
    );
    assert.equal(existsSync(path.join(profilesDir, created.id)), false);

    // A live profile carrying the same name pushes the restored one to a suffix.
    const namesake = await createProfile(app, "Recoverable");
    const restored = await app.invoke("restore_trashed_profile", {
      profileId: created.id,
    });
    assert.equal(restored.id, created.id);
    assert.equal(restored.name, "Recoverable (restored)");
    assert.deepEqual(restored.wayfern_config, before.wayfern_config);
    assert.deepEqual(restored.tags, before.tags);
    assert.equal(restored.group_id, group.id);
    assert.ok(restored.updated_at >= (before.updated_at ?? 0));
    const live = (await app.invoke("list_browser_profiles")).find(
      (item) => item.id === created.id,
    );
    assert.deepEqual(live.wayfern_config, before.wayfern_config);
    assert.deepEqual(live.tags, before.tags);
    assert.equal(
      await readFile(
        path.join(profilesDir, created.id, "profile", "Default", "Cookies"),
        "utf8",
      ),
      "cookie-db",
    );
    assert.equal(existsSync(entryDir), false);
    assert.deepEqual(await app.invoke("list_trashed_profiles"), []);
    assert.match(
      await app.invokeError("restore_trashed_profile", {
        profileId: created.id,
      }),
      /TRASH_ENTRY_NOT_FOUND/,
    );

    // A group deleted while the profile sat in the trash is not resurrected.
    await app.invoke("delete_profile", { profileId: created.id });
    await app.invoke("delete_profile_group", { groupId: group.id });
    const restoredWithoutGroup = await app.invoke("restore_trashed_profile", {
      profileId: created.id,
    });
    assert.equal(restoredWithoutGroup.id, created.id);
    assert.equal(restoredWithoutGroup.group_id, null);
    assert.deepEqual(
      restoredWithoutGroup.wayfern_config,
      before.wayfern_config,
    );

    // Delete again, then purge: gone for good.
    await app.invoke("delete_profile", { profileId: created.id });
    assert.equal((await app.invoke("list_trashed_profiles")).length, 1);
    await app.invoke("purge_trashed_profile", { profileId: created.id });
    assert.deepEqual(await app.invoke("list_trashed_profiles"), []);
    assert.equal(existsSync(entryDir), false);
    assert.equal(existsSync(path.join(profilesDir, created.id)), false);
    assert.match(
      await app.invokeError("purge_trashed_profile", {
        profileId: created.id,
      }),
      /TRASH_ENTRY_NOT_FOUND/,
    );

    // An explicit permanent delete never lands in the trash.
    const doomed = await createProfile(app, "Doomed");
    await app.invoke("delete_profile", {
      profileId: doomed.id,
      permanent: true,
    });
    assert.deepEqual(await app.invoke("list_trashed_profiles"), []);
    assert.equal(existsSync(path.join(trashDir, doomed.id)), false);
    assert.equal(existsSync(path.join(profilesDir, doomed.id)), false);

    // A bulk delete trashes every profile; emptying the trash clears them all.
    const bulkA = await createProfile(app, "Bulk A");
    const bulkB = await createProfile(app, "Bulk B");
    await app.invoke("delete_selected_profiles", {
      profileIds: [bulkA.id, bulkB.id],
    });
    assert.deepEqual(
      (await app.invoke("list_trashed_profiles"))
        .map((entry) => entry.name)
        .sort(),
      ["Bulk A", "Bulk B"],
    );
    assert.equal(await app.invoke("empty_trash"), 2);
    assert.deepEqual(await app.invoke("list_trashed_profiles"), []);
    assert.equal(existsSync(path.join(trashDir, bulkA.id)), false);

    // Restore refuses an entry whose id a live profile already carries.
    const conflictDir = path.join(trashDir, namesake.id);
    await mkdir(conflictDir, { recursive: true });
    await writeFile(
      path.join(conflictDir, "profile.json"),
      JSON.stringify(namesake),
    );
    await writeFile(
      path.join(conflictDir, "manifest.json"),
      JSON.stringify({
        deleted_at: 1,
        expires_at: 4_102_444_800,
        size_bytes: 0,
        original_name: namesake.name,
      }),
    );
    assert.match(
      await app.invokeError("restore_trashed_profile", {
        profileId: namesake.id,
      }),
      /TRASH_RESTORE_CONFLICT/,
    );
    await app.invoke("purge_trashed_profile", { profileId: namesake.id });
    assert.deepEqual(await app.invoke("list_trashed_profiles"), []);

    await app.invoke("delete_profile", {
      profileId: namesake.id,
      permanent: true,
    });
    assert.deepEqual(await app.invoke("list_browser_profiles"), []);
  });
});

test("proxies, VPNs, groups and templates go to the trash and come back as they were", async () => {
  await withApp("entities-entity-trash", async (app) => {
    const entityTrash = path.join(app.dataRoot, "data", "trash", "entities");
    const proxySettings = (port) => ({
      proxy_type: "socks5",
      host: "127.0.0.1",
      port,
      username: "trash-user",
      password: "trash-pass",
    });
    assert.deepEqual(await app.invoke("list_trashed_entities"), []);

    const proxy = await app.invoke("create_stored_proxy", {
      name: "Trash Proxy",
      proxySettings: proxySettings(9),
    });
    const profile = await createProfile(app, "Uses The Proxy");
    await app.invoke("update_profile_proxy", {
      profileId: profile.id,
      proxyId: proxy.id,
    });
    // A launch through a proxy that is not there would go out direct.
    assert.match(
      await app.invokeError("trash_entity", { kind: "proxy", id: proxy.id }),
      /ENTITY_IN_USE/,
    );
    await app.invoke("update_profile_proxy", {
      profileId: profile.id,
      proxyId: null,
    });
    assert.deepEqual(
      await app.invoke("trash_entity", { kind: "proxy", id: proxy.id }),
      { trashed: true },
    );
    assert.equal(
      (await app.invoke("get_stored_proxies")).some(
        (item) => item.id === proxy.id,
      ),
      false,
    );
    assert.ok(existsSync(path.join(entityTrash, "proxy", proxy.id)));

    const group = await app.invoke("create_profile_group", {
      name: "Trash Group",
    });
    await app.invoke("assign_profiles_to_group", {
      profileIds: [profile.id],
      groupId: group.id,
    });
    await app.invoke("trash_entity", { kind: "group", id: group.id });
    assert.equal(
      (await app.invoke("list_browser_profiles")).find(
        (item) => item.id === profile.id,
      ).group_id,
      group.id,
      "a profile keeps its group while the group waits in the trash",
    );

    const vpn = await app.invoke("create_vpn_config_manual", {
      name: "Trash VPN",
      vpnType: "WireGuard",
      configData: wireGuardFixture(),
    });
    await app.invoke("trash_entity", { kind: "vpn", id: vpn.id });
    const vpnEntry = await readFile(
      path.join(entityTrash, "vpn", vpn.id, "entry.json"),
      "utf8",
    );
    assert.equal(
      vpnEntry.includes("PrivateKey ="),
      false,
      "a VPN stays sealed in the trash",
    );

    const template = await app.invoke("create_profile_template", {
      name: "Trash Template",
      settings: {},
    });
    await app.invoke("trash_entity", { kind: "template", id: template.id });

    const listed = await app.invoke("list_trashed_entities");
    assert.deepEqual(listed.map((item) => item.kind).sort(), [
      "group",
      "proxy",
      "template",
      "vpn",
    ]);
    const listedProxy = listed.find((item) => item.kind === "proxy");
    assert.equal(listedProxy.name, "Trash Proxy");
    assert.equal(listedProxy.detail, "socks5");
    assert.equal(
      listedProxy.expires_at - listedProxy.deleted_at,
      30 * 24 * 60 * 60,
    );
    assert.deepEqual(await app.invoke("list_trashed_profiles"), []);

    // A name taken meanwhile gets a suffix; the id and settings come back.
    await app.invoke("create_stored_proxy", {
      name: "Trash Proxy",
      proxySettings: proxySettings(10),
    });
    const restored = await app.invoke("restore_trashed_entity", {
      kind: "proxy",
      id: proxy.id,
    });
    assert.equal(restored.name, "Trash Proxy (restored)");
    assert.equal(restored.sync_stayed_off, false);
    assert.equal(
      (await app.invoke("get_stored_proxies")).find(
        (item) => item.id === proxy.id,
      ).proxy_settings.password,
      "trash-pass",
    );
    assert.match(
      await app.invokeError("restore_trashed_entity", {
        kind: "proxy",
        id: proxy.id,
      }),
      /TRASH_ENTRY_NOT_FOUND/,
    );

    await app.invoke("restore_trashed_entity", { kind: "group", id: group.id });
    assert.ok(
      (await app.invoke("get_groups_with_profile_counts")).some(
        (item) => item.id === group.id && item.count === 1,
      ),
    );
    await app.invoke("restore_trashed_entity", { kind: "vpn", id: vpn.id });
    assert.equal(
      (await app.invoke("get_vpn_config", { vpnId: vpn.id })).config_data,
      wireGuardFixture(),
    );

    await app.invoke("purge_trashed_entity", {
      kind: "template",
      id: template.id,
    });
    assert.equal(
      existsSync(path.join(entityTrash, "template", template.id)),
      false,
    );
    assert.match(
      await app.invokeError("purge_trashed_entity", {
        kind: "template",
        id: template.id,
      }),
      /TRASH_ENTRY_NOT_FOUND/,
    );
    assert.equal(
      (await app.invoke("list_profile_templates")).some(
        (item) => item.id === template.id,
      ),
      false,
    );

    // Emptying the trash takes entities with it.
    await app.invoke("trash_entity", { kind: "group", id: group.id });
    assert.equal(await app.invoke("empty_trash"), 1);
    assert.deepEqual(await app.invoke("list_trashed_entities"), []);

    // A selection goes in one call. A used or missing id stays and says why;
    // the rest still go, once each.
    const batch = [];
    for (const port of [11, 12])
      batch.push(
        await app.invoke("create_stored_proxy", {
          name: `Batch Proxy ${port}`,
          proxySettings: proxySettings(port),
        }),
      );
    await app.invoke("update_profile_proxy", {
      profileId: profile.id,
      proxyId: batch[1].id,
    });
    const outcome = await app.invoke("trash_entities", {
      kind: "proxy",
      ids: [batch[0].id, batch[1].id, "missing", batch[0].id],
    });
    assert.equal(outcome.trashed, true);
    assert.deepEqual(outcome.removed, [batch[0].id]);
    assert.deepEqual(
      outcome.failed.map((item) => item.id),
      [batch[1].id, "missing"],
    );
    assert.match(outcome.failed[0].error, /ENTITY_IN_USE/);
    assert.match(outcome.failed[1].error, /PROXY_NOT_FOUND/);
    const left = (await app.invoke("get_stored_proxies")).map(
      (item) => item.id,
    );
    assert.equal(left.includes(batch[0].id), false);
    assert.equal(left.includes(batch[1].id), true);
    assert.deepEqual(
      (await app.invoke("list_trashed_entities")).map((item) => item.id),
      [batch[0].id],
    );
  });
});

test("Delete at once erases a profile on the spot and keeps nothing in the trash", async () => {
  await withApp("entities-delete-at-once", async (app) => {
    const profilesDir = path.join(app.dataRoot, "data", "profiles");
    const trashDir = path.join(app.dataRoot, "data", "trash");
    const secret = "secret-cookie-db";
    const seed = async (profile) => {
      const dir = path.join(profilesDir, profile.id, "profile", "Default");
      await mkdir(dir, { recursive: true });
      await writeFile(path.join(dir, "Cookies"), secret);
      return path.join(dir, "Cookies");
    };

    // Switching to "Delete at once" empties what the trash already holds.
    const earlier = await createProfile(app, "Already Trashed");
    await seed(earlier);
    await app.invoke("delete_profile", { profileId: earlier.id });
    assert.equal((await app.invoke("list_trashed_profiles")).length, 1);
    const settings = await app.invoke("get_app_settings");
    await app.invoke("save_app_settings", {
      settings: { ...settings, trash_retention_days: 0 },
    });
    await app.waitFor(
      async () =>
        (await app.invoke("list_trashed_profiles")).length === 0 &&
        !existsSync(path.join(trashDir, earlier.id)),
      {
        description: "the trash empties once it is switched off",
        timeoutMs: 20_000,
        intervalMs: 250,
      },
    );

    const doomed = await createProfile(app, "Delete At Once");
    const cookies = await seed(doomed);
    // A handle opened before the delete still reads the file after the
    // unlink, so it shows whether the bytes were overwritten first. Windows
    // cannot remove a directory while a file in it is open.
    const handle = process.platform === "win32" ? null : await open(cookies);
    try {
      await app.invoke("delete_profile", { profileId: doomed.id });
      assert.equal(
        existsSync(path.join(profilesDir, doomed.id)),
        false,
        "the profile is erased before the delete returns",
      );
      assert.equal(existsSync(path.join(trashDir, doomed.id)), false);
      assert.deepEqual(await app.invoke("list_trashed_profiles"), []);
      assert.equal(
        (await app.invoke("list_browser_profiles")).some(
          (item) => item.id === doomed.id,
        ),
        false,
      );
      if (handle) {
        const { buffer, bytesRead } = await handle.read(
          Buffer.alloc(64),
          0,
          64,
          0,
        );
        assert.equal(bytesRead, secret.length);
        assert.ok(
          buffer.subarray(0, bytesRead).every((byte) => byte === 0),
          "the file is zeroed before it is unlinked",
        );
      }
    } finally {
      await handle?.close();
    }
  });
});

test("proxies distribute one to one, and group bookmarks reach the profile's Bookmarks file", async () => {
  await withApp("entities-distribution-bookmarks", async (app) => {
    const profiles = [];
    for (const name of ["Fleet 1", "Fleet 2", "Fleet 3", "Fleet 4"]) {
      profiles.push(await createProfile(app, name));
    }
    const proxies = [];
    for (const [index, name] of ["Exit A", "Exit B", "Exit C"].entries()) {
      proxies.push(
        await app.invoke("create_stored_proxy", {
          name,
          proxySettings: {
            proxy_type: "http",
            host: "127.0.0.1",
            port: 9001 + index,
            username: null,
            password: null,
          },
        }),
      );
    }

    const profileIds = profiles.map((profile) => profile.id);
    const proxyIds = proxies.map((proxy) => proxy.id);

    // Four profiles, three proxies: three pairs and one profile left alone.
    // The fourth must NEVER wrap around onto the first proxy.
    const plan = await app.invoke("plan_proxy_distribution", {
      profileIds,
      proxyIds,
      allowSharing: false,
    });
    assert.deepEqual(
      plan.pairs,
      proxyIds.map((proxyId, index) => ({
        profile_id: profileIds[index],
        proxy_id: proxyId,
      })),
    );
    assert.deepEqual(plan.unpaired_profile_ids, [profileIds[3]]);
    assert.deepEqual(plan.unused_proxy_ids, []);
    assert.deepEqual(plan.shared_proxy_ids, []);
    assert.deepEqual(plan.running_profile_ids, []);

    const results = await app.invoke("distribute_proxies_to_profiles", {
      pairs: plan.pairs,
    });
    assert.equal(results.length, 3);
    assert.ok(results.every((result) => result.ok));

    const afterDistribution = await app.invoke("list_browser_profiles");
    const proxyOf = (id) =>
      afterDistribution.find((profile) => profile.id === id).proxy_id;
    assert.equal(proxyOf(profileIds[0]), proxyIds[0]);
    assert.equal(proxyOf(profileIds[1]), proxyIds[1]);
    assert.equal(proxyOf(profileIds[2]), proxyIds[2]);
    assert.equal(proxyOf(profileIds[3]) ?? null, null);

    // A proxy someone else holds is refused by default and only offered once
    // the caller asks for sharing explicitly.
    const strict = await app.invoke("plan_proxy_distribution", {
      profileIds: [profileIds[3]],
      proxyIds: [proxyIds[0]],
      allowSharing: false,
    });
    assert.deepEqual(strict.pairs, []);
    assert.deepEqual(strict.shared_proxy_ids, [proxyIds[0]]);
    assert.deepEqual(strict.unpaired_profile_ids, [profileIds[3]]);

    const permissive = await app.invoke("plan_proxy_distribution", {
      profileIds: [profileIds[3]],
      proxyIds: [proxyIds[0]],
      allowSharing: true,
    });
    assert.deepEqual(permissive.pairs, [
      { profile_id: profileIds[3], proxy_id: proxyIds[0] },
    ]);

    // Per-profile failures never break the batch: one good pair still lands.
    const mixed = await app.invoke("distribute_proxies_to_profiles", {
      pairs: [
        { profile_id: profileIds[3], proxy_id: proxyIds[0] },
        { profile_id: profileIds[3], proxy_id: proxyIds[1] },
        {
          profile_id: profileIds[0],
          proxy_id: "00000000-0000-4000-8000-000000000000",
        },
      ],
    });
    assert.equal(mixed[0].ok, true);
    assert.equal(mixed[1].ok, false);
    assert.match(mixed[1].error, /PROFILE_PAIRED_TWICE/);
    assert.equal(mixed[2].ok, false);
    assert.match(mixed[2].error, /PROXY_NOT_FOUND/);
    assert.equal(
      (await app.invoke("list_browser_profiles")).find(
        (profile) => profile.id === profileIds[3],
      ).proxy_id,
      proxyIds[0],
    );

    // --- group bookmarks ---
    const group = await app.invoke("create_profile_group", {
      name: "Client Sites",
    });
    assert.deepEqual(
      await app.invoke("get_group_bookmarks", { groupId: group.id }),
      [],
    );

    const refused = await app.invokeError("set_group_bookmarks", {
      groupId: group.id,
      bookmarks: [{ title: "Keys", url: "file:///etc/passwd", folder: null }],
    });
    assert.match(refused, /URL_SCHEME_NOT_ALLOWED/);
    const unnamed = await app.invokeError("set_group_bookmarks", {
      groupId: group.id,
      bookmarks: [{ title: "  ", url: "https://ok.example", folder: null }],
    });
    assert.match(unnamed, /NAME_CANNOT_BE_EMPTY/);

    const saved = await app.invoke("set_group_bookmarks", {
      groupId: group.id,
      bookmarks: [
        { title: "Support", url: "https://support.example", folder: null },
        { title: "Console", url: "https://console.example", folder: "Ops" },
      ],
    });
    assert.equal(saved.length, 2);
    assert.equal(saved[1].folder, "Ops");
    assert.equal(
      (await app.invoke("get_groups_with_profile_counts")).find(
        (item) => item.id === group.id,
      ).bookmark_count,
      2,
    );

    const target = profiles[0];
    await app.invoke("assign_profiles_to_group", {
      profileIds: [target.id],
      groupId: group.id,
    });

    // Seed the profile's own Bookmarks file the way a real Chromium session
    // would have left it, so the write has something of the user's to preserve.
    const bookmarksFile = path.join(
      app.dataRoot,
      "data",
      "profiles",
      target.id,
      "profile",
      "Default",
      "Bookmarks",
    );
    await mkdir(path.dirname(bookmarksFile), { recursive: true });
    const permanentFolder = (id, name) => ({
      children: [],
      date_added: "13300000000000000",
      date_modified: "13300000000000000",
      guid: `0000000${id}-0000-4000-8000-000000000000`,
      id: String(id),
      name,
      type: "folder",
    });
    await writeFile(
      bookmarksFile,
      JSON.stringify({
        checksum: "0".repeat(32),
        roots: {
          bookmark_bar: {
            ...permanentFolder(1, "Bookmarks bar"),
            children: [
              {
                date_added: "13300000000000000",
                guid: "aaaaaaaa-0000-4000-8000-000000000000",
                id: "9",
                name: "My Bank",
                type: "url",
                url: "https://bank.example/",
              },
            ],
          },
          other: permanentFolder(2, "Other bookmarks"),
          synced: permanentFolder(3, "Mobile bookmarks"),
        },
        sync_metadata: "Zm9v",
        version: 1,
      }),
    );

    const readBookmarks = async () =>
      JSON.parse(await readFile(bookmarksFile, "utf8"));
    const managedFolderOf = (document) =>
      document.roots.bookmark_bar.children.filter(
        (child) =>
          child.type === "folder" &&
          child.meta_info?.donut_managed_group_bookmarks === "1",
      );

    assert.equal(
      await app.invoke("apply_group_bookmarks_to_profile", {
        profileId: target.id,
      }),
      true,
    );

    let document = await readBookmarks();
    let managed = managedFolderOf(document);
    assert.equal(managed.length, 1);
    assert.equal(managed[0].name, "Donut Group Bookmarks");
    assert.deepEqual(
      managed[0].children.map((child) => child.name),
      ["Support", "Ops"],
    );
    assert.deepEqual(
      managed[0].children[1].children.map((child) => child.url),
      ["https://console.example"],
    );
    // The user's own bookmark, the other roots and Chromium's opaque state all
    // survive; only the checksum is rewritten to describe the new tree.
    assert.equal(document.roots.bookmark_bar.children[0].name, "My Bank");
    assert.equal(document.sync_metadata, "Zm9v");
    assert.equal(document.version, 1);
    assert.notEqual(document.checksum, "0".repeat(32));
    assert.match(document.checksum, /^[0-9a-f]{32}$/);

    // Applying again is a no-op: the folder is not duplicated and the file is
    // not even rewritten.
    const firstWrite = await readFile(bookmarksFile, "utf8");
    assert.equal(
      await app.invoke("apply_group_bookmarks_to_profile", {
        profileId: target.id,
      }),
      false,
    );
    assert.equal(await readFile(bookmarksFile, "utf8"), firstWrite);

    // Removing a bookmark from the group removes it from the folder next time.
    await app.invoke("set_group_bookmarks", {
      groupId: group.id,
      bookmarks: [
        { title: "Support", url: "https://support.example", folder: null },
      ],
    });
    assert.equal(
      await app.invoke("apply_group_bookmarks_to_profile", {
        profileId: target.id,
      }),
      true,
    );
    document = await readBookmarks();
    managed = managedFolderOf(document);
    assert.equal(managed.length, 1);
    assert.deepEqual(
      managed[0].children.map((child) => child.name),
      ["Support"],
    );

    // Emptying the group takes the whole folder away and leaves the user's own.
    await app.invoke("set_group_bookmarks", {
      groupId: group.id,
      bookmarks: [],
    });
    assert.equal(
      await app.invoke("apply_group_bookmarks_to_profile", {
        profileId: target.id,
      }),
      true,
    );
    document = await readBookmarks();
    assert.deepEqual(managedFolderOf(document), []);
    assert.deepEqual(
      document.roots.bookmark_bar.children.map((child) => child.name),
      ["My Bank"],
    );

    // A profile in no group is left entirely alone.
    assert.equal(
      await app.invoke("apply_group_bookmarks_to_profile", {
        profileId: profileIds[1],
      }),
      false,
    );

    await app.invoke("delete_selected_profiles", { profileIds });
    await app.invoke("delete_profile_group", { groupId: group.id });
    for (const proxy of proxies) {
      await app.invoke("delete_stored_proxy", { proxyId: proxy.id });
    }
  });
});

test("custom launch arguments require Pro when community mode is off and can be cleared after access ends", async () => {
  await withApp(
    "entities-launch-args-free",
    async (app) => {
      assert.equal(await app.invoke("get_community_mode"), false);
      const profile = await createProfile(app, "Free Launch Arguments");
      const error = await app.invokeError("update_wayfern_config", {
        profileId: profile.id,
        config: { ...profile.wayfern_config, launch_args: ["--disable-gpu"] },
      });
      assert.match(error, /"code":"WAYFERN_LAUNCH_ARGS_REQUIRES_PRO"/);
      assert.deepEqual(
        (await app.invoke("list_browser_profiles"))[0].wayfern_config
          .launch_args ?? [],
        [],
      );
      const createError = await app.invokeError("create_browser_profile_new", {
        name: "Refused Launch Arguments",
        browserStr: "wayfern",
        version: profile.version,
        releaseType: "stable",
        wayfernConfig: {
          identity_id: TEST_IDENTITY_ID,
          launch_args: ["--disable-gpu"],
        },
      });
      assert.match(createError, /"code":"WAYFERN_LAUNCH_ARGS_REQUIRES_PRO"/);
      assert.equal((await app.invoke("list_browser_profiles")).length, 1);

      const metadata = path.join(
        app.dataRoot,
        "data",
        "profiles",
        profile.id,
        "metadata.json",
      );
      const stored = JSON.parse(await readFile(metadata, "utf8"));
      stored.wayfern_config.launch_args = ["--disable-gpu"];
      stored.updated_at = 1;
      await writeFile(metadata, JSON.stringify(stored));
      await app.invoke("update_wayfern_config", {
        profileId: profile.id,
        config: { ...stored.wayfern_config, launch_args: [] },
      });
      const cleared = (await app.invoke("list_browser_profiles"))[0];
      assert.deepEqual(cleared.wayfern_config.launch_args ?? [], []);
      assert.ok(cleared.updated_at > 1);
      assert.equal(
        cleared.wayfern_config.fingerprint,
        profile.wayfern_config.fingerprint,
      );
      assert.match(
        await app.invokeError("update_wayfern_config", {
          profileId: profile.id,
          config: {
            ...cleared.wayfern_config,
            fingerprint: '{"userAgent":"changed"}',
          },
        }),
        /"code":"FINGERPRINT_REQUIRES_PRO"/,
      );
    },
    {
      extraEnv: { WAYFERN_TEST_TOKEN: "" },
      // Community mode ships on (the default). This branch pins what an edit
      // sees when the install is not in it, which is the account-less plan
      // gate the suite always tested before community mode existed.
      settings: { community_mode: false },
    },
  );
});

test("custom launch arguments are unlocked in community mode and fingerprint edits still require Pro", async () => {
  await withApp(
    "entities-launch-args-community",
    async (app) => {
      assert.equal(await app.invoke("get_community_mode"), true);
      const profile = await createProfile(app, "Community Launch Arguments");
      // The edit the branch above is refused: the community set includes
      // browser automation, which is the entitlement the launch-argument gate
      // reads.
      await app.invoke("update_wayfern_config", {
        profileId: profile.id,
        config: {
          ...profile.wayfern_config,
          launch_args: [
            "  --disable-gpu  ",
            "--autoplay-policy=no-user-gesture-required",
          ],
        },
      });
      const metadata = path.join(
        app.dataRoot,
        "data",
        "profiles",
        profile.id,
        "metadata.json",
      );
      assert.deepEqual(
        JSON.parse(await readFile(metadata, "utf8")).wayfern_config.launch_args,
        ["--disable-gpu", "--autoplay-policy=no-user-gesture-required"],
      );
      // Clearing never needs the entitlement, in community mode as elsewhere.
      const saved = JSON.parse(await readFile(metadata, "utf8"));
      await app.invoke("update_wayfern_config", {
        profileId: profile.id,
        config: { ...saved.wayfern_config, launch_args: [] },
      });
      const cleared = (await app.invoke("list_browser_profiles"))[0];
      assert.deepEqual(cleared.wayfern_config.launch_args ?? [], []);
      // Fingerprint editing is not part of the community set: the Wayfern
      // engine checks the official plan token before it applies a
      // non-native identity, so the gate must stay shut here.
      assert.match(
        await app.invokeError("update_wayfern_config", {
          profileId: profile.id,
          config: {
            ...cleared.wayfern_config,
            fingerprint: '{"userAgent":"changed"}',
          },
        }),
        /"code":"FINGERPRINT_REQUIRES_PRO"/,
      );
    },
    { extraEnv: { WAYFERN_TEST_TOKEN: "" } },
  );
});

test("local capabilities follow community mode and the per-capability switches", async () => {
  await withApp("entities-local-capabilities", async (app) => {
    // Community mode is on and this suite is signed out, so the layer is
    // active. Every switch starts off: nothing is claimed by default.
    assert.equal(await app.invoke("get_community_mode"), true);
    const initial = await app.invoke("get_local_capabilities");
    assert.equal(initial.active, true);
    assert.equal(initial.mode, "official");
    for (const name of [
      "cookieBot",
      "agent",
      "scheduler",
      "remoteControl",
      "remoteSession",
      "team",
    ]) {
      assert.equal(initial[name].state, "off");
    }

    // The settings page saves the whole struct back. An enabled switch has to
    // survive that round trip and then report exactly what it still needs.
    const settings = await app.invoke("get_app_settings");
    settings.community_services = {
      ...settings.community_services,
      remote_control_local: true,
    };
    const saved = await app.invoke("save_app_settings", { settings });
    assert.equal(saved.community_services.remote_control_local, true);
    const checked = await app.invoke("check_local_capabilities");
    assert.equal(checked.active, true);
    assert.equal(checked.remoteControl.state, "needsSetup");
    assert.deepEqual(checked.remoteControl.missing, ["relayUrl"]);

    // An enabled local capability reports what it still needs instead of
    // pretending to be ready. This isolated root has a usable store but no
    // downloaded browser, so the local bot names exactly that.
    settings.community_services = {
      ...saved.community_services,
      cookie_bot_local: true,
    };
    await app.invoke("save_app_settings", { settings });
    const after = await app.invoke("get_local_capabilities");
    assert.equal(after.cookieBot.state, "needsSetup");
    assert.deepEqual(after.cookieBot.missing, ["cookieBotBrowser"]);

    // The local team cannot judge readiness before it knows which service to
    // ask, so the switch names the address it is missing.
    settings.community_services = {
      ...settings.community_services,
      team_local: true,
    };
    await app.invoke("save_app_settings", { settings });
    const withTeam = await app.invoke("get_local_capabilities");
    assert.equal(withTeam.team.state, "needsSetup");
    assert.deepEqual(withTeam.team.missing, ["authUrl"]);
  });
});

test("local relay pairing redeems a code against the configured relay and unpaired state is clean", async () => {
  // A stand-in relay: the contract the desktop actually speaks, and nothing
  // more. The bearer it hands out is checked for the one property that
  // matters — it must never reach app_settings.json.
  const requests = [];
  const server = http.createServer(async (request, response) => {
    const answer = (status, body) => {
      response.writeHead(status, { "content-type": "application/json" });
      response.end(JSON.stringify(body));
    };
    requests.push(`${request.method} ${request.url}`);
    if (request.url === "/health") {
      answer(200, { ok: true, protocol: "fpbox-relay/1" });
      return;
    }
    if (request.url === "/api/remote-sessions/hosts") {
      assert.match(request.headers.authorization ?? "", /^Bearer fprc_e2e/);
      answer(200, { hosts: [{ id: "host-1" }] });
      return;
    }
    if (request.url === "/api/pairing/redeem" && request.method === "POST") {
      let body = "";
      for await (const chunk of request) body += chunk;
      const redeemed = JSON.parse(body);
      if (redeemed.code !== "TEST-CODE") {
        answer(403, { error: "refused" });
        return;
      }
      assert.equal(redeemed.role, "controller");
      answer(200, {
        controller_id: "ctl_e2e",
        access_token: "fprc_e2e",
        relay_name: "E2E relay",
        protocol: "fpbox-relay/1",
      });
      return;
    }
    answer(404, { error: "not found" });
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  const relayUrl = `http://127.0.0.1:${server.address().port}`;
  try {
    await withApp("entities-local-relay", async (app) => {
      const settings = await app.invoke("get_app_settings");
      settings.community_services = {
        ...settings.community_services,
        relay_url: relayUrl,
      };
      await app.invoke("save_app_settings", { settings });

      const before = await app.invoke("local_relay_status");
      assert.equal(before.configured, true);
      assert.equal(before.bound, false);

      // A refused code leaves the unpaired install exactly as it was.
      assert.match(
        await app.invokeError("local_relay_pair", {
          code: "WRONG-CODE",
          name: "E2E controller",
        }),
        /"code":"LOCAL_RELAY_PAIRING_REFUSED"/,
      );
      assert.equal((await app.invoke("local_relay_status")).bound, false);

      const paired = await app.invoke("local_relay_pair", {
        code: "TEST-CODE",
        name: "E2E controller",
      });
      assert.equal(paired.bound, true);
      assert.equal(paired.configured, true);
      assert.equal(paired.relayUrl, relayUrl);
      assert.equal(paired.relayName, "E2E relay");
      assert.equal(paired.deviceName, "E2E controller");
      assert.equal(paired.deviceId, "ctl_e2e");
      assert.equal(paired.role, "controller");

      // The pairing refresh already probed both requests; the explicit test
      // answers the receipt a person sees, hosts included.
      const tested = await app.invoke("local_relay_test");
      assert.equal(tested.configured, true);
      assert.equal(tested.bound, true);
      assert.equal(tested.reachable, true);
      assert.equal(tested.authorized, true);
      assert.equal(tested.httpStatus, 200);
      assert.equal(tested.hosts, 1);
      assert.equal(tested.protocol, "fpbox-relay/1");
      assert.equal(tested.error, null);
      assert.ok(requests.includes("GET /health"));
      assert.ok(requests.includes("GET /api/remote-sessions/hosts"));

      // Sealed on disk, not written into the settings file.
      const stored = await readFile(
        path.join(app.dataRoot, "data", "settings", "app_settings.json"),
        "utf8",
      );
      assert.doesNotMatch(stored, /fprc_e2e/);

      const unpaired = await app.invoke("local_relay_unpair");
      assert.equal(unpaired.bound, false);
      assert.equal((await app.invoke("local_relay_status")).bound, false);
    });
  } finally {
    await new Promise((resolve) => server.close(resolve));
  }
});

test("local identity signs in, rotates, logs out and redeems invites against the configured service", async () => {
  // A stand-in identity service: the contract the desktop speaks, and nothing
  // more. Tokens only ever leave through the sealed session file.
  const requests = [];
  const bodies = [];
  const jwt = (payload) => {
    const encode = (value) =>
      Buffer.from(JSON.stringify(value)).toString("base64url");
    return `${encode({ alg: "EdDSA", typ: "JWT" })}.${encode(payload)}.sig`;
  };
  let issued = 0;
  let current = null;
  const accept = new Map();
  const reply = (email, role = "owner", teamName = "Local Team") => {
    issued += 1;
    const access = jwt({
      exp: Math.floor(Date.now() / 1000) + 3600,
      tv: 0,
      sid: `sid-${issued}`,
    });
    const refresh = `rt_e2e_${issued}`;
    const auth = {
      accessToken: access,
      refreshToken: refresh,
      tokenType: "Bearer",
      expiresIn: 3600,
      user: { id: "u1", email, name: "Owner" },
      team: { id: "t1", name: teamName, ownerId: "u1", role, groupIds: null },
    };
    accept.set(access, auth);
    current = auth;
    return auth;
  };
  const server = http.createServer(async (request, response) => {
    const answer = (status, body) => {
      response.writeHead(status, { "content-type": "application/json" });
      if (body === undefined) {
        response.end();
      } else {
        response.end(JSON.stringify(body));
      }
    };
    let body = "";
    for await (const chunk of request) body += chunk;
    const parsed = body ? JSON.parse(body) : null;
    requests.push(`${request.method} ${request.url}`);
    if (body) bodies.push({ path: request.url, body: parsed });
    if (request.url === "/health") {
      answer(200, { ok: true });
      return;
    }
    if (request.url === "/v1/auth/login" && request.method === "POST") {
      if (parsed.password !== "correct-horse") {
        answer(401, { code: "AUTH_INVALID_CREDENTIALS", message: "invalid" });
        return;
      }
      answer(200, reply(parsed.email));
      return;
    }
    if (request.url === "/v1/auth/bootstrap" && request.method === "POST") {
      if (parsed.email === "taken@example.com") {
        answer(409, { code: "ALREADY_BOOTSTRAPPED", message: "already" });
        return;
      }
      answer(200, reply(parsed.email, "owner", parsed.teamName ?? "Boot Team"));
      return;
    }
    if (request.url === "/v1/auth/register" && request.method === "POST") {
      if (parsed.inviteToken !== "invite-ok") {
        answer(400, { code: "INVITE_INVALID", message: "bad invite" });
        return;
      }
      answer(200, reply(parsed.email, "member"));
      return;
    }
    if (request.url === "/v1/auth/refresh" && request.method === "POST") {
      if (!current || parsed.refreshToken !== current.refreshToken) {
        answer(400, { code: "REFRESH_REPLAYED", message: "replayed" });
        return;
      }
      answer(
        200,
        reply(current.user.email, current.team.role, current.team.name),
      );
      return;
    }
    if (request.url === "/v1/auth/me" && request.method === "GET") {
      const token = (request.headers.authorization ?? "").replace(
        /^Bearer /,
        "",
      );
      const auth = accept.get(token);
      if (!auth) {
        answer(401, { code: "AUTH_INVALID_TOKEN", message: "invalid" });
        return;
      }
      answer(200, {
        user: {
          id: auth.user.id,
          email: auth.user.email,
          name: auth.user.name,
          teamId: auth.team.id,
          role: auth.team.role,
          groupIds: auth.team.groupIds,
        },
        team: {
          id: auth.team.id,
          name: auth.team.name,
          ownerId: auth.team.ownerId,
          memberCount: 2,
        },
      });
      return;
    }
    if (request.url === "/v1/auth/logout" && request.method === "POST") {
      current = null;
      response.writeHead(204);
      response.end();
      return;
    }
    answer(404, { code: "INVITE_INVALID", message: "not found" });
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  const identityUrl = `http://127.0.0.1:${server.address().port}`;
  try {
    await withApp("entities-local-identity", async (app) => {
      const settings = await app.invoke("get_app_settings");
      settings.community_services = {
        ...settings.community_services,
        team_local: true,
        auth_url: identityUrl,
      };
      await app.invoke("save_app_settings", { settings });

      const before = await app.invoke("local_identity_status");
      assert.equal(before.configured, true);
      assert.equal(before.baseUrl, identityUrl);
      assert.equal(before.loggedIn, false);
      assert.equal(before.user, null);

      // A refused sign-in answers the server's code and leaves the install
      // signed out.
      assert.match(
        await app.invokeError("local_identity_login", {
          email: "owner@example.com",
          password: "wrong",
          deviceName: "E2E desk",
        }),
        /"code":"AUTH_INVALID_CREDENTIALS"/,
      );
      assert.equal((await app.invoke("local_identity_status")).loggedIn, false);
      const loginAttempt = bodies.find(
        (entry) => entry.path === "/v1/auth/login",
      );
      assert.equal(loginAttempt.body.deviceName, "E2E desk");

      const signedIn = await app.invoke("local_identity_login", {
        email: "owner@example.com",
        password: "correct-horse",
        deviceName: "E2E desk",
      });
      assert.equal(signedIn.loggedIn, true);
      assert.equal(signedIn.user.userId, "u1");
      assert.equal(signedIn.user.teamRole, "owner");
      assert.equal(signedIn.user.teamName, "Local Team");
      assert.equal(signedIn.health.reachable, true);
      assert.equal(signedIn.health.authorized, true);

      // Neither token reaches app_settings.json, and the session file is
      // sealed (the bearer never appears in plaintext).
      const settingsText = await readFile(
        path.join(app.dataRoot, "data", "settings", "app_settings.json"),
        "utf8",
      );
      assert.doesNotMatch(settingsText, /rt_e2e_/);
      assert.doesNotMatch(settingsText, /accessToken/);
      const sessionFile = path.join(
        app.dataRoot,
        "data",
        "settings",
        "local_identity_session.dat",
      );
      const sealed = await readFile(sessionFile);
      assert.ok(sealed.length > 0);
      assert.equal(sealed.includes(Buffer.from("rt_e2e_")), false);

      const tested = await app.invoke("local_identity_test");
      assert.equal(tested.configured, true);
      assert.equal(tested.loggedIn, true);
      assert.equal(tested.reachable, true);
      assert.equal(tested.authorized, true);
      assert.equal(tested.error, null);

      // Refresh rotates the sealed tokens: the old refresh token is presented
      // once, and the next login state carries the rotated pair.
      const refreshed = await app.invoke("local_identity_refresh");
      assert.equal(refreshed.loggedIn, true);
      assert.ok(requests.some((line) => line === "POST /v1/auth/refresh"));
      const refreshBodies = bodies.filter(
        (entry) => entry.path === "/v1/auth/refresh",
      );
      assert.equal(refreshBodies.at(-1).body.refreshToken, "rt_e2e_1");

      const loggedOut = await app.invoke("local_identity_logout");
      assert.equal(loggedOut.loggedIn, false);
      assert.equal(loggedOut.user, null);
      assert.equal(existsSync(sessionFile), false);
      assert.ok(requests.includes("POST /v1/auth/logout"));
      // Logging out again is idempotent.
      assert.equal((await app.invoke("local_identity_logout")).loggedIn, false);

      // A service that already has an owner switches the form to sign-in.
      assert.match(
        await app.invokeError("local_identity_bootstrap", {
          email: "taken@example.com",
          password: "pw",
        }),
        /"code":"ALREADY_BOOTSTRAPPED"/,
      );
      const bootstrapped = await app.invoke("local_identity_bootstrap", {
        email: "owner@example.com",
        password: "pw",
        name: "Owner",
        teamName: "Boot Team",
        setupToken: "setup-ok",
      });
      assert.equal(bootstrapped.loggedIn, true);
      assert.equal(bootstrapped.user.teamName, "Boot Team");
      const bootstrapBody = bodies
        .filter((entry) => entry.path === "/v1/auth/bootstrap")
        .at(-1);
      assert.equal(bootstrapBody.body.setupToken, "setup-ok");
      await app.invoke("local_identity_logout");

      assert.match(
        await app.invokeError("local_identity_accept_invite", {
          inviteToken: "invite-bad",
          email: "member@example.com",
          password: "pw",
        }),
        /"code":"INVITE_INVALID"/,
      );
      const accepted = await app.invoke("local_identity_accept_invite", {
        inviteToken: "invite-ok",
        email: "member@example.com",
        password: "pw",
        name: "Member",
        deviceName: "E2E laptop",
      });
      assert.equal(accepted.loggedIn, true);
      assert.equal(accepted.user.teamRole, "member");
      assert.equal(accepted.user.userId, "u1");
      const registerBody = bodies
        .filter((entry) => entry.path === "/v1/auth/register")
        .at(-1);
      assert.equal(registerBody.body.inviteToken, "invite-ok");
      await app.invoke("local_identity_logout");

      // Signed out, the explicit test still asks /health.
      const openTest = await app.invoke("local_identity_test");
      assert.equal(openTest.configured, true);
      assert.equal(openTest.loggedIn, false);
      assert.equal(openTest.reachable, true);
      assert.equal(openTest.authorized, null);
      assert.ok(requests.includes("GET /health"));
    });
  } finally {
    await new Promise((resolve) => server.close(resolve));
  }
});

/**
 * A stand-in local identity service: local auth, the team API and the sync
 * endpoints a selected local identity session reaches. Every request is
 * recorded with the bearer it carried and the parsed body, so a suite can
 * assert the local JWT reached the local server and the cloud did not.
 */
async function startLocalIdentityService() {
  const state = {
    requests: [],
    tokens: new Map(),
    current: null,
    counter: 0,
    meStatus: null,
    refreshMode: "ok",
    // The next auth reply hands out an already-expired access token (with a
    // valid refresh token), the way a token does after sitting idle.
    expireNextReply: false,
    activityPosts: [],
    lockConflict: true,
    locks: [],
    leases: new Map(),
    locksStatus: null,
    lockAuthExpiredOnce: false,
    invites: [],
    passwords: {},
    passwordAuthExpiredOnce: false,
    csv: "at,actorEmail,actorKind,action,targetType,targetId,targetName,detail\n2026-01-01T00:00:00Z,owner@example.com,user,profile.rename,profile,p1,Team Profile,fields\n2026-01-01T00:01:00Z,owner@example.com,user,profile.sync_on,profile,p1,Team Profile,\n",
  };
  const passwordFor = (email) =>
    state.passwords[String(email ?? "").toLowerCase()] ?? "correct-horse";
  const jwt = (payload) => {
    const encode = (value) =>
      Buffer.from(JSON.stringify(value)).toString("base64url");
    return `${encode({ alg: "EdDSA", typ: "JWT" })}.${encode(payload)}.sig`;
  };
  const roleOfEmail = (email) => {
    if (email.startsWith("owner")) return "owner";
    if (email.startsWith("admin")) return "admin";
    if (email.startsWith("launcher")) return "launcher";
    return "member";
  };
  const userFor = (email, role) => ({
    id: role === "owner" ? "u1" : role === "launcher" ? "u3" : "u2",
    email,
    name: `${role[0].toUpperCase()}${role.slice(1)}`,
  });
  const reply = (email, role) => {
    state.counter += 1;
    const expired = state.expireNextReply === true;
    state.expireNextReply = false;
    const exp = expired
      ? Math.floor(Date.now() / 1000) - 60
      : Math.floor(Date.now() / 1000) + 3600;
    const access = jwt({
      exp,
      tv: 0,
      sid: `sid-${state.counter}`,
    });
    state.tokens.set(access, { email, role, exp });
    const auth = {
      accessToken: access,
      refreshToken: `rt_e2e_${state.counter}`,
      tokenType: "Bearer",
      expiresIn: expired ? -60 : 3600,
      user: userFor(email, role),
      team: {
        id: "t1",
        name: "Local Team",
        ownerId: "u1",
        role,
        groupIds: null,
      },
    };
    state.current = auth;
    return auth;
  };
  const server = http.createServer(async (request, response) => {
    const answer = (status, body, contentType = "application/json") => {
      response.writeHead(status, { "content-type": contentType });
      if (body === undefined) {
        response.end();
      } else {
        response.end(typeof body === "string" ? body : JSON.stringify(body));
      }
    };
    let raw = "";
    for await (const chunk of request) raw += chunk;
    let body = null;
    if (raw) {
      try {
        body = JSON.parse(raw);
      } catch {
        body = raw;
      }
    }
    const url = new URL(request.url ?? "/", "http://127.0.0.1");
    const auth = request.headers.authorization ?? null;
    const token = auth?.startsWith("Bearer ") ? auth.slice(7) : null;
    const actor = token ? state.tokens.get(token) : undefined;
    state.requests.push({
      method: request.method,
      path: url.pathname,
      query: url.search,
      url: request.url,
      auth,
      token,
      role: actor?.role ?? null,
      body,
    });
    if (url.pathname === "/health") {
      answer(200, { ok: true });
      return;
    }
    if (url.pathname === "/v1/auth/login" && request.method === "POST") {
      if (body?.password !== passwordFor(body?.email)) {
        answer(401, { code: "AUTH_INVALID_CREDENTIALS", message: "invalid" });
        return;
      }
      answer(200, reply(body.email, roleOfEmail(body.email)));
      return;
    }
    if (url.pathname === "/v1/auth/refresh" && request.method === "POST") {
      if (state.refreshMode === "invalid") {
        answer(400, { code: "AUTH_REFRESH_INVALID", message: "invalid" });
        return;
      }
      if (state.refreshMode === "replayed") {
        answer(400, { code: "REFRESH_REPLAYED", message: "replayed" });
        return;
      }
      if (!state.current || body?.refreshToken !== state.current.refreshToken) {
        answer(400, { code: "REFRESH_REPLAYED", message: "replayed" });
        return;
      }
      answer(200, reply(state.current.user.email, state.current.team.role));
      return;
    }
    if (url.pathname === "/v1/auth/me" && request.method === "GET") {
      if (state.meStatus && state.meStatus !== 200) {
        answer(
          state.meStatus,
          state.meStatus === 401
            ? { code: "AUTH_INVALID_TOKEN", message: "invalid" }
            : { code: "SERVICE_UNAVAILABLE", message: "down" },
        );
        return;
      }
      if (
        !actor ||
        (typeof actor.exp === "number" &&
          actor.exp <= Math.floor(Date.now() / 1000))
      ) {
        answer(401, { code: "AUTH_INVALID_TOKEN", message: "invalid" });
        return;
      }
      const user = userFor(actor.email, actor.role);
      answer(200, {
        user: {
          id: user.id,
          email: actor.email,
          name: user.name,
          teamId: "t1",
          role: actor.role,
          groupIds: null,
        },
        team: { id: "t1", name: "Local Team", ownerId: "u1", memberCount: 3 },
      });
      return;
    }
    if (url.pathname === "/v1/auth/logout" && request.method === "POST") {
      state.current = null;
      response.writeHead(204);
      response.end();
      return;
    }
    if (url.pathname === "/v1/auth/password" && request.method === "POST") {
      if (!actor) {
        answer(401, { code: "AUTH_INVALID_TOKEN" });
        return;
      }
      if (state.passwordAuthExpiredOnce) {
        state.passwordAuthExpiredOnce = false;
        answer(401, { code: "AUTH_INVALID_TOKEN", message: "expired" });
        return;
      }
      if (
        typeof body?.newPassword !== "string" ||
        body.newPassword.length < 12
      ) {
        answer(400, {
          code: "VALIDATION_ERROR",
          message: "new password must be at least 12 characters",
        });
        return;
      }
      if (body?.currentPassword !== passwordFor(actor.email)) {
        answer(401, { code: "AUTH_INVALID_CREDENTIALS", message: "invalid" });
        return;
      }
      state.passwords[actor.email.toLowerCase()] = body.newPassword;
      for (const [accessToken, entry] of state.tokens.entries()) {
        if (entry.email === actor.email) state.tokens.delete(accessToken);
      }
      if (state.current?.user?.email === actor.email) state.current = null;
      response.writeHead(204);
      response.end();
      return;
    }
    if (url.pathname === "/v1/team/members" && request.method === "GET") {
      if (!actor) {
        answer(401, { code: "AUTH_INVALID_TOKEN" });
        return;
      }
      if (!["owner", "admin"].includes(actor.role)) {
        answer(403, { code: "TEAM_ACCESS_FORBIDDEN", message: "forbidden" });
        return;
      }
      answer(200, [
        {
          userId: "u1",
          email: "owner@example.com",
          role: "owner",
          groupAccess: null,
        },
        {
          userId: "u2",
          email: "member@example.com",
          role: "member",
          groupAccess: null,
        },
        {
          userId: "u3",
          email: "launcher@example.com",
          role: "launcher",
          groupAccess: null,
        },
      ]);
      return;
    }
    if (
      url.pathname.startsWith("/v1/team/members/") &&
      url.pathname.endsWith("/access") &&
      request.method === "PUT"
    ) {
      if (!actor || !["owner", "admin"].includes(actor.role)) {
        answer(403, { code: "TEAM_ACCESS_FORBIDDEN", message: "forbidden" });
        return;
      }
      const id = decodeURIComponent(url.pathname.split("/")[4] ?? "");
      answer(200, { id, groups: body?.groups ?? null });
      return;
    }
    if (url.pathname === "/v1/team/activity" && request.method === "POST") {
      if (!actor) {
        answer(401, { code: "AUTH_INVALID_TOKEN" });
        return;
      }
      state.activityPosts.push({ auth, events: body?.events ?? [] });
      answer(200, { accepted: (body?.events ?? []).length });
      return;
    }
    if (
      (url.pathname === "/v1/team/activity" && request.method === "GET") ||
      (url.pathname === "/v1/team/activity.csv" && request.method === "GET")
    ) {
      if (!actor) {
        answer(401, { code: "AUTH_INVALID_TOKEN" });
        return;
      }
      if (!["owner", "admin"].includes(actor.role)) {
        answer(403, { code: "TEAM_ACTIVITY_FORBIDDEN", message: "forbidden" });
        return;
      }
      if (url.pathname.endsWith(".csv")) {
        answer(200, state.csv, "text/csv");
        return;
      }
      answer(200, {
        items: [
          {
            id: 3,
            at: "2026-01-01T00:02:00Z",
            actor: {
              userId: "u2",
              email: "member@example.com",
              kind: "service",
            },
            action: "member.role_change",
            target: { type: "member", id: "u2", name: "member@example.com" },
            detail: { from: "member", to: "launcher" },
            source: "server",
          },
          {
            id: 2,
            at: "2026-01-01T00:01:00Z",
            actor: {
              userId: "u2",
              email: "member@example.com",
              kind: "service",
            },
            action: "member.access_change",
            target: { type: "member", id: "u2", name: "member@example.com" },
            detail: { groups: "all" },
            source: "server",
          },
          {
            id: 1,
            at: "2026-01-01T00:00:00Z",
            actor: {
              userId: "u1",
              email: "owner@example.com",
              kind: "desktop",
            },
            action: "profile.rename",
            target: { type: "profile", id: "p1", name: "Team Profile" },
            detail: { fields: ["name"] },
            source: "client",
          },
        ],
        nextCursor: null,
      });
      return;
    }
    if (url.pathname === "/v1/team/invites" && request.method === "GET") {
      if (!actor) {
        answer(401, { code: "AUTH_INVALID_TOKEN" });
        return;
      }
      if (!["owner", "admin"].includes(actor.role)) {
        answer(403, { code: "TEAM_ACCESS_FORBIDDEN", message: "forbidden" });
        return;
      }
      answer(200, { invites: state.invites });
      return;
    }
    if (url.pathname === "/v1/team/invites" && request.method === "POST") {
      if (!actor) {
        answer(401, { code: "AUTH_INVALID_TOKEN" });
        return;
      }
      if (actor.role === "launcher") {
        answer(403, { code: "TEAM_ROLE_READ_ONLY", message: "read only" });
        return;
      }
      if (actor.role === "member") {
        answer(403, { code: "TEAM_ACCESS_FORBIDDEN", message: "forbidden" });
        return;
      }
      const role = body?.role;
      if (!["admin", "member", "launcher"].includes(role)) {
        answer(400, {
          code: "VALIDATION_ERROR",
          message: "role must be admin, member or launcher",
        });
        return;
      }
      if (actor.role === "admin" && role === "admin") {
        answer(403, {
          code: "TEAM_ACCESS_FORBIDDEN",
          message: "an admin can only invite members and launchers",
        });
        return;
      }
      if (typeof body?.email !== "string" || !body.email.trim().includes("@")) {
        answer(400, { code: "VALIDATION_ERROR", message: "invalid email" });
        return;
      }
      if (
        body?.expiresInDays !== undefined &&
        body?.expiresInDays !== null &&
        (!Number.isInteger(body.expiresInDays) ||
          body.expiresInDays < 1 ||
          body.expiresInDays > 90)
      ) {
        answer(400, {
          code: "VALIDATION_ERROR",
          message: "expiresInDays must be a whole number from 1 to 90",
        });
        return;
      }
      if (body?.groups !== undefined && body?.groups !== null) {
        const validGroups =
          Array.isArray(body.groups) &&
          body.groups.every(
            (id) => typeof id === "string" && /^[A-Za-z0-9_-]{1,128}$/.test(id),
          );
        if (!validGroups) {
          answer(400, {
            code: "TEAM_ACCESS_INVALID",
            message: "invalid groups",
          });
          return;
        }
      }
      state.counter += 1;
      const id = `inv-${state.counter}`;
      const invite = {
        id,
        email: body.email.trim(),
        role,
        groupIds: body.groups ?? null,
        expiresAt: "2030-01-01T00:00:00Z",
        createdAt: "2026-01-01T00:00:00Z",
        createdBy: userFor(actor.email, actor.role).id,
        createdByEmail: actor.email,
      };
      state.invites.push(invite);
      answer(201, { invite, token: `invite-token-${id}` });
      return;
    }
    if (
      url.pathname.startsWith("/v1/team/invites/") &&
      request.method === "DELETE"
    ) {
      if (!actor) {
        answer(401, { code: "AUTH_INVALID_TOKEN" });
        return;
      }
      if (actor.role === "launcher") {
        answer(403, { code: "TEAM_ROLE_READ_ONLY", message: "read only" });
        return;
      }
      if (actor.role === "member") {
        answer(403, { code: "TEAM_ACCESS_FORBIDDEN", message: "forbidden" });
        return;
      }
      const id = decodeURIComponent(url.pathname.split("/")[4] ?? "");
      const index = state.invites.findIndex((invite) => invite.id === id);
      if (index < 0 || state.invites[index].acceptedAt) {
        answer(404, { code: "INVITE_INVALID", message: "invite not found" });
        return;
      }
      if (actor.role === "admin" && state.invites[index].role === "admin") {
        answer(403, {
          code: "TEAM_ACCESS_FORBIDDEN",
          message: "an admin cannot cancel an admin invite",
        });
        return;
      }
      state.invites.splice(index, 1);
      response.writeHead(204);
      response.end();
      return;
    }
    if (url.pathname === "/v1/locks" && request.method === "GET") {
      if (!actor) {
        answer(401, { code: "AUTH_INVALID_TOKEN" });
        return;
      }
      if (state.lockAuthExpiredOnce) {
        state.lockAuthExpiredOnce = false;
        answer(401, { code: "AUTH_INVALID_TOKEN", message: "expired" });
        return;
      }
      if (state.locksStatus) {
        answer(state.locksStatus, {
          code: "SERVICE_UNAVAILABLE",
          message: "unavailable",
        });
        return;
      }
      answer(200, state.locks);
      return;
    }
    if (url.pathname.startsWith("/v1/objects/")) {
      if (!actor) {
        answer(401, { code: "AUTH_INVALID_TOKEN" });
        return;
      }
      if (url.pathname === "/v1/objects/subscribe") {
        answer(503, { code: "SERVICE_UNAVAILABLE" });
        return;
      }
      if (url.pathname === "/v1/objects/stat") {
        answer(200, { exists: false });
        return;
      }
      answer(503, { code: "SERVICE_UNAVAILABLE" });
      return;
    }
    if (url.pathname === "/v1/locks/acquire" && request.method === "POST") {
      if (!actor) {
        answer(401, { code: "AUTH_INVALID_TOKEN" });
        return;
      }
      if (state.lockConflict) {
        answer(409, {
          code: "PROFILE_LEASE_HELD",
          holder: { deviceId: "other-device", deviceName: "Other desk" },
          expiresAt: "2030-01-01T00:00:00Z",
          sameAccount: true,
        });
        return;
      }
      const profileId =
        /profiles\/([^/]+)\//.exec(String(body?.profileRoot ?? ""))?.[1] ??
        null;
      if (profileId) {
        state.leases.set("lease-1", profileId);
        state.locks = [
          ...state.locks.filter((lock) => lock.profileId !== profileId),
          {
            profileId,
            lockedBy:
              actor.role === "launcher"
                ? "u3"
                : actor.role === "owner"
                  ? "u1"
                  : "u2",
            lockedByEmail: actor.email,
            lockedAt: "2026-01-01T00:00:00Z",
            expiresAt: "2030-01-01T00:00:00Z",
            userId: actor.role === "owner" ? "u1" : "u2",
            email: actor.email,
            deviceId: body?.deviceId ?? "",
            deviceName: body?.deviceName ?? "",
          },
        ];
      }
      answer(200, { token: "lease-1", expiresAt: "2030-01-01T00:00:00Z" });
      return;
    }
    if (url.pathname === "/v1/locks/release" && request.method === "POST") {
      const profileId = state.leases.get(body?.token) ?? null;
      if (profileId) {
        state.leases.delete(body?.token);
        state.locks = state.locks.filter(
          (lock) => lock.profileId !== profileId,
        );
      }
      answer(200, { released: true });
      return;
    }
    answer(404, { code: "NOT_FOUND", message: "not found" });
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  return {
    state,
    url: `http://127.0.0.1:${server.address().port}`,
    async close() {
      server.closeAllConnections?.();
      await new Promise((resolve) => server.close(resolve));
    },
  };
}

async function waitUntil(check, timeoutMs, description) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const value = await check();
    if (value) return value;
    if (Date.now() > deadline) {
      assert.fail(`Timed out waiting for ${description}`);
    }
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
}

test("local team health drives the team capability from setup to ready and back", async () => {
  const identity = await startLocalIdentityService();
  try {
    await withApp("entities-local-team-health", async (app) => {
      const settings = await app.invoke("get_app_settings");
      settings.community_services = {
        ...settings.community_services,
        team_local: true,
      };
      await app.invoke("save_app_settings", { settings });
      const needsAddress = await app.invoke("get_local_capabilities");
      assert.equal(needsAddress.team.state, "needsSetup");
      assert.deepEqual(needsAddress.team.missing, ["authUrl"]);

      settings.community_services = {
        ...settings.community_services,
        auth_url: identity.url,
      };
      await app.invoke("save_app_settings", { settings });
      const needsSignIn = await app.invoke("get_local_capabilities");
      assert.equal(needsSignIn.team.state, "needsSetup");
      assert.deepEqual(needsSignIn.team.missing, ["localLogin"]);

      // Signed out, the explicit check asks /health and says the service is
      // reachable without claiming a session exists.
      const openTest = await app.invoke("local_identity_test");
      assert.equal(openTest.configured, true);
      assert.equal(openTest.loggedIn, false);
      assert.equal(openTest.reachable, true);
      assert.equal(openTest.authorized, null);
      assert.equal(openTest.error, null);
      const stillSignedOut = await app.invoke("get_local_capabilities");
      assert.equal(stillSignedOut.team.state, "needsSetup");
      assert.deepEqual(stillSignedOut.team.missing, ["localLogin"]);

      const signedIn = await app.invoke("local_identity_login", {
        email: "owner@example.com",
        password: "correct-horse",
        deviceName: "E2E desk",
      });
      assert.equal(signedIn.loggedIn, true);
      assert.equal(signedIn.user.teamRole, "owner");
      const ready = await app.invoke("get_local_capabilities");
      assert.equal(ready.team.state, "ready");

      // The service refuses the stored bearer: the identity is reachable but
      // not authorized, so the team capability asks for a sign-in again.
      identity.state.meStatus = 401;
      const refused = await app.invoke("local_identity_test");
      assert.equal(refused.loggedIn, true);
      assert.equal(refused.reachable, true);
      assert.equal(refused.authorized, false);
      assert.match(refused.error, /LOCAL_TEAM_NOT_LOGGED_IN/);
      const needsLoginAgain = await app.invoke("get_local_capabilities");
      assert.equal(needsLoginAgain.team.state, "needsSetup");
      assert.deepEqual(needsLoginAgain.team.missing, ["localLogin"]);

      identity.state.meStatus = null;
      const recovered = await app.invoke("local_identity_test");
      assert.equal(recovered.authorized, true);
      assert.equal(
        (await app.invoke("get_local_capabilities")).team.state,
        "ready",
      );

      // A service that cannot answer degrades the capability with the local
      // unreachable code rather than reading ready.
      identity.state.meStatus = 503;
      const down = await app.invoke("local_identity_test");
      assert.equal(down.reachable, false);
      assert.equal(down.authorized, null);
      assert.match(down.error, /LOCAL_TEAM_UNREACHABLE/);
      const degraded = await app.invoke("get_local_capabilities");
      assert.equal(degraded.team.state, "degraded");
      assert.equal(degraded.team.code, "LOCAL_TEAM_UNREACHABLE");

      identity.state.meStatus = null;
      assert.equal((await app.invoke("local_identity_test")).authorized, true);
      assert.equal(
        (await app.invoke("get_local_capabilities")).team.state,
        "ready",
      );

      // A refresh the server rejects clears the sealed session instead of
      // leaving a dead bearer on disk.
      const sessionFile = path.join(
        app.dataRoot,
        "data",
        "settings",
        "local_identity_session.dat",
      );
      identity.state.refreshMode = "invalid";
      assert.match(
        await app.invokeError("local_identity_refresh"),
        /"code":"AUTH_REFRESH_INVALID"/,
      );
      const afterInvalid = await app.invoke("local_identity_status");
      assert.equal(afterInvalid.loggedIn, false);
      assert.equal(afterInvalid.user, null);
      assert.equal(existsSync(sessionFile), false);
      const afterClear = await app.invoke("get_local_capabilities");
      assert.equal(afterClear.team.state, "needsSetup");
      assert.deepEqual(afterClear.team.missing, ["localLogin"]);

      await app.invoke("local_identity_login", {
        email: "owner@example.com",
        password: "correct-horse",
        deviceName: "E2E desk",
      });
      assert.equal(
        (await app.invoke("get_local_capabilities")).team.state,
        "ready",
      );
      identity.state.refreshMode = "replayed";
      assert.match(
        await app.invokeError("local_identity_refresh"),
        /"code":"REFRESH_REPLAYED"/,
      );
      assert.equal((await app.invoke("local_identity_status")).loggedIn, false);
      assert.equal(existsSync(sessionFile), false);
      assert.equal(
        (await app.invoke("get_local_capabilities")).team.state,
        "needsSetup",
      );
    });
  } finally {
    await identity.close();
  }
});

test("local team checks rotate an expired bearer and accept the sync server as the identity address", async () => {
  const identity = await startLocalIdentityService();
  try {
    await withApp("entities-local-team-expired-bearer", async (app) => {
      const settings = await app.invoke("get_app_settings");
      settings.sync_server_url = identity.url;
      settings.community_services = {
        ...settings.community_services,
        team_local: true,
        auth_url: null,
      };
      await app.invoke("save_app_settings", { settings });

      // Only the sync server address is set: it is the identity base too, so
      // the capability asks for a sign-in instead of reporting a missing
      // authUrl.
      const needsSignIn = await app.invoke("get_local_capabilities");
      assert.equal(needsSignIn.team.state, "needsSetup");
      assert.deepEqual(needsSignIn.team.missing, ["localLogin"]);

      // An access token that expired on disk (the service refuses it): the
      // connection test rotates it first and probes with the fresh bearer.
      identity.state.expireNextReply = true;
      await app.invoke("local_identity_login", {
        email: "owner@example.com",
        password: "correct-horse",
        deviceName: "E2E desk",
      });
      const staleToken = identity.state.current.accessToken;
      const refreshCount = () =>
        identity.state.requests.filter(
          (entry) => entry.path === "/v1/auth/refresh",
        ).length;
      const refreshesBefore = refreshCount();
      const tested = await app.invoke("local_identity_test");
      assert.equal(tested.loggedIn, true);
      assert.equal(tested.reachable, true);
      assert.equal(tested.authorized, true);
      assert.equal(tested.error, null);
      assert.equal(refreshCount(), refreshesBefore + 1);
      assert.notEqual(identity.state.current.accessToken, staleToken);
      const meRequests = identity.state.requests.filter(
        (entry) => entry.path === "/v1/auth/me" && entry.method === "GET",
      );
      assert.equal(
        meRequests.at(-1)?.auth,
        `Bearer ${identity.state.current.accessToken}`,
      );

      // The capability check runs the same rotation before probing.
      identity.state.expireNextReply = true;
      await app.invoke("local_identity_login", {
        email: "owner@example.com",
        password: "correct-horse",
        deviceName: "E2E desk",
      });
      const refreshesBeforeCheck = refreshCount();
      const ready = await app.invoke("check_local_capabilities");
      assert.equal(ready.team.state, "ready");
      assert.equal(refreshCount(), refreshesBeforeCheck + 1);

      // A fresh bearer the service refuses is not rotated: the explicit
      // refusal is the answer.
      identity.state.meStatus = 401;
      const refused = await app.invoke("local_identity_test");
      assert.equal(refused.authorized, false);
      assert.equal(refreshCount(), refreshesBeforeCheck + 1);
      identity.state.meStatus = null;
    });
  } finally {
    await identity.close();
  }
});

test("saving settings that shape the local identity plane announces the change", async () => {
  const identity = await startLocalIdentityService();
  try {
    await withApp("entities-identity-settings-events", async (app) => {
      const settings = await app.invoke("get_app_settings");
      settings.community_services = {
        ...settings.community_services,
        team_local: true,
        auth_url: identity.url,
      };
      await app.invoke("save_app_settings", { settings });
      await app.invoke("local_identity_login", {
        email: "owner@example.com",
        password: "correct-horse",
        deviceName: "E2E desk",
      });
      await app.execute(
        `window.__identityEvents = [];
         const listen = (name) => {
           const handler = window.__TAURI_INTERNALS__.transformCallback(() =>
             window.__identityEvents.push(name),
           );
           return window.__TAURI_INTERNALS__.invoke("plugin:event|listen", {
             event: name,
             target: { kind: "Any" },
             handler,
           });
         };
         return Promise.all(
           ["community-identity-changed", "local-capabilities-changed"].map(listen),
         );`,
      );

      // A community-services edit reaches the identity readers too.
      await app.invoke("save_app_settings", {
        settings: {
          ...settings,
          community_services: {
            ...settings.community_services,
            api_url: "http://127.0.0.1:9",
          },
        },
      });
      await waitUntil(
        async () =>
          (await app.execute(`return window.__identityEvents;`)).includes(
            "community-identity-changed",
          ),
        5_000,
        "the identity change event after a settings save",
      );
      const afterServices = await app.execute(
        `return window.__identityEvents;`,
      );
      assert.ok(afterServices.includes("local-capabilities-changed"));

      // A save that leaves the identity settings alone does not claim the
      // identity changed.
      await app.execute(`window.__identityEvents = []; return true;`);
      await app.invoke("save_app_settings", {
        settings: {
          ...settings,
          community_services: {
            ...settings.community_services,
            api_url: "http://127.0.0.1:9",
          },
          theme: "dark",
        },
      });
      await waitUntil(
        async () =>
          (await app.execute(`return window.__identityEvents;`)).includes(
            "local-capabilities-changed",
          ),
        5_000,
        "the capability change event after a settings save",
      );
      assert.equal(
        (await app.execute(`return window.__identityEvents;`)).includes(
          "community-identity-changed",
        ),
        false,
      );

      // Saving or clearing the sync server changes the identity base fallback.
      await app.execute(`window.__identityEvents = []; return true;`);
      await app.invoke("save_sync_settings", {
        syncServerUrl: null,
        syncToken: null,
      });
      await waitUntil(
        async () => {
          const events = await app.execute(`return window.__identityEvents;`);
          return (
            events.includes("community-identity-changed") &&
            events.includes("local-capabilities-changed")
          );
        },
        5_000,
        "both events after saving sync settings",
      );
    });
  } finally {
    await identity.close();
  }
});

test("local team routes, sync credentials and role gates answer from the local identity service", async () => {
  const identity = await startLocalIdentityService();
  const cloudRequests = [];
  const proxy = http.createServer((request, response) => {
    cloudRequests.push(`${request.method} ${request.url}`);
    response.writeHead(502, { "content-type": "text/plain" });
    response.end("blocked by the e2e proxy");
  });
  proxy.on("connect", (request, socket) => {
    cloudRequests.push(`CONNECT ${request.url}`);
    socket.write("HTTP/1.1 503 Service Unavailable\r\n\r\n");
    socket.destroy();
  });
  await new Promise((resolve, reject) => {
    proxy.once("error", reject);
    proxy.listen(0, "127.0.0.1", resolve);
  });
  const proxyUrl = `http://127.0.0.1:${proxy.address().port}`;
  try {
    await withApp(
      "entities-local-team-routes",
      async (app) => {
        const settings = await app.invoke("get_app_settings");
        settings.community_services = {
          ...settings.community_services,
          team_local: true,
          auth_url: identity.url,
        };
        await app.invoke("save_app_settings", { settings });

        // Selected but signed out: team calls answer the local code and never
        // reach any server.
        assert.match(
          await app.invokeError("list_team_members"),
          /"code":"LOCAL_TEAM_NOT_LOGGED_IN"/,
        );
        assert.equal(
          identity.state.requests.filter((entry) =>
            entry.path.startsWith("/v1/team/"),
          ).length,
          0,
        );

        const ownerStatus = await app.invoke("local_identity_login", {
          email: "owner@example.com",
          password: "correct-horse",
          deviceName: "E2E owner",
        });
        assert.equal(ownerStatus.user.teamRole, "owner");
        const ownerToken = identity.state.current.accessToken;
        assert.equal(
          (await app.invoke("get_local_capabilities")).team.state,
          "ready",
        );

        const source = await app.invoke("get_sync_source");
        assert.equal(source.active, "local_identity");
        const syncSettings = await app.invoke("get_sync_settings");
        assert.equal(syncSettings.sync_server_url, identity.url);
        assert.equal(syncSettings.sync_token, null);
        assert.equal(syncSettings.source, "local_identity");
        assert.match(
          await app.invokeError("save_sync_settings", {
            syncServerUrl: identity.url,
            syncToken: "shared-token",
          }),
          /"code":"LOCAL_TEAM_LOGOUT_REQUIRED"/,
        );

        const members = await app.invoke("list_team_members");
        assert.equal(members.length, 3);
        assert.equal(members[1].email, "member@example.com");
        const access = await app.invoke("set_team_member_access", {
          userId: "u2",
          groups: ["g1", "g1", "__ungrouped__"],
        });
        assert.deepEqual(access, { id: "u2", groups: ["g1", "__ungrouped__"] });
        const accessRequest = identity.state.requests.find(
          (entry) => entry.path === "/v1/team/members/u2/access",
        );
        assert.equal(accessRequest?.method, "PUT");
        assert.equal(accessRequest?.auth, `Bearer ${ownerToken}`);
        assert.deepEqual(accessRequest?.body, {
          groups: ["g1", "__ungrouped__"],
        });
        assert.match(
          await app.invokeError("set_team_member_access", {
            userId: "bad id!",
            groups: ["g1"],
          }),
          /"code":"TEAM_MEMBER_NOT_FOUND"/,
        );

        // Reading the log and its CSV carries the local bearer and the query
        // the filter asked for.
        const page = await app.invoke("list_team_activity", {
          cursor: null,
          limit: 10,
          filter: {
            action: "profile.*",
            targetType: "profile",
            actorUserId: "u1",
          },
        });
        assert.equal(page.items.length, 3);
        assert.deepEqual(
          page.items.map((item) => item.action),
          ["member.role_change", "member.access_change", "profile.rename"],
        );
        assert.deepEqual(page.items[0].detail, {
          from: "member",
          to: "launcher",
        });
        assert.equal(page.items[0].actor.kind, "service");
        assert.equal(page.items[0].source, "server");
        assert.deepEqual(page.items[1].detail, { groups: "all" });
        const activityRequest = identity.state.requests.find(
          (entry) =>
            entry.path === "/v1/team/activity" && entry.method === "GET",
        );
        assert.equal(activityRequest?.auth, `Bearer ${ownerToken}`);
        const activityQuery = new URLSearchParams(activityRequest?.query);
        assert.equal(activityQuery.get("limit"), "10");
        assert.equal(activityQuery.get("action"), "profile.*");
        assert.equal(activityQuery.get("targetType"), "profile");
        assert.equal(activityQuery.get("actorUserId"), "u1");

        const csvPath = path.join(app.root, "team-activity.csv");
        const rows = await app.invoke("export_team_activity_csv", {
          path: csvPath,
          filter: { action: "profile.*" },
        });
        assert.equal(rows, 2);
        assert.equal(await readFile(csvPath, "utf8"), identity.state.csv);
        const csvRequest = identity.state.requests.find(
          (entry) => entry.path === "/v1/team/activity.csv",
        );
        assert.equal(csvRequest?.auth, `Bearer ${ownerToken}`);
        assert.equal(
          new URLSearchParams(csvRequest?.query).get("action"),
          "profile.*",
        );

        // A synced profile's edits report to the local team log a few seconds
        // later, carrying the local bearer and the profile id.
        const profile = await createProfile(app, "Team Profile");
        await app.invoke("set_profile_sync_mode", {
          profileId: profile.id,
          syncMode: "Regular",
        });
        const renamed = await app.invoke("rename_profile", {
          profileId: profile.id,
          newName: "Team Profile Renamed",
        });
        assert.equal(renamed.name, "Team Profile Renamed");
        await waitUntil(
          () => identity.state.activityPosts.length > 0,
          20_000,
          "the team activity flush",
        );
        const posted = identity.state.activityPosts[0];
        assert.equal(posted.auth, `Bearer ${ownerToken}`);
        const actions = posted.events.map((event) => event.action);
        assert.ok(actions.includes("profile.sync_on"), JSON.stringify(actions));
        assert.ok(actions.includes("profile.rename"), JSON.stringify(actions));
        const renameEvent = posted.events.find(
          (event) => event.action === "profile.rename",
        );
        assert.equal(renameEvent.targetType, "profile");
        assert.equal(renameEvent.targetId, profile.id);
        assert.equal(renameEvent.targetName, "Team Profile Renamed");

        // The sync service subscribes and syncs with the local JWT, never a
        // shared token.
        await app.invoke("restart_sync_service");
        await waitUntil(
          () =>
            identity.state.requests.some(
              (entry) =>
                entry.method === "GET" &&
                entry.path === "/v1/objects/subscribe" &&
                entry.auth === `Bearer ${ownerToken}`,
            ),
          15_000,
          "the local identity subscription",
        );
        const beforeSync = identity.state.requests.length;
        await waitUntil(
          async () => {
            try {
              await app.invoke("request_profile_sync", {
                profileId: profile.id,
              });
              return true;
            } catch (error) {
              if (/SYNC_NOT_CONFIGURED/.test(String(error))) return false;
              throw error;
            }
          },
          15_000,
          "the sync scheduler",
        );
        const objectRequests = await waitUntil(
          () => {
            const found = identity.state.requests
              .slice(beforeSync)
              .filter((entry) => entry.path.startsWith("/v1/objects/"));
            return found.length > 0 ? found : null;
          },
          15_000,
          "a local identity object request",
        );
        for (const request of objectRequests) {
          assert.equal(request.auth, `Bearer ${ownerToken}`, request.url);
          assert.equal(request.role, "owner", request.url);
        }

        // The lease check reaches /v1/locks with the local bearer and the
        // profile root; a held lease answers the refusal the launch shows.
        assert.match(
          await app.invokeError("take_over_profile_lease", {
            profileId: profile.id,
          }),
          /"code":"PROFILE_LEASE_HELD"/,
        );
        const leaseRequest = identity.state.requests.find(
          (entry) => entry.path === "/v1/locks/acquire",
        );
        assert.equal(leaseRequest?.auth, `Bearer ${ownerToken}`);
        assert.equal(
          leaseRequest?.body?.profileRoot,
          `profiles/${profile.id}/`,
        );
        assert.equal(leaseRequest?.body?.force, true);
        // The lock list now reads the local service's GET /v1/locks with the
        // local bearer and maps the server's lease rows.
        identity.state.locks = [
          {
            profileId: profile.id,
            lockedBy: "u2",
            lockedByEmail: "member@example.com",
            lockedAt: "2026-01-01T00:00:00Z",
            expiresAt: "2030-01-01T00:00:00Z",
            userId: "u2",
            email: "member@example.com",
            deviceId: "dev-2",
            deviceName: "Member desk",
          },
        ];
        const locks = await app.invoke("get_team_locks");
        assert.equal(locks.length, 1);
        assert.equal(locks[0].profileId, profile.id);
        assert.equal(locks[0].lockedBy, "u2");
        assert.equal(locks[0].lockedByEmail, "member@example.com");
        assert.equal(locks[0].lockedAt, "2026-01-01T00:00:00Z");
        assert.equal(locks[0].expiresAt, "2030-01-01T00:00:00Z");
        const lockStatus = await app.invoke("get_team_lock_status", {
          profileId: profile.id,
        });
        assert.equal(lockStatus?.lockedBy, "u2");
        assert.equal(lockStatus?.lockedByEmail, "member@example.com");
        assert.equal(
          await app.invoke("get_team_lock_status", { profileId: "missing" }),
          null,
        );
        const locksRequest = identity.state.requests.find(
          (entry) => entry.path === "/v1/locks" && entry.method === "GET",
        );
        assert.equal(locksRequest?.auth, `Bearer ${ownerToken}`);

        // Taking the sync lease announces the lock change the frontend
        // listens for, so the list refreshes without waiting for a poll.
        await app.execute(
          `window.__lockEvents = [];
           const handler = window.__TAURI_INTERNALS__.transformCallback((event) =>
             window.__lockEvents.push(event.payload),
           );
           return window.__TAURI_INTERNALS__.invoke("plugin:event|listen", {
             event: "profile-lock-changed",
             target: { kind: "Any" },
             handler,
           });`,
        );
        identity.state.lockConflict = false;
        await app.invoke("take_over_profile_lease", {
          profileId: profile.id,
        });
        await waitUntil(
          () =>
            app.execute(
              `return (window.__lockEvents ?? []).find((event) =>
                 event.profileId === arguments[0] && event.action === "acquired") ?? null;`,
              [profile.id],
            ),
          5_000,
          "the profile-lock-changed event for the acquired lease",
        );
        const acquiredLock = await app.invoke("get_team_locks");
        assert.ok(
          acquiredLock.some(
            (lock) =>
              lock.profileId === profile.id &&
              lock.lockedByEmail === "owner@example.com",
          ),
          JSON.stringify(acquiredLock),
        );

        // The owner can set and remove the team's E2E password.
        await app.invoke("set_e2e_password", { password: "owner-secret-1" });
        assert.equal(await app.invoke("check_has_e2e_password"), true);
        await app.invoke("delete_e2e_password");
        assert.equal(await app.invoke("check_has_e2e_password"), false);

        await app.invoke("local_identity_logout");
        assert.equal(
          (await app.invoke("local_identity_status")).loggedIn,
          false,
        );

        // A member keeps the team routes but cannot change the E2E password
        // and cannot read the activity log.
        const memberStatus = await app.invoke("local_identity_login", {
          email: "member@example.com",
          password: "correct-horse",
          deviceName: "E2E member",
        });
        assert.equal(memberStatus.user.teamRole, "member");
        const memberToken = identity.state.current.accessToken;
        assert.equal(
          (await app.invoke("get_local_capabilities")).team.state,
          "ready",
        );
        assert.match(
          await app.invokeError("set_e2e_password", {
            password: "member-secret-1",
          }),
          /TEAM_OWNER_ONLY/,
        );
        assert.match(
          await app.invokeError("delete_e2e_password"),
          /TEAM_OWNER_ONLY/,
        );
        assert.match(
          await app.invokeError("list_team_members"),
          /"code":"TEAM_ACCESS_FORBIDDEN"/,
        );
        const beforeMemberActivity = identity.state.requests.length;
        assert.match(
          await app.invokeError("list_team_activity", {
            cursor: null,
            limit: null,
            filter: null,
          }),
          /"code":"TEAM_ACTIVITY_FORBIDDEN"/,
        );
        const memberActivityRequest = identity.state.requests
          .slice(beforeMemberActivity)
          .find((entry) => entry.path === "/v1/team/activity");
        assert.equal(memberActivityRequest?.auth, `Bearer ${memberToken}`);
        const memberProfile = await createProfile(app, "Member Created");
        assert.equal(memberProfile.name, "Member Created");

        await app.invoke("local_identity_logout");

        // A launcher reads and runs the team's profiles but every team-data
        // edit is refused up front.
        const launcherStatus = await app.invoke("local_identity_login", {
          email: "launcher@example.com",
          password: "correct-horse",
          deviceName: "E2E launcher",
        });
        assert.equal(launcherStatus.user.teamRole, "launcher");
        assert.equal(
          (await app.invoke("get_local_capabilities")).team.state,
          "ready",
        );
        const profiles = await app.invoke("list_browser_profiles");
        const existing = profiles.find((entry) => entry.id === profile.id);
        assert.ok(existing, "a launcher can list the team's profiles");
        assert.match(
          await app.invokeError("create_browser_profile_new", {
            name: "Launcher Refused",
            browserStr: "wayfern",
            version: TEST_BROWSER_VERSION,
            releaseType: "stable",
            proxyId: null,
            vpnId: null,
            wayfernConfig: { identity_id: TEST_IDENTITY_ID },
            groupId: null,
            ephemeral: false,
            dnsBlocklist: null,
            launchHook: null,
          }),
          /"code":"TEAM_ROLE_READ_ONLY"/,
        );
        assert.match(
          await app.invokeError("update_wayfern_config", {
            profileId: existing.id,
            config: existing.wayfern_config,
          }),
          /"code":"TEAM_ROLE_READ_ONLY"/,
        );
        assert.match(
          await app.invokeError("rename_profile", {
            profileId: existing.id,
            newName: "Launcher Rename",
          }),
          /"code":"TEAM_ROLE_READ_ONLY"/,
        );

        await app.invoke("local_identity_logout");
        assert.equal(
          (await app.invoke("local_identity_status")).loggedIn,
          false,
        );
        const signedOutCaps = await app.invoke("get_local_capabilities");
        assert.equal(signedOutCaps.team.state, "needsSetup");
        assert.deepEqual(signedOutCaps.team.missing, ["localLogin"]);

        assert.deepEqual(
          cloudRequests.filter((line) => /donutbrowser\.com/i.test(line)),
          [],
          "a local team session must never call the Donut cloud",
        );
      },
      {
        extraEnv: {
          HTTP_PROXY: proxyUrl,
          HTTPS_PROXY: proxyUrl,
          ALL_PROXY: proxyUrl,
          http_proxy: proxyUrl,
          https_proxy: proxyUrl,
          all_proxy: proxyUrl,
        },
      },
    );
    assert.deepEqual(
      cloudRequests.filter((line) => /donutbrowser\.com/i.test(line)),
      [],
    );
  } finally {
    await identity.close();
    proxy.closeAllConnections?.();
    await new Promise((resolve) => proxy.close(resolve));
  }
});

test("local team invites, password changes and lock listing follow the local service", async () => {
  const identity = await startLocalIdentityService();
  try {
    await withApp("entities-local-team-c5", async (app) => {
      const settings = await app.invoke("get_app_settings");
      settings.community_services = {
        ...settings.community_services,
        team_local: true,
        auth_url: identity.url,
      };
      await app.invoke("save_app_settings", { settings });

      // Selected but signed out: invitations and password changes answer the
      // local login code without touching the service.
      assert.match(
        await app.invokeError("list_team_invites"),
        /"code":"LOCAL_TEAM_NOT_LOGGED_IN"/,
      );
      assert.match(
        await app.invokeError("create_team_invite", {
          email: "new@example.com",
          role: "member",
          groups: null,
          expiresInDays: null,
        }),
        /"code":"LOCAL_TEAM_NOT_LOGGED_IN"/,
      );
      assert.match(
        await app.invokeError("cancel_team_invite", { inviteId: "inv-1" }),
        /"code":"LOCAL_TEAM_NOT_LOGGED_IN"/,
      );
      assert.match(
        await app.invokeError("local_identity_change_password", {
          currentPassword: "correct-horse",
          newPassword: "replacement-horse",
        }),
        /"code":"LOCAL_TEAM_NOT_LOGGED_IN"/,
      );
      assert.equal(identity.state.requests.length, 0);

      await app.invoke("local_identity_login", {
        email: "owner@example.com",
        password: "correct-horse",
        deviceName: "E2E owner",
      });
      const ownerToken = identity.state.current.accessToken;

      // Invitations: the owner lists (empty), creates with groups and expiry,
      // and cancels.
      assert.deepEqual(await app.invoke("list_team_invites"), {
        invites: [],
      });
      const listRequest = identity.state.requests.find(
        (entry) => entry.path === "/v1/team/invites" && entry.method === "GET",
      );
      assert.equal(listRequest?.auth, `Bearer ${ownerToken}`);

      const created = await app.invoke("create_team_invite", {
        email: " new@example.com ",
        role: "member",
        groups: ["g1", "g1", "g2"],
        expiresInDays: 14,
      });
      assert.equal(created.invite.email, "new@example.com");
      assert.equal(created.invite.role, "member");
      assert.deepEqual(created.invite.groupIds, ["g1", "g2"]);
      assert.equal(created.token, `invite-token-${created.invite.id}`);
      const createRequest = identity.state.requests.find(
        (entry) => entry.path === "/v1/team/invites" && entry.method === "POST",
      );
      assert.equal(createRequest?.auth, `Bearer ${ownerToken}`);
      assert.deepEqual(createRequest?.body, {
        email: "new@example.com",
        role: "member",
        groups: ["g1", "g2"],
        expiresInDays: 14,
      });

      const defaulted = await app.invoke("create_team_invite", {
        email: "second@example.com",
        role: null,
        groups: null,
        expiresInDays: null,
      });
      assert.equal(defaulted.invite.role, "member");
      const defaultedRequest = identity.state.requests
        .filter(
          (entry) =>
            entry.path === "/v1/team/invites" && entry.method === "POST",
        )
        .at(-1);
      assert.deepEqual(defaultedRequest?.body, {
        email: "second@example.com",
        role: "member",
      });

      const adminInvite = await app.invoke("create_team_invite", {
        email: "admin@example.com",
        role: "admin",
        groups: null,
        expiresInDays: null,
      });
      assert.equal(adminInvite.invite.role, "admin");

      // Invalid input is refused before the network.
      const inviteRequests = () =>
        identity.state.requests.filter((entry) =>
          entry.path.startsWith("/v1/team/invites"),
        ).length;
      const beforeInvalid = inviteRequests();
      assert.match(
        await app.invokeError("create_team_invite", {
          email: "someone@example.com",
          role: "owner",
          groups: null,
          expiresInDays: null,
        }),
        /"code":"VALIDATION_ERROR"/,
      );
      assert.match(
        await app.invokeError("create_team_invite", {
          email: "someone@example.com",
          role: "member",
          groups: ["bad/id"],
          expiresInDays: null,
        }),
        /"code":"TEAM_ACCESS_INVALID"/,
      );
      assert.match(
        await app.invokeError("create_team_invite", {
          email: "someone@example.com",
          role: "member",
          groups: null,
          expiresInDays: 0,
        }),
        /"code":"VALIDATION_ERROR"/,
      );
      assert.equal(inviteRequests(), beforeInvalid);

      const listed = await app.invoke("list_team_invites");
      assert.equal(listed.invites.length, 3);

      await app.invoke("cancel_team_invite", {
        inviteId: defaulted.invite.id,
      });
      const cancelRequest = identity.state.requests.find(
        (entry) =>
          entry.method === "DELETE" &&
          entry.path === `/v1/team/invites/${defaulted.invite.id}`,
      );
      assert.equal(cancelRequest?.auth, `Bearer ${ownerToken}`);
      assert.equal((await app.invoke("list_team_invites")).invites.length, 2);

      assert.match(
        await app.invokeError("cancel_team_invite", {
          inviteId: "inv-missing",
        }),
        /"code":"INVITE_INVALID"/,
      );
      const beforeBadId = inviteRequests();
      assert.match(
        await app.invokeError("cancel_team_invite", { inviteId: "bad id!" }),
        /"code":"INVITE_INVALID"/,
      );
      assert.equal(inviteRequests(), beforeBadId);

      // Locks: the list reads GET /v1/locks, rotates once on a 401 and
      // degrades to an empty list on failure.
      identity.state.locks = [
        {
          profileId: "p-remote",
          lockedBy: "u2",
          lockedByEmail: "member@example.com",
          lockedAt: "2026-01-01T00:00:00Z",
          expiresAt: "2030-01-01T00:00:00Z",
          userId: "u2",
          email: "member@example.com",
          deviceId: "dev-2",
          deviceName: "Member desk",
        },
      ];
      const locks = await app.invoke("get_team_locks");
      assert.equal(locks.length, 1);
      assert.equal(locks[0].profileId, "p-remote");
      assert.equal(
        (await app.invoke("get_team_lock_status", { profileId: "p-remote" }))
          ?.lockedByEmail,
        "member@example.com",
      );
      assert.equal(
        await app.invoke("get_team_lock_status", { profileId: "none" }),
        null,
      );

      const refreshCount = () =>
        identity.state.requests.filter(
          (entry) => entry.path === "/v1/auth/refresh",
        ).length;
      const tokenBeforeRetry = identity.state.current.accessToken;
      const refreshesBeforeRetry = refreshCount();
      identity.state.lockAuthExpiredOnce = true;
      const afterRetry = await app.invoke("get_team_locks");
      assert.equal(afterRetry.length, 1);
      assert.equal(refreshCount(), refreshesBeforeRetry + 1);
      assert.notEqual(identity.state.current.accessToken, tokenBeforeRetry);
      const lastLockGet = identity.state.requests
        .filter((entry) => entry.path === "/v1/locks" && entry.method === "GET")
        .at(-1);
      assert.equal(
        lastLockGet?.auth,
        `Bearer ${identity.state.current.accessToken}`,
      );

      identity.state.locksStatus = 503;
      assert.deepEqual(await app.invoke("get_team_locks"), []);
      assert.equal(
        await app.invoke("get_team_lock_status", { profileId: "p-remote" }),
        null,
      );
      identity.state.locksStatus = null;

      // Password: a wrong current password is shown as-is without a refresh,
      // a short password is refused by the service, and a good change signs
      // this device back in while the old token and password stop working.
      const passwordRequests = () =>
        identity.state.requests.filter(
          (entry) => entry.path === "/v1/auth/password",
        );
      const refreshesBeforeWrong = refreshCount();
      const oldToken = identity.state.current.accessToken;
      assert.match(
        await app.invokeError("local_identity_change_password", {
          currentPassword: "wrong-password",
          newPassword: "a-new-long-password",
        }),
        /"code":"AUTH_INVALID_CREDENTIALS"/,
      );
      assert.equal(refreshCount(), refreshesBeforeWrong);
      assert.equal(identity.state.tokens.has(oldToken), true);

      assert.match(
        await app.invokeError("local_identity_change_password", {
          currentPassword: "correct-horse",
          newPassword: "too-short",
        }),
        /"code":"VALIDATION_ERROR"/,
      );

      const changed = await app.invoke("local_identity_change_password", {
        currentPassword: "correct-horse",
        newPassword: "brand-new-long-password",
      });
      assert.equal(changed.loggedIn, true);
      assert.equal(changed.user.email, "owner@example.com");
      assert.equal(identity.state.tokens.has(oldToken), false);
      const changedRequest = passwordRequests().at(-1);
      assert.equal(changedRequest?.auth, `Bearer ${oldToken}`);
      assert.deepEqual(changedRequest?.body, {
        currentPassword: "correct-horse",
        newPassword: "brand-new-long-password",
      });

      // The old password no longer signs in; the new one does.
      await app.invoke("local_identity_logout");
      assert.match(
        await app.invokeError("local_identity_login", {
          email: "owner@example.com",
          password: "correct-horse",
          deviceName: "E2E owner",
        }),
        /"code":"AUTH_INVALID_CREDENTIALS"/,
      );
      const relogin = await app.invoke("local_identity_login", {
        email: "owner@example.com",
        password: "brand-new-long-password",
        deviceName: "E2E owner",
      });
      assert.equal(relogin.loggedIn, true);

      // An expired access token on the password route is rotated once and the
      // change is retried with the fresh bearer.
      identity.state.passwordAuthExpiredOnce = true;
      const tokenBeforeExpired = identity.state.current.accessToken;
      const refreshesBeforeExpired = refreshCount();
      const passwordPostsBefore = passwordRequests().length;
      const secondChange = await app.invoke("local_identity_change_password", {
        currentPassword: "brand-new-long-password",
        newPassword: "another-long-password",
      });
      assert.equal(secondChange.loggedIn, true);
      assert.equal(refreshCount(), refreshesBeforeExpired + 1);
      const expiredPosts = passwordRequests().slice(passwordPostsBefore);
      assert.equal(expiredPosts.length, 2);
      assert.equal(expiredPosts[0]?.auth, `Bearer ${tokenBeforeExpired}`);
      assert.notEqual(expiredPosts[1]?.auth, expiredPosts[0]?.auth);
      assert.deepEqual(expiredPosts[1]?.body, {
        currentPassword: "brand-new-long-password",
        newPassword: "another-long-password",
      });

      await app.invoke("local_identity_logout");
      const finalLogin = await app.invoke("local_identity_login", {
        email: "owner@example.com",
        password: "another-long-password",
        deviceName: "E2E owner",
      });
      assert.equal(finalLogin.loggedIn, true);
      await app.invoke("local_identity_logout");

      // Admin: reads and cancels invites, cannot invite or cancel an admin.
      const adminStatus = await app.invoke("local_identity_login", {
        email: "admin@example.com",
        password: "correct-horse",
        deviceName: "E2E admin",
      });
      assert.equal(adminStatus.user.teamRole, "admin");
      const adminInvites = await app.invoke("list_team_invites");
      assert.equal(adminInvites.invites.length, 2);
      assert.match(
        await app.invokeError("create_team_invite", {
          email: "another-admin@example.com",
          role: "admin",
          groups: null,
          expiresInDays: null,
        }),
        /"code":"TEAM_ACCESS_FORBIDDEN"/,
      );
      const adminNew = await app.invoke("create_team_invite", {
        email: "launcher2@example.com",
        role: "launcher",
        groups: null,
        expiresInDays: null,
      });
      assert.equal(adminNew.invite.role, "launcher");
      assert.match(
        await app.invokeError("cancel_team_invite", {
          inviteId: adminInvite.invite.id,
        }),
        /"code":"TEAM_ACCESS_FORBIDDEN"/,
      );
      await app.invoke("cancel_team_invite", { inviteId: adminNew.invite.id });
      await app.invoke("local_identity_logout");

      // Member: no invitations at all.
      const memberStatus = await app.invoke("local_identity_login", {
        email: "member@example.com",
        password: "correct-horse",
        deviceName: "E2E member",
      });
      assert.equal(memberStatus.user.teamRole, "member");
      assert.match(
        await app.invokeError("list_team_invites"),
        /"code":"TEAM_ACCESS_FORBIDDEN"/,
      );
      assert.match(
        await app.invokeError("create_team_invite", {
          email: "x@example.com",
          role: "member",
          groups: null,
          expiresInDays: null,
        }),
        /"code":"TEAM_ACCESS_FORBIDDEN"/,
      );
      await app.invoke("local_identity_logout");

      // Launcher: listings forbidden, writes read-only.
      const launcherStatus = await app.invoke("local_identity_login", {
        email: "launcher@example.com",
        password: "correct-horse",
        deviceName: "E2E launcher",
      });
      assert.equal(launcherStatus.user.teamRole, "launcher");
      assert.match(
        await app.invokeError("list_team_invites"),
        /"code":"TEAM_ACCESS_FORBIDDEN"/,
      );
      assert.match(
        await app.invokeError("create_team_invite", {
          email: "x@example.com",
          role: "member",
          groups: null,
          expiresInDays: null,
        }),
        /"code":"TEAM_ROLE_READ_ONLY"/,
      );
      assert.match(
        await app.invokeError("cancel_team_invite", {
          inviteId: adminInvite.invite.id,
        }),
        /"code":"TEAM_ROLE_READ_ONLY"/,
      );
    });
  } finally {
    await identity.close();
  }
});

test("community mode off keeps the official route and leaves the local identity service untouched", async () => {
  const identity = await startLocalIdentityService();
  try {
    await withApp(
      "entities-community-mode-off-local-identity",
      async (app) => {
        assert.equal(await app.invoke("get_community_mode"), false);
        const caps = await app.invoke("get_local_capabilities");
        assert.equal(caps.active, false);
        for (const name of [
          "cookieBot",
          "agent",
          "scheduler",
          "remoteControl",
          "remoteSession",
          "team",
        ]) {
          assert.equal(caps[name].state, "off", name);
        }
        const status = await app.invoke("local_identity_status");
        assert.equal(status.configured, true);
        assert.equal(status.loggedIn, false);
        assert.equal(status.user, null);
        assert.match(
          await app.invokeError("local_identity_login", {
            email: "owner@example.com",
            password: "correct-horse",
            deviceName: "E2E desk",
          }),
          /"code":"LOCAL_TEAM_NOT_CONFIGURED"/,
        );
        const tested = await app.invoke("local_identity_test");
        assert.equal(tested.configured, false);
        assert.match(tested.error, /LOCAL_TEAM_NOT_CONFIGURED/);
        assert.match(
          await app.invokeError("list_team_activity", {
            cursor: null,
            limit: null,
            filter: null,
          }),
          /"code":"TEAM_ACTIVITY_FORBIDDEN"/,
        );
        assert.match(
          await app.invokeError("list_team_members"),
          /"code":"TEAM_ACCESS_FORBIDDEN"/,
        );
        // Invitations and local password changes belong to the local identity
        // plane only; with community mode off they refuse without a request.
        assert.match(
          await app.invokeError("list_team_invites"),
          /"code":"LOCAL_TEAM_NOT_CONFIGURED"/,
        );
        assert.match(
          await app.invokeError("create_team_invite", {
            email: "new@example.com",
            role: "member",
            groups: null,
            expiresInDays: null,
          }),
          /"code":"LOCAL_TEAM_NOT_CONFIGURED"/,
        );
        assert.match(
          await app.invokeError("cancel_team_invite", {
            inviteId: "inv-1",
          }),
          /"code":"LOCAL_TEAM_NOT_CONFIGURED"/,
        );
        assert.match(
          await app.invokeError("local_identity_change_password", {
            currentPassword: "correct-horse",
            newPassword: "a-new-long-password",
          }),
          /"code":"LOCAL_TEAM_NOT_CONFIGURED"/,
        );
        // The shared-token sync server still configures the signed-out
        // install the way it always did.
        const saved = await app.invoke("save_sync_settings", {
          syncServerUrl: identity.url,
          syncToken: "shared-token",
        });
        assert.equal(saved.sync_server_url, identity.url);
        assert.equal(saved.sync_token, "shared-token");
        assert.equal(saved.source, "self_hosted");
        const source = await app.invoke("get_sync_source");
        assert.equal(source.active, "self_hosted");
        assert.equal(
          identity.state.requests.length,
          0,
          "community mode off must not touch the local identity service",
        );
      },
      {
        settings: {
          community_mode: false,
          community_services: { team_local: true, auth_url: identity.url },
        },
      },
    );
  } finally {
    await identity.close();
  }
});

test("a ready local Cookie Bot opens its local command surface without an account", async () => {
  await withApp(
    "entities-local-capabilities-ready",
    async (app) => {
      // Seeded before start: the registry has a downloaded Wayfern and the
      // store lives in this isolated root, so the probe can answer ready.
      const capabilities = await app.invoke("check_local_capabilities");
      assert.equal(capabilities.active, true);
      assert.equal(capabilities.cookieBot.state, "ready");

      // The local half of the command surface answers from the local store;
      // an empty enrolment list is the truthful answer and no cloud call can
      // succeed (this session has no account).
      const list = await app.invoke("get_cookie_bot_schedules", {
        scope: "mine",
      });
      assert.deepEqual(list.schedules, []);
      assert.equal(list.scope, "mine");
    },
    {
      seedDownloadedBrowser: true,
      settings: { community_services: { cookie_bot_local: true } },
    },
  );
});

test("a ready local agent answers its commands without an account", async () => {
  await withApp(
    "entities-local-agent-ready",
    async (app) => {
      // The endpoint is configured but deliberately closed: readiness does not
      // depend on a live model, and the connection test has an honest place to
      // land. Scheduler rides on a ready agent.
      const capabilities = await app.invoke("check_local_capabilities");
      assert.equal(capabilities.active, true);
      assert.equal(capabilities.agent.state, "ready");
      assert.equal(capabilities.scheduler.state, "ready");

      // The local playbook library is empty, and a write is refused instead of
      // reaching Donut cloud.
      assert.deepEqual(await app.invoke("list_agent_playbooks"), []);
      assert.match(
        await app.invokeError("create_agent_playbook", {
          playbook: {
            name: "E2E local",
            instructions: "Check the price",
            sites: [],
            shared: false,
          },
        }),
        /"code":"LOCAL_PLAYBOOKS_UNAVAILABLE"/,
      );

      // No account and no other device: chat sync is open and empty, and
      // nothing is metered.
      assert.deepEqual(await app.invoke("get_agent_chat_sync"), {
        locked: false,
      });
      const credits = await app.invoke("get_agent_credits");
      assert.equal(credits.unlimited, true);
      assert.equal(credits.plan, "local");

      // Routines live in the local store: create, list and a manual run all
      // answer locally. The profile does not have to exist for the command to
      // be answered; the task fails on its own after this returns.
      const draft = (patch) => ({
        name: "E2E local routine",
        prompt: "Check the site",
        startUrl: null,
        profileIds: ["e2e-local-profile"],
        schedule: { cron: "0 9 * * *", timezone: "UTC" },
        maxCreditsPerRun: null,
        concurrency: null,
        enabled: true,
        effort: null,
        pace: null,
        caps: null,
        output: null,
        playbookIds: [],
        ...patch,
      });
      const created = await app.invoke("create_agent_routine", {
        routine: draft(),
      });
      assert.equal(typeof created.id, "string");
      assert.ok(created.nextRunAt, "a scheduled local routine names its fire");
      const routines = await app.invoke("list_agent_routines");
      assert.deepEqual(
        routines.map((routine) => routine.id),
        [created.id],
      );
      const batch = await app.invoke("run_agent_routine", {
        id: created.id,
      });
      assert.equal(batch.routineId, created.id);
      assert.equal(batch.tasks.length, 1);
      assert.equal(batch.tasks[0].profileId, "e2e-local-profile");
      const runs = await app.invoke("list_agent_routine_runs", {
        id: created.id,
      });
      assert.equal(runs.length, 1);
      assert.equal(runs[0].profileId, "e2e-local-profile");

      // What a local install cannot promise is refused, never cloud-faked.
      assert.match(
        await app.invokeError("create_agent_routine", {
          routine: draft({
            name: "E2E bad cron",
            schedule: { cron: "0 9 * * MON", timezone: "UTC" },
          }),
        }),
        /"code":"LOCAL_CRON_UNSUPPORTED"/,
      );
      assert.match(
        await app.invokeError("set_agent_routine_hook", { id: created.id }),
        /"code":"LOCAL_HOOK_UNSUPPORTED"/,
      );

      // The model key stays behind the vault: only presence and the last four
      // characters come back, and neither settings JSON nor the key file
      // carries it in the clear.
      assert.deepEqual(await app.invoke("get_agent_llm_key_status"), {
        present: false,
        hint: null,
      });
      const saved = await app.invoke("set_agent_llm_api_key", {
        key: "sk-e2e-1234567890abcd",
      });
      assert.equal(saved.present, true);
      assert.equal(saved.hint, "••••abcd");
      const settingsDir = path.join(app.dataRoot, "data", "settings");
      const settingsJson = await readFile(
        path.join(settingsDir, "app_settings.json"),
        "utf8",
      );
      assert.ok(!settingsJson.includes("sk-e2e"));
      const keyBytes = await readFile(
        path.join(settingsDir, "agent_llm_key.dat"),
      );
      assert.ok(!keyBytes.toString("utf8").includes("sk-e2e"));
      assert.deepEqual(await app.invoke("clear_agent_llm_api_key"), {
        present: false,
        hint: null,
      });
      assert.equal(
        existsSync(path.join(settingsDir, "agent_llm_key.dat")),
        false,
      );

      // A test against a closed port is the local unreachable path; a live
      // model is exercised by the verifier with its own mock server.
      assert.match(
        await app.invokeError("test_agent_llm_connection"),
        /"code":"LOCAL_LLM_UNREACHABLE"/,
      );
    },
    {
      settings: {
        community_services: {
          agent_local: true,
          scheduler_local: true,
          agent_llm_base_url: "http://127.0.0.1:1/v1",
          agent_llm_model: "e2e-model",
        },
      },
    },
  );
});

test("a local agent without its endpoint names what it needs", async () => {
  await withApp(
    "entities-local-agent-needs-setup",
    async (app) => {
      const capabilities = await app.invoke("check_local_capabilities");
      assert.equal(capabilities.active, true);
      assert.equal(capabilities.agent.state, "needsSetup");
      assert.deepEqual(capabilities.agent.missing, [
        "agentLlmBaseUrl",
        "agentLlmModel",
      ]);
      // The scheduler is only meaningful on a ready agent.
      assert.equal(capabilities.scheduler.state, "degraded");
      assert.equal(capabilities.scheduler.code, "LOCAL_SCHEDULER_NOT_READY");

      // Its commands answer with the local setup error, not a cloud refusal.
      assert.match(
        await app.invokeError("list_agent_routines"),
        /"code":"LOCAL_AGENT_NOT_READY"/,
      );
    },
    {
      settings: {
        community_services: {
          agent_local: true,
          scheduler_local: true,
        },
      },
    },
  );
});

test("Pro launch arguments persist, clone, validate, and update the edit time", async () => {
  await withApp(
    "entities-launch-args-pro",
    async (app) => {
      const profile = await createProfile(app, "Pro Launch Arguments");
      const metadata = path.join(
        app.dataRoot,
        "data",
        "profiles",
        profile.id,
        "metadata.json",
      );
      const stored = JSON.parse(await readFile(metadata, "utf8"));
      stored.updated_at = 1;
      await writeFile(metadata, JSON.stringify(stored));
      const custom = [
        "--disable-gpu",
        "--autoplay-policy=no-user-gesture-required",
      ];
      await app.invoke("update_wayfern_config", {
        profileId: profile.id,
        config: {
          ...stored.wayfern_config,
          launch_args: ["  --disable-gpu  ", "", custom[1]],
          // So the copy below needs no browser for its device.
          randomize_fingerprint_on_launch: true,
        },
      });
      const saved = JSON.parse(await readFile(metadata, "utf8"));
      assert.deepEqual(saved.wayfern_config.launch_args, custom);
      assert.ok(saved.updated_at > 1);
      const cloned = await app.invoke("clone_profile", {
        profileId: profile.id,
        name: "Cloned Launch Arguments",
      });
      assert.deepEqual(cloned.wayfern_config.launch_args, custom);
      saved.updated_at = 2;
      await writeFile(metadata, JSON.stringify(saved));
      await app.invoke("update_wayfern_config", {
        profileId: profile.id,
        config: saved.wayfern_config,
      });
      assert.equal(JSON.parse(await readFile(metadata, "utf8")).updated_at, 2);
      for (const [arg, code] of [
        ["--user-data-dir=/tmp/other", "WAYFERN_LAUNCH_ARG_RESERVED"],
        ["--window-size 800,600", "WAYFERN_LAUNCH_ARG_INVALID"],
        ["--renderer-cmd-prefix=/tmp/x", "WAYFERN_LAUNCH_ARG_NOT_ALLOWED"],
        ["--renderer-process-limit=999", "WAYFERN_LAUNCH_ARG_VALUE_INVALID"],
      ]) {
        assert.match(
          await app.invokeError("update_wayfern_config", {
            profileId: profile.id,
            config: { ...saved.wayfern_config, launch_args: [arg] },
          }),
          new RegExp(`"code":"${code}"`),
        );
        assert.deepEqual(
          JSON.parse(await readFile(metadata, "utf8")).wayfern_config
            .launch_args,
          custom,
        );
      }
      await app.invoke("update_wayfern_config", {
        profileId: profile.id,
        config: { ...saved.wayfern_config, launch_args: [] },
      });
      assert.deepEqual(
        JSON.parse(await readFile(metadata, "utf8")).wayfern_config
          .launch_args ?? [],
        [],
      );
      assert.deepEqual(
        (await app.invoke("list_browser_profiles")).find(
          (p) => p.id === cloned.id,
        ).wayfern_config.launch_args,
        custom,
      );
    },
    { extraEnv: { WAYFERN_TEST_TOKEN: "e2e-local-launch-args" } },
  );
});

test("with no browser to ask, the profile creation allowance is unknown", async () => {
  await withApp("entities-generation-allowance", async (app) => {
    // The allowance is the browser's answer; this suite has no Wayfern binary.
    assert.equal(await app.invoke("get_profile_creation_allowance"), null);
  });
});

test("font packs report not installed and refuse slim and restore without Wayfern", async () => {
  await withApp("entities-wayfern-font-packs", async (app) => {
    // This isolated root has no Wayfern install, so every command here is a
    // read or a refusal: nothing is deleted and nothing is downloaded.
    const status = await app.invoke("get_wayfern_font_packs", { force: false });
    assert.equal(status.installed, false);
    assert.equal(status.version, null);
    assert.equal(status.mode, "unknown");
    assert.equal(status.totalBytes, 0);
    assert.equal(status.requiredBytes, 0);
    assert.equal(status.reclaimableBytes, 0);
    assert.equal(status.reclaimedBytes, 0);
    assert.equal(status.canSlim, false);
    assert.equal(status.slimBlockedReason, "wayfern_not_installed");
    assert.deepEqual(status.packs, []);
    assert.equal(status.error?.code, "WAYFERN_FONT_PACKS_NOT_INSTALLED");

    const slimError = await app.invokeError("slim_wayfern_font_packs");
    assert.match(slimError, /WAYFERN_FONT_PACKS_NOT_INSTALLED/);
    const restoreError = await app.invokeError("restore_wayfern_font_packs");
    assert.match(restoreError, /WAYFERN_FONT_PACKS_NOT_INSTALLED/);

    // Nothing was left behind that would make the next read think Wayfern is
    // installed; the forced reread agrees with the first.
    const again = await app.invoke("get_wayfern_font_packs", { force: true });
    assert.equal(again.installed, false);
    assert.equal(again.mode, "unknown");
    assert.equal(again.error?.code, "WAYFERN_FONT_PACKS_NOT_INSTALLED");
  });
});

const ENGINE_FEATURE_IDS = [
  "fingerprint",
  "fingerprintEdit",
  "crossOs",
  "launchArgs",
  "screenSampler",
  "cookieManage",
  "cookieCopy",
  "cookieBot",
  "agent",
  "remoteSession",
  "remoteFleet",
  "syncFollower",
  "networkRequests",
  "debugEndpoint",
  "sync",
  "portable",
  "clone",
  "preLaunchGate",
];

const CHROME_BLOCKED_FEATURES = {
  fingerprint: ["engines.chrome.realFingerprint", "ENGINE_FEATURE_UNSUPPORTED"],
  fingerprintEdit: [
    "engines.chrome.realFingerprint",
    "ENGINE_FEATURE_UNSUPPORTED",
  ],
  crossOs: ["engines.chrome.noCrossOs", "ENGINE_FEATURE_UNSUPPORTED"],
  launchArgs: ["engines.chrome.realFingerprint", "ENGINE_FEATURE_UNSUPPORTED"],
  screenSampler: [
    "engines.chrome.realFingerprint",
    "ENGINE_FEATURE_UNSUPPORTED",
  ],
  cookieManage: [
    "engines.chrome.cookieUnsupported",
    "ENGINE_FEATURE_UNSUPPORTED",
  ],
  cookieCopy: [
    "engines.chrome.cookieUnsupported",
    "ENGINE_FEATURE_UNSUPPORTED",
  ],
  cookieBot: ["cookieBot.requiresWayfern", "COOKIE_BOT_LOCAL_REQUIRES_WAYFERN"],
  remoteSession: [
    "engines.chrome.remoteUnsupported",
    "ENGINE_FEATURE_UNSUPPORTED",
  ],
  remoteFleet: [
    "engines.chrome.remoteUnsupported",
    "ENGINE_FEATURE_UNSUPPORTED",
  ],
};

test("local engines report Wayfern and a missing host Chrome", async () => {
  await withApp(
    "entities-local-engines-missing",
    async (app) => {
      const engines = await app.invoke("get_local_engines", { force: true });
      assert.deepEqual(
        engines.map((engine) => engine.id),
        ["wayfern", "chrome"],
      );
      const [wayfern, chrome] = engines;

      assert.equal(wayfern.source, "bundled");
      assert.equal(wayfern.displayName, "Wayfern");
      assert.equal(wayfern.available, false);
      assert.equal(wayfern.error?.code, "BROWSER_NOT_DOWNLOADED");
      for (const feature of ENGINE_FEATURE_IDS) {
        assert.equal(wayfern.capabilities[feature].ok, true, feature);
        assert.equal(
          wayfern.capabilities[feature].reasonKey,
          undefined,
          feature,
        );
      }

      assert.equal(chrome.source, "host");
      assert.equal(chrome.displayName, "Google Chrome");
      assert.equal(chrome.available, false);
      assert.equal(chrome.version, null);
      assert.equal(chrome.executable, null);
      assert.equal(chrome.error?.code, "LOCAL_CHROME_NOT_INSTALLED");
      for (const feature of ENGINE_FEATURE_IDS) {
        const capability = chrome.capabilities[feature];
        const blocked = CHROME_BLOCKED_FEATURES[feature];
        if (blocked) {
          assert.equal(capability.ok, false, feature);
          assert.equal(capability.reasonKey, blocked[0], feature);
          assert.equal(capability.errorCode, blocked[1], feature);
        } else {
          assert.equal(capability.ok, true, feature);
          assert.equal(capability.reasonKey, undefined, feature);
        }
      }

      const status = await app.invoke("get_local_chrome_status", {
        force: true,
      });
      assert.equal(status.available, false);
      assert.equal(status.name, "Google Chrome");
      assert.equal(status.version, null);
      assert.equal(status.executable, null);
      assert.equal(status.channel, null);
      assert.equal(status.minVersion, "112");
      assert.equal(status.error?.code, "LOCAL_CHROME_NOT_INSTALLED");
      assert.ok(status.checkedAt > 0);
    },
    { extraEnv: { DONUT_E2E_CHROME_PATH: "" } },
  );
});

test("the e2e Chrome seam reports a detected host engine", async () => {
  const executable = process.execPath;
  await withApp(
    "entities-local-engines-detected",
    async (app) => {
      const engines = await app.invoke("get_local_engines", { force: true });
      const chrome = engines.find((engine) => engine.id === "chrome");
      assert.equal(chrome.available, true);
      assert.equal(chrome.displayName, "Google Chrome");
      assert.equal(chrome.version, "143.0.2.0");
      assert.equal(chrome.executable, executable);
      assert.equal(chrome.error, null);
      assert.equal(chrome.capabilities.fingerprint.ok, false);
      assert.equal(chrome.capabilities.agent.ok, true);

      const status = await app.invoke("get_local_chrome_status", {
        force: true,
      });
      assert.equal(status.available, true);
      assert.equal(status.name, "Chromium");
      assert.equal(status.version, "143.0.2.0");
      assert.equal(status.executable, executable);
      assert.equal(status.channel, "chromium");
      assert.equal(status.minVersion, "112");
      assert.equal(status.error, null);
    },
    {
      extraEnv: {
        DONUT_E2E_CHROME_PATH: executable,
        DONUT_E2E_CHROME_VERSION: "143.0.2.0",
        DONUT_E2E_CHROME_CHANNEL: "chromium",
      },
    },
  );
});

test("the e2e Chrome seam flags an unsupported version", async () => {
  await withApp(
    "entities-local-engines-old-chrome",
    async (app) => {
      const status = await app.invoke("get_local_chrome_status", {
        force: true,
      });
      assert.equal(status.available, false);
      assert.equal(status.version, "90.0.0.0");
      assert.equal(status.error?.code, "LOCAL_CHROME_UNSUPPORTED_VERSION");
      assert.match(status.error?.detail ?? "", /112/);
      const engines = await app.invoke("get_local_engines", { force: true });
      const chrome = engines.find((engine) => engine.id === "chrome");
      assert.equal(chrome.available, false);
      assert.equal(chrome.error?.code, "LOCAL_CHROME_UNSUPPORTED_VERSION");
    },
    {
      extraEnv: {
        DONUT_E2E_CHROME_PATH: process.execPath,
        DONUT_E2E_CHROME_VERSION: "90.0.0.0",
      },
    },
  );
});
