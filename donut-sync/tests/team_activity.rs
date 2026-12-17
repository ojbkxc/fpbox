//! W6.2 end to end: the team activity log (report, page, filters, CSV,
//! server events, prune), the lock list with member e-mails, and the local
//! mode reported by /readyz.

mod common;

use common::{Server, bucket, http, raw_store, run_command, run_to_exit, storage_env};
use donut_sync::store::Store;
use serde_json::{Value, json};

const PRIVATE_KEY_PATH: &str = concat!(
  env!("CARGO_MANIFEST_DIR"),
  "/tests/fixtures/test-jwt-private.pem"
);
const ISSUER: &str = "https://sync.example.test";
const OWNER_EMAIL: &str = "owner@example.test";
const OWNER_PASSWORD: &str = "owner-password-123";
const MEMBER_EMAIL: &str = "member@example.test";

async fn local_server_with(bucket_name: &str, extra: &[(&str, Option<&str>)]) -> Server {
  let mut env = vec![
    ("SYNC_TOKEN", None),
    ("SYNC_AUTH_MODE", Some("local")),
    ("SYNC_JWT_PRIVATE_KEY_PATH", Some(PRIVATE_KEY_PATH)),
    ("SYNC_PUBLIC_URL", Some(ISSUER)),
  ];
  env.extend_from_slice(extra);
  Server::start(bucket_name, &env).await
}

async fn local_server(bucket_name: &str) -> Server {
  local_server_with(bucket_name, &[]).await
}

async fn call(
  client: &reqwest::Client,
  method: reqwest::Method,
  server: &Server,
  path: &str,
  token: Option<&str>,
  body: Option<Value>,
) -> (u16, Value) {
  let mut request = client.request(method, format!("{}{path}", server.url));
  if let Some(token) = token {
    request = request.bearer_auth(token);
  }
  if let Some(body) = body {
    request = request.json(&body);
  }
  let response = request.send().await.unwrap();
  let status = response.status().as_u16();
  let text = response.text().await.unwrap();
  (
    status,
    serde_json::from_str(&text).unwrap_or(Value::String(text)),
  )
}

async fn get(
  client: &reqwest::Client,
  server: &Server,
  path: &str,
  token: Option<&str>,
) -> (u16, Value) {
  call(client, reqwest::Method::GET, server, path, token, None).await
}

async fn post(
  client: &reqwest::Client,
  server: &Server,
  path: &str,
  token: Option<&str>,
  body: Value,
) -> (u16, Value) {
  call(
    client,
    reqwest::Method::POST,
    server,
    path,
    token,
    Some(body),
  )
  .await
}

async fn login(client: &reqwest::Client, server: &Server, email: &str, password: &str) -> Value {
  let (status, body) = post(
    client,
    server,
    "/v1/auth/login",
    None,
    json!({ "email": email, "password": password }),
  )
  .await;
  assert_eq!(status, 200, "{body}");
  body
}

async fn bootstrap(client: &reqwest::Client, server: &Server) -> Value {
  let (status, body) = post(
    client,
    server,
    "/v1/auth/bootstrap",
    None,
    json!({
      "email": OWNER_EMAIL,
      "password": OWNER_PASSWORD,
      "name": "Owner",
      "teamName": "Test Team",
    }),
  )
  .await;
  assert_eq!(status, 201, "{body}");
  body
}

async fn invite_member(
  client: &reqwest::Client,
  server: &Server,
  owner_token: &str,
  role: &str,
) -> Value {
  let (status, invite) = post(
    client,
    server,
    "/v1/team/invites",
    Some(owner_token),
    json!({ "email": MEMBER_EMAIL, "role": role }),
  )
  .await;
  assert_eq!(status, 201, "{invite}");
  let (status, member) = post(
    client,
    server,
    "/v1/auth/register",
    None,
    json!({
      "inviteToken": invite["token"],
      "email": MEMBER_EMAIL,
      "password": "member-password-123",
      "name": "Member",
    }),
  )
  .await;
  assert_eq!(status, 201, "{member}");
  member
}

