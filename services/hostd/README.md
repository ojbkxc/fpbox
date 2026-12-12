# fpbox-hostd

The outbound half of a self-hosted fpbox remote session. It pairs with an
`fpbox-relay`, registers over a WebSocket it dials out from, and serves the
sessions the relay assigns.

## Run

```sh
fpbox-hostd \
  --relay http://127.0.0.1:8788 \
  --pair-code ABCD-2345 \
  --profile-dir ./profiles \
  --browser wayfern --wayfern-bin /opt/wayfern/wayfern
```

The first run redeems the pairing code for a host device token; the relay
stores only the token's SHA-256. Later runs may pass `--device-token` instead.
Nothing listens: the daemon only makes outbound connections, and the token
travels in the `Authorization` header, never in a URL.

Environment: `FPBOX_RELAY_URL`, `FPBOX_PAIR_CODE`, `FPBOX_DEVICE_TOKEN`,
`FPBOX_HOST_NAME`, `FPBOX_HOST_PLATFORM`. See `--help` for every flag.

## What a session does

1. Applies the desktop's exit rule to `{profile-dir}/{profile-id}/proxy.json`
   (loopback, private and LAN addresses are refused; VLESS/VMess/Trojan/
   Hysteria2 are refused because they need a local sidecar).
2. Starts a headless Chromium-family browser with
   `--headless=new --remote-debugging-port=… --user-data-dir=…`.
3. Connects to the browser's CDP endpoint and to the relay's data socket, and
   copies frames verbatim in both directions (16 MiB ceiling).
4. Reports `provisioning → ready → ready(cdpReady) → closed|error` over the
   control socket. The relay alone decides when the session is announced
   `live`.

## Limitations (state these, do not paper over them)

- **No fingerprint fidelity.** The desktop applies a Wayfern identity document
  it generates; this daemon does not have it. A Wayfern started here has the
  profile directory but not the profile's fingerprint, and a Chromium fallback
  has no fingerprint at all. Sessions run from this daemon are NOT
  fingerprint-faithful.
- The proxy sidecar (`proxy.json`) is a new contract. If the sync side never
  materializes it, the exit check sees "no exit" and allows the session.
- Browser shutdown kills the process tree on Windows (`taskkill /T /F`) and
  the process group elsewhere; a browser that ignores SIGKILL is logged and
  abandoned rather than waited on forever.
