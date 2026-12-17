# Donut Sync

The server behind [sync in Donut Browser](https://donutbrowser.com/docs/sync). It
authenticates devices, gives each account its own part of one S3-compatible
bucket, and signs short-lived URLs, so profile files go directly between each
device and storage.

To run your own server, use the Docker image `donutbrowser/donut-sync`. The
[self-hosting guide](https://donutbrowser.com/docs/self-hosting) has the
compose file and every environment variable.

## Build and run

```bash
cargo build --release
SYNC_TOKEN=... S3_ENDPOINT=... S3_ACCESS_KEY_ID=... S3_SECRET_ACCESS_KEY=... \
  S3_BUCKET=... ./target/release/donut-sync
```

`.env.example` lists the variables. A `.env` file in the working directory is
also read.

With `SYNC_AT_REST_KEY` set, the server encrypts every object it stores.
Downloads and uploads from current apps go through it, large files in parts.
Older apps still upload straight to storage, and the server encrypts those
files minutes later. Objects stored before
stay readable; `donut-sync migrate-at-rest --help` encrypts them in place, and
`donut-sync verify-at-rest` checks that none is left in plaintext.

## Local identity and team mode

`SYNC_AUTH_MODE=local` makes the server its own team service, with no call to
the Donut API. Accounts sign in with e-mail and password; access tokens are
RS256 JWTs signed here (`SYNC_JWT_PRIVATE_KEY` or `SYNC_JWT_PRIVATE_KEY_PATH`),
published at `GET /v1/auth/jwks`, and rotated with refresh tokens
(`POST /v1/auth/refresh`). The first owner is created with
`POST /v1/auth/bootstrap` (loopback only unless `SYNC_BOOTSTRAP_TOKEN` is set,
sent as `setupToken`) or `donut-sync create-owner --email ...` on the host.
Members join through `POST /v1/team/invites` and `POST /v1/auth/register`.

Routes in this mode:

- `POST /v1/auth/{bootstrap,register,login,refresh,logout,password}`,
  `GET /v1/auth/me`, `GET /v1/auth/jwks`
- `GET/PATCH /v1/team/info`, `GET /v1/team/members`,
  `PUT /v1/team/members/{id}/access`, `PATCH /v1/team/members/{id}/role`,
  `DELETE /v1/team/members/{id}`, `GET/POST /v1/team/invites`,
  `DELETE /v1/team/invites/{id}`
- `GET/POST /v1/team/activity`, `GET /v1/team/activity.csv`
- `GET /v1/locks` (active profile leases with user ids and e-mails)
- the existing `/v1/objects/*`, `/v1/locks/*` and `/v1/objects/subscribe`
  routes accept local access tokens

Team records live under `_team/` in the bucket (conditional writes; sealed
when `SYNC_AT_REST_KEY` is set). Roles and groups are read from the stored
membership, not from token claims. The server records membership, role,
access, invite and login activity; members may report their own events with
`POST /v1/team/activity` (stored with `source: "client"` and the caller as
actor). Reading the activity log or CSV is limited to owners and admins;
other members get `403 TEAM_ACTIVITY_FORBIDDEN`. Malformed queries or reports
return `400 TEAM_ACTIVITY_INVALID`. Entries live under
`_team/activity/{teamId}/`, newest first. `SYNC_ACTIVITY_RETENTION_DAYS`
set to a positive number prunes batches older than that many days once at
startup and every 24 hours; unset or 0 leaves pruning manual with
`donut-sync prune-activity --days N`. `/readyz` includes `"mode": "local"`.

## Test

The end-to-end tests run the binary against the S3 server in
`docker-compose.yml`:

```bash
docker compose -f docker-compose.yml up -d --wait
cargo test
docker compose -f docker-compose.yml down -v
```

Known issue with rclone on Windows: rclone 1.76.1's `serve s3` with
`--vfs-cache-mode writes` can leave a 0-byte object when a conditional PUT
(`If-Match`) overwrites an existing object, after which the server reads back
an empty body. Use `--vfs-cache-mode off` for local runs on Windows. The
`docker-compose.yml` service runs on Linux with `writes` and does not
reproduce it. Without Docker, a local rclone works the same way (the tests use
port 8987 with key `minioadmin,minioadmin`):

```bash
rclone serve s3 /path/to/data --addr 127.0.0.1:8987 \
  --auth-key minioadmin,minioadmin --force-path-style --vfs-cache-mode off
```