fn items(page: &Value) -> Vec<Value> {
  page["items"].as_array().cloned().unwrap_or_default()
}

fn actions(page: &Value) -> Vec<String> {
  items(page)
    .iter()
    .map(|item| item["action"].as_str().unwrap_or("").to_string())
    .collect()
}

#[tokio::test]
async fn activity_reports_pages_filters_and_exports_csv() {
  let server = local_server(&bucket("activity")).await;
  let client = http();
  let owner = bootstrap(&client, &server).await;
  let owner_token = owner["accessToken"].as_str().unwrap().to_string();
  let owner_id = owner["user"]["id"].as_str().unwrap().to_string();
  let member = invite_member(&client, &server, &owner_token, "member").await;
  let member_token = member["accessToken"].as_str().unwrap().to_string();
  let member_id = member["user"]["id"].as_str().unwrap().to_string();

  // Server events from inviting and joining.
  let (status, page) = get(&client, &server, "/v1/team/activity", Some(&owner_token)).await;
  assert_eq!(status, 200, "{page}");
  let invite_event = items(&page)
    .into_iter()
    .find(|item| item["action"] == "member.invite")
    .expect("member.invite event");
  assert_eq!(invite_event["source"], "server");
  assert_eq!(invite_event["actor"]["kind"], "service");
  assert_eq!(invite_event["actor"]["email"], OWNER_EMAIL);
  assert_eq!(invite_event["target"]["type"], "invitation");
  assert_eq!(invite_event["target"]["name"], MEMBER_EMAIL);
  let join_event = items(&page)
    .into_iter()
    .find(|item| item["action"] == "member.join")
    .expect("member.join event");
  assert_eq!(join_event["source"], "server");
  assert_eq!(join_event["actor"]["kind"], "service");
  assert_eq!(join_event["target"]["type"], "member");
  assert_eq!(join_event["target"]["id"], member_id);
  assert!(join_event["id"].as_i64().unwrap() > 0);

  // Members may report but not read the log.
  let (status, refused) = get(&client, &server, "/v1/team/activity", Some(&member_token)).await;
  assert_eq!(status, 403, "{refused}");
  assert_eq!(refused["code"], "TEAM_ACTIVITY_FORBIDDEN");
  let response = client
    .get(format!("{}/v1/team/activity.csv", server.url))
    .bearer_auth(&member_token)
    .send()
    .await
    .unwrap();
  assert_eq!(response.status(), 403);
  let refused: Value = response.json().await.unwrap();
  assert_eq!(refused["code"], "TEAM_ACTIVITY_FORBIDDEN");

  // A client report becomes two items with the caller forced as actor.
  let (status, accepted) = post(
    &client,
    &server,
    "/v1/team/activity",
    Some(&member_token),
    json!({
      "events": [
        {
          "action": "profile.rename",
          "targetType": "profile",
          "targetId": "p1",
          "targetName": "Shop",
          "detail": { "fields": ["name"] },
        },
        {
          "action": "proxy.delete",
          "targetType": "proxy",
          "targetId": "px1",
        },
      ],
    }),
  )
  .await;
  assert_eq!((status, accepted), (200, json!({ "accepted": 2 })));

  let (status, page) = get(
    &client,
    &server,
    "/v1/team/activity?limit=50",
    Some(&owner_token),
  )
  .await;
  assert_eq!(status, 200, "{page}");
  let all = items(&page);
  assert_eq!(all.len(), 4);
  // Newest first: proxy.delete got the higher id, then profile.rename.
  assert_eq!(all[0]["action"], "proxy.delete");
  assert_eq!(all[1]["action"], "profile.rename");
  assert_eq!(all[0]["source"], "client");
  assert_eq!(all[0]["actor"]["userId"], member_id);
  assert_eq!(all[0]["actor"]["email"], MEMBER_EMAIL);
  assert_eq!(all[0]["actor"]["kind"], "desktop");
  assert_eq!(
    all[0]["target"],
    json!({ "type": "proxy", "id": "px1", "name": null })
  );
  assert!(all[0]["detail"].is_null());
  assert_eq!(
    all[1]["target"],
    json!({ "type": "profile", "id": "p1", "name": "Shop" })
  );
  assert_eq!(all[1]["detail"], json!({ "fields": ["name"] }));
  assert!(all[0]["id"].as_i64().unwrap() > all[1]["id"].as_i64().unwrap());
  assert_eq!(page["nextCursor"], Value::Null);

  // Paging walks the whole log with strictly older cursors.
  let mut collected = Vec::new();
  let mut cursor: Option<String> = None;
  let mut pages = 0;
  loop {
    let path = match &cursor {
      Some(cursor) => format!("/v1/team/activity?limit=2&cursor={cursor}"),
      None => "/v1/team/activity?limit=2".to_string(),
    };
    let (status, page) = get(&client, &server, &path, Some(&owner_token)).await;
    assert_eq!(status, 200, "{page}");
    let batch = items(&page);
    pages += 1;
    assert!(batch.len() <= 2);
    collected.extend(batch);
    cursor = page["nextCursor"].as_str().map(str::to_string);
    if cursor.is_none() {
      break;
    }
    assert!(pages < 10, "paging did not finish");
  }
  assert_eq!(pages, 2);
  assert_eq!(collected.len(), 4);
  let ids: Vec<i64> = collected
    .iter()
    .map(|item| item["id"].as_i64().unwrap())
    .collect();
  let mut sorted = ids.clone();
  sorted.sort_unstable();
  sorted.reverse();
  assert_eq!(ids, sorted, "pages stay newest first");
  let mut unique = ids.clone();
  unique.dedup();
  assert_eq!(unique.len(), 4, "no repeated items between pages");

  // Filters.
  for (query, expected) in [
    ("action=profile.*", vec!["profile.rename"]),
    ("action=proxy.delete", vec!["proxy.delete"]),
    ("targetType=proxy", vec!["proxy.delete"]),
    ("targetType=invitation", vec!["member.invite"]),
  ] {
    let (status, filtered) = get(
      &client,
      &server,
      &format!("/v1/team/activity?{query}"),
      Some(&owner_token),
    )
    .await;
    assert_eq!(status, 200, "{query}: {filtered}");
    assert_eq!(actions(&filtered), expected, "{query}");
  }
  let (status, by_actor) = get(
    &client,
    &server,
    &format!("/v1/team/activity?actorUserId={member_id}"),
    Some(&owner_token),
  )
  .await;
  assert_eq!(status, 200, "{by_actor}");
  assert_eq!(actions(&by_actor).len(), 3);
  assert!(
    items(&by_actor)
      .iter()
      .all(|item| item["actor"]["userId"] == member_id)
  );
  let (status, old) = get(
    &client,
    &server,
    "/v1/team/activity?since=2000-01-01T00:00:00Z",
    Some(&owner_token),
  )
  .await;
  assert_eq!(status, 200, "{old}");
  assert_eq!(items(&old).len(), 4);
  let (status, future) = get(
    &client,
    &server,
    "/v1/team/activity?since=2999-01-01T00:00:00Z",
    Some(&owner_token),
  )
  .await;
  assert_eq!(status, 200, "{future}");
  assert_eq!(items(&future).len(), 0);
  assert_eq!(future["nextCursor"], Value::Null);

  // Bad queries are TEAM_ACTIVITY_INVALID.
  for query in [
    "cursor=1;drop",
    "cursor=1234567890123456",
    "limit=0",
    "limit=201",
    "limit=x",
    "action=Profile.delete",
    "action=profile",
    "actorUserId=a%26b",
    "targetType=planet",
    "since=yesterday",
  ] {
    let (status, body) = get(
      &client,
      &server,
      &format!("/v1/team/activity?{query}"),
      Some(&owner_token),
    )
    .await;
    assert_eq!(status, 400, "{query}: {body}");
    assert_eq!(body["code"], "TEAM_ACTIVITY_INVALID", "{query}");
  }

  // Bad reports are TEAM_ACTIVITY_INVALID too.
  for body in [
    json!({}),
    json!({ "events": "nope" }),
    json!({ "events": [{ "action": "bad", "targetType": "profile", "targetId": "p1" }] }),
    json!({ "events": [{ "action": "profile.delete", "targetTypeplanet": "x", "targetId": "p1" }] }),
    json!({ "events": [{ "action": "proxy.delete", "targetType": "profile", "targetId": "p1" }] }),
    json!({ "events": [{ "action": "profile.delete", "targetType": "profile", "targetId": "" }] }),
    json!({ "events": [{ "action": "profile.delete", "targetType": "profile", "targetId": "p1", "detail": "nope" }] }),
    // Membership and invitation events are server-only; a member cannot forge them.
    json!({ "events": [{ "action": "member.remove", "targetType": "member", "targetId": "u1" }] }),
    json!({ "events": [{ "action": "member.role_change", "targetType": "member", "targetId": "u1" }] }),
    json!({ "events": [{ "action": "invitation.cancel", "targetType": "invitation", "targetId": "i1" }] }),
    json!({ "events": vec![json!({ "action": "profile.delete", "targetType": "profile", "targetId": "p1" }); 51] }),
  ] {
    let (status, refused) = post(
      &client,
      &server,
      "/v1/team/activity",
      Some(&member_token),
      body,
    )
    .await;
    assert_eq!(status, 400, "{refused}");
    assert_eq!(refused["code"], "TEAM_ACTIVITY_INVALID");
  }
  let (status, empty) = post(
    &client,
    &server,
    "/v1/team/activity",
    Some(&member_token),
    json!({ "events": [] }),
  )
  .await;
  assert_eq!((status, empty), (200, json!({ "accepted": 0 })));

  // More server events: login, role, access, removal, and an invite cancel.
  let _ = login(&client, &server, OWNER_EMAIL, OWNER_PASSWORD).await;
  let (status, invite) = post(
    &client,
    &server,
    "/v1/team/invites",
    Some(&owner_token),
    json!({ "email": "temp@example.test", "role": "member" }),
  )
  .await;
  assert_eq!(status, 201, "{invite}");
  let invite_id = invite["invite"]["id"].as_str().unwrap();
  let (status, _) = call(
    &client,
    reqwest::Method::DELETE,
    &server,
    &format!("/v1/team/invites/{invite_id}"),
    Some(&owner_token),
    None,
  )
  .await;
  assert_eq!(status, 204);
  let (status, changed) = call(
    &client,
    reqwest::Method::PATCH,
    &server,
    &format!("/v1/team/members/{member_id}/role"),
    Some(&owner_token),
    Some(json!({ "role": "admin" })),
  )
  .await;
  assert_eq!(status, 200, "{changed}");
  // The new admin can now read the log.
  let admin = login(&client, &server, MEMBER_EMAIL, "member-password-123").await;
  let admin_token = admin["accessToken"].as_str().unwrap().to_string();
  let (status, page) = get(
    &client,
    &server,
    "/v1/team/activity?limit=1",
    Some(&admin_token),
  )
  .await;
  assert_eq!(status, 200, "{page}");
  let (status, changed) = call(
    &client,
    reqwest::Method::PUT,
    &server,
    &format!("/v1/team/members/{member_id}/access"),
    Some(&owner_token),
    Some(json!({ "groups": ["g1"] })),
  )
  .await;
  assert_eq!(status, 200, "{changed}");
  let (status, _) = call(
    &client,
    reqwest::Method::DELETE,
    &server,
    &format!("/v1/team/members/{member_id}"),
    Some(&owner_token),
    None,
  )
  .await;
  assert_eq!(status, 204);

  let (status, page) = get(
    &client,
    &server,
    "/v1/team/activity?limit=200",
    Some(&owner_token),
  )
  .await;
  assert_eq!(status, 200, "{page}");
  let all = items(&page);
  for action in [
    "member.login",
    "invitation.cancel",
    "member.role_change",
    "member.access_change",
    "member.remove",
  ] {
    assert!(
      all.iter().any(|item| item["action"] == action),
      "missing {action}: {:?}",
      actions(&page)
    );
  }
  let role_event = all
    .iter()
    .find(|item| item["action"] == "member.role_change")
    .unwrap();
  assert_eq!(
    role_event["detail"],
    json!({ "from": "member", "to": "admin" })
  );
  assert_eq!(role_event["source"], "server");
  assert_eq!(role_event["actor"]["kind"], "service");
  let access_event = all
    .iter()
    .find(|item| item["action"] == "member.access_change")
    .unwrap();
  assert_eq!(access_event["detail"], json!({ "groups": 1 }));
  let remove_event = all
    .iter()
    .find(|item| item["action"] == "member.remove")
    .unwrap();
  assert_eq!(remove_event["target"]["type"], "member");
  assert_eq!(remove_event["target"]["id"], member_id);
  // Both the owner login and the member's admin login are recorded.
  assert!(
    all
      .iter()
      .any(|item| item["action"] == "member.login" && item["actor"]["userId"] == owner_id)
  );
  assert!(
    all
      .iter()
      .any(|item| item["action"] == "member.login" && item["actor"]["userId"] == member_id)
  );

  // CSV export has the header, one row per item, and follows filters.
  let response = client
    .get(format!("{}/v1/team/activity.csv", server.url))
    .bearer_auth(&owner_token)
    .send()
    .await
    .unwrap();
  assert_eq!(response.status(), 200);
  let content_type = response
    .headers()
    .get("content-type")
    .unwrap()
    .to_str()
    .unwrap()
    .to_string();
  assert!(content_type.starts_with("text/csv"), "{content_type}");
  let csv = response.text().await.unwrap();
  let mut lines = csv.lines();
  assert_eq!(
    lines.next().unwrap(),
    "at,actorEmail,actorKind,action,targetType,targetId,targetName,detail"
  );
  assert_eq!(lines.count(), all.len());
  assert!(csv.contains("profile.rename"), "{csv}");
  assert!(csv.contains("proxy.delete"), "{csv}");
  assert!(csv.contains("Shop"), "{csv}");
  let response = client
    .get(format!(
      "{}/v1/team/activity.csv?action=profile.%2A",
      server.url
    ))
    .bearer_auth(&owner_token)
    .send()
    .await
    .unwrap();
  assert_eq!(response.status(), 200);
  let csv = response.text().await.unwrap();
  assert_eq!(csv.lines().count(), 2, "{csv}");
  assert!(csv.contains("profile.rename"));
  assert!(!csv.contains("proxy.delete"));
  let (status, body) = get(
    &client,
    &server,
    "/v1/team/activity.csv?targetType=planet",
    Some(&owner_token),
  )
  .await;
  assert_eq!(status, 400, "{body}");
  assert_eq!(body["code"], "TEAM_ACTIVITY_INVALID");
}

#[tokio::test]
async fn prune_activity_command_removes_old_batches_only() {
  let bucket_name = bucket("prune");
  let server = local_server(&bucket_name).await;
  let client = http();
  let owner = bootstrap(&client, &server).await;
  let owner_token = owner["accessToken"].as_str().unwrap().to_string();
  let team_id = owner["team"]["id"].as_str().unwrap().to_string();

  // One real, recent batch through the report endpoint.
  let (status, _) = post(
    &client,
    &server,
    "/v1/team/activity",
    Some(&owner_token),
    json!({ "events": [{ "action": "profile.delete", "targetType": "profile", "targetId": "p1" }] }),
  )
  .await;
  assert_eq!(status, 200);

  // An old batch written directly, older than the 30-day window.
  let old_seq = donut_sync::time::now_ms() - 40 * 86_400_000;
  let reverse = donut_sync::activity::REVERSE_BASE - old_seq;
  let old_key = format!("_team/activity/{team_id}/{reverse:013}-deadbeef.json");
  let raw = raw_store(&bucket_name);
  raw
    .put_object(
      &old_key,
      json!({
        "events": [{
          "id": old_seq,
          "at": "2020-01-01T00:00:00Z",
          "actor": { "userId": null, "email": "old@example.test", "kind": "service" },
          "action": "profile.delete",
          "target": { "type": "profile", "id": "old", "name": null },
          "detail": null,
          "source": "server"
        }]
      })
      .to_string()
      .into_bytes(),
      "application/json",
      &[],
    )
    .await
    .unwrap();

  let storage = storage_env(&bucket_name);
  let env: Vec<(&str, &str)> = storage
    .iter()
    .map(|(key, value)| (*key, value.as_str()))
    .collect();
  let (code, out) = run_command(&["prune-activity", "--days", "30"], &env);
  assert_eq!(code, 0, "{out}");
  assert!(
    out.contains("Pruned 1 activity batches older than 30 days"),
    "{out}"
  );
  assert!(
    raw.head_object(&old_key).await.is_err(),
    "the old batch is gone"
  );
  let (status, page) = get(
    &client,
    &server,
    "/v1/team/activity?limit=50",
    Some(&owner_token),
  )
  .await;
  assert_eq!(status, 200, "{page}");
  assert!(
    items(&page)
      .iter()
      .any(|item| item["action"] == "profile.delete" && item["target"]["id"] == "p1")
  );

  // A second run has nothing left to prune.
  let (code, out) = run_command(&["prune-activity", "--days", "30"], &env);
  assert_eq!(code, 0, "{out}");
  assert!(out.contains("Pruned 0 activity batches"), "{out}");

  // Missing or malformed arguments are refused with exit 2.
  let (code, out) = run_command(&["prune-activity"], &env);
  assert_eq!(code, 2, "{out}");
  assert!(out.contains("--days is required"), "{out}");
  let (code, out) = run_command(&["prune-activity", "--days", "soon"], &env);
  assert_eq!(code, 2, "{out}");
  // 0 and out-of-range values are refused: --days 0 would wipe every batch.
  for bad in ["0", "36501", "18446744073709551615"] {
    let (code, out) = run_command(&["prune-activity", "--days", bad], &env);
    assert_eq!(code, 2, "{bad}: {out}");
  }
  let (code, out) = run_command(&["prune-activity", "--help"], &env);
  assert_eq!(code, 0, "{out}");
  assert!(out.contains("prune-activity"), "{out}");
}

#[tokio::test]
async fn locks_list_shows_member_email_and_readyz_reports_local_mode() {
  let bucket_name = bucket("locks-list");
  let server = local_server(&bucket_name).await;
  let client = http();
  let owner = bootstrap(&client, &server).await;
  let owner_token = owner["accessToken"].as_str().unwrap().to_string();
  let owner_id = owner["user"]["id"].as_str().unwrap().to_string();
  let member = invite_member(&client, &server, &owner_token, "member").await;
  let member_token = member["accessToken"].as_str().unwrap().to_string();
  let member_id = member["user"]["id"].as_str().unwrap().to_string();

  let ready: Value = client
    .get(format!("{}/readyz", server.url))
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
  assert_eq!(ready["status"], "ready");
  assert_eq!(ready["s3"], true);
  assert_eq!(ready["mode"], "local");
  assert!(ready.get("accountUrl").is_none());

  let acquire = |device: &str, root: &str| {
    json!({
      "profileRoot": root,
      "deviceId": device,
      "deviceName": device,
      "ttlSeconds": 90,
      "force": false,
    })
  };
  let (status, lease) = post(
    &client,
    &server,
    "/v1/locks/acquire",
    Some(&owner_token),
    acquire("dev-a", "profiles/p1/"),
  )
  .await;
  assert_eq!(status, 200, "{lease}");
  let (status, _) = post(
    &client,
    &server,
    "/v1/locks/acquire",
    Some(&member_token),
    acquire("dev-b", "profiles/p2/"),
  )
  .await;
  assert_eq!(status, 200);

  // Any member sees the team's active locks with user ids and e-mails.
  let (status, locks) = get(&client, &server, "/v1/locks", Some(&member_token)).await;
  assert_eq!(status, 200, "{locks}");
  let list = locks.as_array().unwrap();
  assert_eq!(list.len(), 2, "{locks}");
  assert_eq!(list[0]["profileId"], "p1");
  assert_eq!(list[0]["lockedBy"], owner_id);
  assert_eq!(list[0]["lockedByEmail"], OWNER_EMAIL);
  assert_eq!(list[0]["userId"], owner_id);
  assert_eq!(list[0]["email"], OWNER_EMAIL);
  assert_eq!(list[0]["deviceId"], "dev-a");
  assert!(list[0]["lockedAt"].is_string());
  assert!(list[0]["expiresAt"].is_string());
  assert_eq!(list[1]["profileId"], "p2");
  assert_eq!(list[1]["lockedBy"], member_id);
  assert_eq!(list[1]["lockedByEmail"], MEMBER_EMAIL);

  // Releasing one leaves only the other.
  let (status, _) = post(
    &client,
    &server,
    "/v1/locks/release",
    Some(&owner_token),
    json!({ "profileRoot": "profiles/p1/", "token": lease["token"] }),
  )
  .await;
  assert_eq!(status, 200);
  let (status, locks) = get(&client, &server, "/v1/locks", Some(&owner_token)).await;
  assert_eq!(status, 200, "{locks}");
  assert_eq!(locks.as_array().unwrap().len(), 1);
  assert_eq!(locks[0]["profileId"], "p2");

  // A team-namespaced lease (teams/{team}/profiles/{id}/) reports its plain
  // profile id too.
  let now = donut_sync::time::now_ms();
  let nested = json!({
    "token": "t-nested",
    "deviceId": "dev-t",
    "deviceName": "T",
    "sub": member_id,
    "acquiredAtMs": now - 5_000,
    "expiresAtMs": now + 60_000,
  });
  raw_store(&bucket_name)
    .put_object(
      &format!(".donut-sync-at-rest/locks/users/{owner_id}/teams/t1/profiles/p3/lease.json"),
      nested.to_string().into_bytes(),
      "application/json",
      &[],
    )
    .await
    .unwrap();
  let (status, locks) = get(&client, &server, "/v1/locks", Some(&owner_token)).await;
  assert_eq!(status, 200, "{locks}");
  let list = locks.as_array().unwrap();
  assert_eq!(list.len(), 2, "{locks}");
  assert_eq!(list[0]["profileId"], "p2");
  assert_eq!(list[1]["profileId"], "p3");

  // An expired lease written directly is not listed.
  let expired = json!({
    "token": "t-expired",
    "deviceId": "dev-c",
    "deviceName": "C",
    "sub": owner_id,
    "acquiredAtMs": now - 10_000,
    "expiresAtMs": now - 1_000,
  });
  raw_store(&bucket_name)
    .put_object(
      &format!(".donut-sync-at-rest/locks/users/{owner_id}/profiles/p9/lease.json"),
      expired.to_string().into_bytes(),
      "application/json",
      &[],
    )
    .await
    .unwrap();
  let (status, locks) = get(&client, &server, "/v1/locks", Some(&owner_token)).await;
  assert_eq!(status, 200, "{locks}");
  assert_eq!(locks.as_array().unwrap().len(), 2);

  // Without a token it is unauthorized; old modes do not have the route.
  let (status, body) = get(&client, &server, "/v1/locks", None).await;
  assert_eq!(status, 401, "{body}");
  assert_eq!(body["code"], "AUTH_REQUIRED");
  let old = Server::start(&bucket("old-locks"), &[]).await;
  let (status, body) = get(&client, &old, "/v1/locks", Some(common::SYNC_TOKEN)).await;
  assert_eq!(status, 404, "{body}");
}

fn activity_key(team: &str, seq: i64, suffix: &str) -> String {
  format!(
    "_team/activity/{team}/{:013}-{suffix}.json",
    donut_sync::activity::REVERSE_BASE - seq
  )
}

async fn put_batch(raw: &donut_sync::s3::S3Store, key: &str) {
  raw
    .put_object(key, b"{\"events\":[]}".to_vec(), "application/json", &[])
    .await
    .unwrap();
}

#[tokio::test]
async fn activity_retention_prunes_on_startup_and_zero_turns_it_off() {
  let bucket_name = bucket("retention");
  let raw = raw_store(&bucket_name);
  raw.create_bucket().await.unwrap();
  let now = donut_sync::time::now_ms();
  let old_key = activity_key("team1", now - 40 * 86_400_000, "oldbatch");
  let fresh_key = activity_key("team1", now, "freshbat");
  put_batch(&raw, &old_key).await;
  put_batch(&raw, &fresh_key).await;

  let server = local_server_with(
    &bucket_name,
    &[("SYNC_ACTIVITY_RETENTION_DAYS", Some("30"))],
  )
  .await;
  let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
  loop {
    let logs = server.logs();
    if raw.head_object(&old_key).await.is_err()
      && logs.contains("Pruned 1 activity batches older than 30 days")
    {
      assert!(
        logs.contains("Activity retention scheduled days=30"),
        "{logs}"
      );
      break;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "startup prune did not run: {logs}"
    );
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
  }
  assert!(
    raw.head_object(&fresh_key).await.is_ok(),
    "a recent batch stays"
  );

  // Zero (like unset) leaves the log alone and starts no timer.
  let off_bucket = bucket("retention-off");
  let off_raw = raw_store(&off_bucket);
  off_raw.create_bucket().await.unwrap();
  let kept_key = activity_key("team1", now - 40 * 86_400_000, "keptold");
  put_batch(&off_raw, &kept_key).await;
  let off = local_server_with(&off_bucket, &[("SYNC_ACTIVITY_RETENTION_DAYS", Some("0"))]).await;
  tokio::time::sleep(std::time::Duration::from_millis(300)).await;
  assert!(
    off_raw.head_object(&kept_key).await.is_ok(),
    "off keeps old batches"
  );
  assert!(!off.logs().contains("Activity retention scheduled"));
}

#[test]
fn invalid_activity_retention_is_refused_at_startup() {
  let storage = storage_env(&bucket("bad-retention"));
  let mut env: Vec<(&str, String)> = storage;
  env.push(("SYNC_TOKEN", "test-sync-token-0123456789abcdef".to_string()));
  env.push(("SYNC_ACTIVITY_RETENTION_DAYS", "soon".to_string()));
  let refs: Vec<(&str, &str)> = env
    .iter()
    .map(|(key, value)| (*key, value.as_str()))
    .collect();
  let (code, out) = run_to_exit(&refs);
  assert_eq!(code, 1, "{out}");
  assert!(out.contains("SYNC_ACTIVITY_RETENTION_DAYS"), "{out}");
}
