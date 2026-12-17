//! Local identity mode end to end: the server's own accounts, tokens, single
//! team, members, invites, and the existing object/lock/subscribe routes run
//! on local access tokens.

mod common;

use std::time::Duration;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use base64::Engine;
use common::{
  Server, StorageRequest, bucket, http, raw_store, run_command, run_to_exit, storage_env,
};
use donut_sync::store::{Store, collect};
use serde_json::{Value, json};

const PRIVATE_KEY: &str = include_str!("fixtures/test-jwt-private.pem");
const PRIVATE_KEY_PATH: &str = concat!(
  env!("CARGO_MANIFEST_DIR"),
  "/tests/fixtures/test-jwt-private.pem"
);
const ISSUER: &str = "https://sync.example.test";
const OWNER_EMAIL: &str = "owner@example.test";
const OWNER_PASSWORD: &str = "owner-password-123";
const AT_REST_KEY: &str = "k1:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

fn kid_of_key() -> String {
  donut_sync::jwt::SigningKey::from_pem(PRIVATE_KEY)
    .unwrap()
    .kid()
    .to_string()
}

async fn local_server(bucket: &str) -> Server {
  local_server_with(bucket, &[]).await
}

async fn local_server_with(bucket: &str, extra: &[(&str, Option<&str>)]) -> Server {
  let mut env: Vec<(&str, Option<&str>)> = vec![
    ("SYNC_TOKEN", None),
    ("SYNC_AUTH_MODE", Some("local")),
    ("SYNC_JWT_PRIVATE_KEY_PATH", Some(PRIVATE_KEY_PATH)),
    ("SYNC_PUBLIC_URL", Some(ISSUER)),
  ];
  env.extend_from_slice(extra);
  Server::start(bucket, &env).await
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

async fn login(
  client: &reqwest::Client,
  server: &Server,
  email: &str,
  password: &str,
) -> (u16, Value) {
  post(
    client,
    server,
    "/v1/auth/login",
    None,
    json!({ "email": email, "password": password, "deviceName": "test-device" }),
  )
  .await
}

async fn bootstrap(
  client: &reqwest::Client,
  server: &Server,
  email: &str,
  password: &str,
) -> Value {
  let (status, body) = post(
    client,
    server,
    "/v1/auth/bootstrap",
    None,
    json!({ "email": email, "password": password, "name": "Owner", "teamName": "Test Team" }),
  )
  .await;
  assert_eq!(status, 201, "{body}");
  body
}

/// Invites `email` and registers them, returning the login body.
async fn invite_and_register(
  client: &reqwest::Client,
  server: &Server,
  owner_token: &str,
  email: &str,
  role: &str,
  group_ids: Value,
) -> Value {
  let mut body = json!({ "email": email, "role": role });
  if !group_ids.is_null() {
    body["groupIds"] = group_ids;
  }
  let (status, invite) = post(client, server, "/v1/team/invites", Some(owner_token), body).await;
  assert_eq!(status, 201, "{invite}");
  let token = invite["token"].as_str().unwrap().to_string();
  let (status, registered) = post(
    client,
    server,
    "/v1/auth/register",
    None,
    json!({
      "inviteToken": token,
      "email": email,
      "password": "member-password-123",
      "name": "Member",
      "deviceName": "member-device",
    }),
  )
  .await;
  assert_eq!(status, 201, "{registered}");
  registered
}

fn b64(value: Value) -> String {
  base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string())
}

fn jwt_part(token: &str, index: usize) -> Value {
  let part = token.split('.').nth(index).unwrap();
  let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
    .decode(part)
    .unwrap();
  serde_json::from_slice(&bytes).unwrap()
}

fn sign_token(header: Value, claims: Value) -> String {
  let input = format!("{}.{}", b64(header), b64(claims));
  let der = donut_sync::jwt::pem_decode(PRIVATE_KEY).unwrap().1;
  let pair = RsaKeyPair::from_pkcs8(&der).unwrap();
  let mut signature = vec![0; pair.public_modulus_len()];
  pair
    .sign(
      &RSA_PKCS1_SHA256,
      &SystemRandom::new(),
      input.as_bytes(),
      &mut signature,
    )
    .unwrap();
  format!(
    "{input}.{}",
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(signature)
  )
}

fn sign_with_kid(kid: &str, claims: Value) -> String {
  sign_token(json!({ "alg": "RS256", "typ": "JWT", "kid": kid }), claims)
}

fn now_secs() -> i64 {
  donut_sync::time::now_ms() / 1000
}

fn base_claims(sub: &str, sid: &str, tv: u64) -> Value {
  json!({
    "iss": ISSUER,
    "aud": "donut-sync",
    "sub": sub,
    "scope": "sync",
    "tv": tv,
    "sid": sid,
    "iat": now_secs(),
    "exp": now_secs() + 300,
  })
}

async fn raw_json(bucket: &str, key: &str) -> Value {
  let text = raw_store(bucket).get_object_text(key).await.unwrap();
  serde_json::from_str(&text).unwrap()
}

async fn write_raw_json(bucket: &str, key: &str, value: &Value) {
  raw_store(bucket)
    .put_object(key, value.to_string().into_bytes(), "application/json", &[])
    .await
    .unwrap();
}

async fn put(
  client: &reqwest::Client,
  server: &Server,
  token: &str,
  key: &str,
  metadata: Value,
) -> (u16, Value) {
  let (status, out) = post(
    client,
    server,
    "/v1/objects/presign-upload",
    Some(token),
    json!({ "key": key, "contentType": "application/json", "metadata": metadata }),
  )
  .await;
  if status == 200 {
    let mut request = client
      .put(out["url"].as_str().unwrap())
      .header("content-type", "application/json")
      .body("{}");
    for (name, value) in out["metadata"].as_object().into_iter().flatten() {
      request = request.header(format!("x-amz-meta-{name}"), value.as_str().unwrap());
    }
    let stored = request.send_to_storage().await;
    assert!(
      stored.status().is_success(),
      "PUT {key}: {} {}",
      stored.status(),
      stored.text().await.unwrap()
    );
  }
  (status, out)
}

#[tokio::test]
async fn bootstrap_is_one_time_and_exposes_jwks() {
  let name = bucket("local-boot");
  let server = local_server(&name).await;
  let client = http();

  let first = post(
    &client,
    &server,
    "/v1/auth/bootstrap",
    None,
    json!({
      "email": OWNER_EMAIL,
      "password": OWNER_PASSWORD,
      "name": "Owner",
      "teamName": "Team One",
    }),
  );
  let second = post(
    &client,
    &server,
    "/v1/auth/bootstrap",
    None,
    json!({
      "email": "second@example.test",
      "password": "second-password-123",
      "name": "Owner",
      "teamName": "Team One",
    }),
  );
  let ((status_a, body_a), (status_b, body_b)) = tokio::join!(first, second);
  let (winner_status, winner, loser_status, loser) = if status_a == 201 {
    (status_a, body_a, status_b, body_b)
  } else {
    (status_b, body_b, status_a, body_a)
  };
  assert_eq!(winner_status, 201, "{winner}");
  assert_eq!(loser_status, 409, "{loser}");
  assert_eq!(loser["code"], "ALREADY_BOOTSTRAPPED");

  assert_eq!(winner["tokenType"], "Bearer");
  assert_eq!(winner["expiresIn"], 900);
  assert!(
    winner["user"]["email"] == OWNER_EMAIL || winner["user"]["email"] == "second@example.test"
  );
  assert_eq!(winner["user"]["name"], "Owner");
  assert_eq!(winner["team"]["name"], "Team One");
  assert_eq!(winner["team"]["role"], "owner");
  assert_eq!(winner["team"]["ownerId"], winner["user"]["id"]);
  assert!(winner["team"]["groupIds"].is_null());
  let access = winner["accessToken"].as_str().unwrap();
  let refresh = winner["refreshToken"].as_str().unwrap();
  assert!(refresh.starts_with("rt_"));

  // The access token is a signed RS256 JWT with the documented claims.
  let header = jwt_part(access, 0);
  let claims = jwt_part(access, 1);
  assert_eq!(header["alg"], "RS256");
  assert_eq!(claims["iss"], ISSUER);
  assert_eq!(claims["aud"], "donut-sync");
  assert_eq!(claims["sub"], winner["user"]["id"]);
  assert_eq!(claims["scope"], "sync");
  assert_eq!(claims["tv"], 0);
  assert!(claims["sid"].is_string());
  assert!(claims["jti"].is_string());
  assert_eq!(
    claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap(),
    900
  );

  // The JWKS public key verifies the token; its kid matches the header.
  let (status, jwks) = get(&client, &server, "/v1/auth/jwks", None).await;
  assert_eq!(status, 200);
  let keys = jwks["keys"].as_array().unwrap();
  assert_eq!(keys.len(), 1);
  let jwk = &keys[0];
  assert_eq!(jwk["kty"], "RSA");
  assert_eq!(jwk["use"], "sig");
  assert_eq!(jwk["alg"], "RS256");
  assert_eq!(jwk["kid"], header["kid"]);
  let decode = |field: &str| {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
      .decode(jwk[field].as_str().unwrap())
      .unwrap()
  };
  let public = donut_sync::jwt::public_key_from_parts(&decode("n"), &decode("e")).unwrap();
  let verified = donut_sync::jwt::verify_rs256(access, &public).unwrap();
  assert_eq!(verified["sub"], winner["user"]["id"]);

  // A second bootstrap is refused; so is a weak password on a fresh server.
  let (status, again) = post(
    &client,
    &server,
    "/v1/auth/bootstrap",
    None,
    json!({ "email": "third@example.test", "password": "third-password-123" }),
  )
  .await;
  assert_eq!(
    (status, again["code"].clone()),
    (409, json!("ALREADY_BOOTSTRAPPED"))
  );

  let fresh = local_server(&bucket("local-weak")).await;
  let (status, body) = post(
    &client,
    &fresh,
    "/v1/auth/bootstrap",
    None,
    json!({ "email": "owner@example.test", "password": "short" }),
  )
  .await;
  assert_eq!(status, 400, "{body}");
  assert_eq!(body["code"], "VALIDATION_ERROR");
}

#[tokio::test]
async fn bootstrap_off_loopback_requires_the_setup_token() {
  let client = http();

  // No SYNC_BOOTSTRAP_TOKEN: a proxied request (non-loopback) is refused.
  let refused = local_server(&bucket("local-noboot")).await;
  let response = client
    .post(format!("{}/v1/auth/bootstrap", refused.url))
    .header("x-forwarded-for", "203.0.113.9")
    .json(&json!({ "email": OWNER_EMAIL, "password": OWNER_PASSWORD }))
    .send()
    .await
    .unwrap();
  assert_eq!(response.status(), 403);
  let body: Value = response.json().await.unwrap();
  assert_eq!(body["code"], "BOOTSTRAP_REQUIRES_TOKEN");

  // With SYNC_BOOTSTRAP_TOKEN it is required on loopback too.
  let guarded = local_server_with(
    &bucket("local-boot-token"),
    &[(
      "SYNC_BOOTSTRAP_TOKEN",
      Some("setup-secret-0123456789abcdef"),
    )],
  )
  .await;
  let (status, body) = post(
    &client,
    &guarded,
    "/v1/auth/bootstrap",
    None,
    json!({ "email": OWNER_EMAIL, "password": OWNER_PASSWORD }),
  )
  .await;
  assert_eq!(status, 403, "{body}");
  assert_eq!(body["code"], "BOOTSTRAP_FORBIDDEN");
  let response = client
    .post(format!("{}/v1/auth/bootstrap", guarded.url))
    .header("x-forwarded-for", "203.0.113.9")
    .json(&json!({
      "email": OWNER_EMAIL,
      "password": OWNER_PASSWORD,
      "setupToken": "setup-secret-0123456789abcdef",
    }))
    .send()
    .await
    .unwrap();
  assert_eq!(response.status(), 201);
}

#[tokio::test]
async fn passwords_are_argon2_and_failed_logins_are_rate_limited() {
  let name = bucket("local-pass");
  let server = local_server(&name).await;
  let client = http();
  let owner = bootstrap(&client, &server, OWNER_EMAIL, OWNER_PASSWORD).await;
  let user_id = owner["user"]["id"].as_str().unwrap();

  let stored = raw_json(&name, &format!("_team/users/{user_id}.json")).await;
  let hash = stored["passwordHash"].as_str().unwrap();
  assert!(hash.starts_with("$argon2id$"), "{hash}");
  assert!(!hash.contains(OWNER_PASSWORD));
  assert_eq!(stored["emailLower"], OWNER_EMAIL);
  // The e-mail index is stored under the hash of the address.
  assert!(
    raw_store(&name)
      .head_object(&donut_sync::local_team::email_key(OWNER_EMAIL))
      .await
      .is_ok()
  );

  // Wrong password and unknown address answer the same 401.
  let (status, body) = login(&client, &server, OWNER_EMAIL, "wrong-password-123").await;
  assert_eq!(status, 401, "{body}");
  assert_eq!(body["code"], "AUTH_INVALID_CREDENTIALS");
  let (status, body) = login(
    &client,
    &server,
    "nobody@example.test",
    "wrong-password-123",
  )
  .await;
  assert_eq!(status, 401, "{body}");
  assert_eq!(body["code"], "AUTH_INVALID_CREDENTIALS");

  // Nine more failures reach ten; the eleventh attempt is rate limited.
  for _ in 0..9 {
    let (status, _) = login(&client, &server, OWNER_EMAIL, "wrong-password-123").await;
    assert_eq!(status, 401);
  }
  let (status, body) = login(&client, &server, OWNER_EMAIL, OWNER_PASSWORD).await;
  assert_eq!(status, 429, "{body}");
  assert_eq!(body["code"], "RATE_LIMITED");

  // A forwarding header is client-controlled and does not pick a fresh
  // counter, so it cannot reset the rate limit.
  let response = client
    .post(format!("{}/v1/auth/login", server.url))
    .header("x-forwarded-for", "198.51.100.7")
    .json(&json!({ "email": OWNER_EMAIL, "password": OWNER_PASSWORD }))
    .send()
    .await
    .unwrap();
  assert_eq!(response.status(), 429);
  let body: Value = response.json().await.unwrap();
  assert_eq!(body["code"], "RATE_LIMITED");

  // The address stays blocked.
  let (status, body) = login(&client, &server, OWNER_EMAIL, "wrong-password-123").await;
  assert_eq!(status, 429, "{body}");
}

#[tokio::test]
async fn failed_bootstrap_attempts_are_rate_limited() {
  let server = local_server_with(
    &bucket("local-boot-rl"),
    &[(
      "SYNC_BOOTSTRAP_TOKEN",
      Some("setup-secret-0123456789abcdef"),
    )],
  )
  .await;
  let client = http();
  for _ in 0..10 {
    let (status, body) = post(
      &client,
      &server,
      "/v1/auth/bootstrap",
      None,
      json!({
        "email": OWNER_EMAIL,
        "password": OWNER_PASSWORD,
        "setupToken": "wrong-setup-secret-0123456789",
      }),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["code"], "BOOTSTRAP_FORBIDDEN");
  }
  let (status, body) = post(
    &client,
    &server,
    "/v1/auth/bootstrap",
    None,
    json!({
      "email": OWNER_EMAIL,
      "password": OWNER_PASSWORD,
      "setupToken": "setup-secret-0123456789abcdef",
    }),
  )
  .await;
  assert_eq!(status, 429, "{body}");
  assert_eq!(body["code"], "RATE_LIMITED");
}

#[tokio::test]
async fn access_tokens_are_checked_claim_by_claim() {
  let bucket_name = bucket("local-jwt");
  let server = local_server(&bucket_name).await;
  let client = http();
  let owner = bootstrap(&client, &server, OWNER_EMAIL, OWNER_PASSWORD).await;
  let access = owner["accessToken"].as_str().unwrap();
  let user_id = owner["user"]["id"].as_str().unwrap();
  let claims = jwt_part(access, 1);
  let sid = claims["sid"].as_str().unwrap();
  let kid = kid_of_key();

  // The server's own token works.
  let (status, me) = get(&client, &server, "/v1/auth/me", Some(access)).await;
  assert_eq!(status, 200, "{me}");
  assert_eq!(me["user"]["id"], user_id);
  assert_eq!(me["user"]["role"], "owner");
  assert_eq!(me["user"]["teamId"], owner["team"]["id"]);
  assert!(me["user"]["groupIds"].is_null());
  assert_eq!(me["team"]["memberCount"], 1);
  assert_eq!(me["team"]["ownerId"], user_id);

  let base = base_claims(user_id, sid, 0);
  let mut bad = Vec::new();
  // Wrong kid.
  bad.push(sign_token(
    json!({ "alg": "RS256", "typ": "JWT", "kid": "not-a-key" }),
    base.clone(),
  ));
  // Missing kid.
  bad.push(sign_token(
    json!({ "alg": "RS256", "typ": "JWT" }),
    base.clone(),
  ));
  // Wrong iss, aud, scope.
  for (name, value) in [
    ("iss", json!("https://other.example.test")),
    ("aud", json!("someone-else")),
    ("scope", json!("agent")),
    ("tv", json!(1)),
    ("sid", json!("0123456789abcdef0123456789abcdef")),
    ("sub", json!("another-user")),
    ("exp", json!(now_secs() - 60)),
    ("nbf", json!(now_secs() + 600)),
  ] {
    let mut claims = base.clone();
    claims[name] = value;
    bad.push(sign_with_kid(&kid, claims));
  }
  // No exp at all.
  let mut no_exp = base.clone();
  no_exp.as_object_mut().unwrap().remove("exp");
  bad.push(sign_with_kid(&kid, no_exp));
  // A token whose signature was tampered with under the right kid.
  let mut parts: Vec<String> = sign_with_kid(&kid, base)
    .split('.')
    .map(str::to_string)
    .collect();
  let mut signature = parts[2].clone().into_bytes();
  signature[10] = if signature[10] == b'A' { b'B' } else { b'A' };
  parts[2] = String::from_utf8(signature).unwrap();
  bad.push(parts.join("."));

  for (index, token) in bad.iter().enumerate() {
    let (status, body) = get(&client, &server, "/v1/auth/me", Some(token)).await;
    assert_eq!(status, 401, "token {index}: {body}");
    let (status, body) = post(
      &client,
      &server,
      "/v1/objects/list",
      Some(token),
      json!({ "prefix": "" }),
    )
    .await;
    assert_eq!(status, 401, "object route token {index}: {body}");
  }
  // No bearer token at all.
  let (status, body) = get(&client, &server, "/v1/auth/me", None).await;
  assert_eq!(status, 401, "{body}");
  assert_eq!(body["code"], "AUTH_REQUIRED");
}

#[tokio::test]
async fn refresh_rotates_has_a_grace_window_and_revokes_on_replay() {
  let name = bucket("local-refresh");
  let server = local_server(&name).await;
  let client = http();
  let owner = bootstrap(&client, &server, OWNER_EMAIL, OWNER_PASSWORD).await;
  let first_access = owner["accessToken"].as_str().unwrap().to_string();
  let first_refresh = owner["refreshToken"].as_str().unwrap().to_string();
  let sid = jwt_part(&first_access, 1)["sid"]
    .as_str()
    .unwrap()
    .to_string();

  let (status, rotated) = post(
    &client,
    &server,
    "/v1/auth/refresh",
    None,
    json!({ "refreshToken": first_refresh }),
  )
  .await;
  assert_eq!(status, 200, "{rotated}");
  let second_access = rotated["accessToken"].as_str().unwrap().to_string();
  let second_refresh = rotated["refreshToken"].as_str().unwrap().to_string();
  assert_ne!(first_refresh, second_refresh);
  assert_ne!(first_access, second_access);
  assert_eq!(rotated["tokenType"], "Bearer");
  assert_eq!(rotated["user"]["email"], OWNER_EMAIL);
  assert_eq!(jwt_part(&second_access, 1)["sid"], sid);
  let (status, _) = get(&client, &server, "/v1/auth/me", Some(&second_access)).await;
  assert_eq!(status, 200);

  // A background retry with the old token inside the grace window answers
  // with the same rotated token, so the first response stays valid.
  let (status, graced) = post(
    &client,
    &server,
    "/v1/auth/refresh",
    None,
    json!({ "refreshToken": first_refresh }),
  )
  .await;
  assert_eq!(status, 200, "{graced}");
  let third_refresh = graced["refreshToken"].as_str().unwrap().to_string();
  assert_eq!(second_refresh, third_refresh);

  // Move the grace deadline into the past, as if 30 seconds had passed, then
  // replay the rotated token: the session is revoked.
  let session_key = format!("_team/sessions/{sid}.json");
  let mut session = raw_json(&name, &session_key).await;
  session["previousHash"] = json!(donut_sync::local_team::token_hash(&first_refresh));
  session["previousValidUntilMs"] = json!(donut_sync::time::now_ms() - 1000);
  write_raw_json(&name, &session_key, &session).await;
  let (status, body) = post(
    &client,
    &server,
    "/v1/auth/refresh",
    None,
    json!({ "refreshToken": first_refresh }),
  )
  .await;
  assert_eq!(status, 400, "{body}");
  assert_eq!(body["code"], "REFRESH_REPLAYED");
  let revoked = raw_json(&name, &session_key).await;
  assert!(revoked["revokedAt"].is_string(), "{revoked}");

  // The session's current refresh token is now dead too.
  let (status, body) = post(
    &client,
    &server,
    "/v1/auth/refresh",
    None,
    json!({ "refreshToken": third_refresh }),
  )
  .await;
  assert_eq!(status, 401, "{body}");
  assert_eq!(body["code"], "AUTH_REFRESH_INVALID");

  // Unknown and missing refresh tokens are refused.
  for body in [json!({ "refreshToken": "rt_not-a-session" }), json!({})] {
    let (status, refused) = post(&client, &server, "/v1/auth/refresh", None, body).await;
    assert_eq!(status, 401, "{refused}");
    assert_eq!(refused["code"], "AUTH_REFRESH_INVALID");
  }
}

#[tokio::test]
async fn a_grace_retry_does_not_invalidate_the_rotated_token() {
  let name = bucket("local-grace-concurrent");
  let server = local_server(&name).await;
  let client = http();
  let owner = bootstrap(&client, &server, OWNER_EMAIL, OWNER_PASSWORD).await;
  let first_refresh = owner["refreshToken"].as_str().unwrap().to_string();
  let (status, rotated) = post(
    &client,
    &server,
    "/v1/auth/refresh",
    None,
    json!({ "refreshToken": first_refresh }),
  )
  .await;
  assert_eq!(status, 200, "{rotated}");
  let second_refresh = rotated["refreshToken"].as_str().unwrap().to_string();

  // A concurrent retry with the replaced token gets the same new token and
  // leaves it valid for the client that received it first.
  let (status, graced) = post(
    &client,
    &server,
    "/v1/auth/refresh",
    None,
    json!({ "refreshToken": first_refresh }),
  )
  .await;
  assert_eq!(status, 200, "{graced}");
  assert_eq!(graced["refreshToken"], second_refresh);

  let (status, next) = post(
    &client,
    &server,
    "/v1/auth/refresh",
    None,
    json!({ "refreshToken": second_refresh }),
  )
  .await;
  assert_eq!(status, 200, "{next}");
  assert_ne!(next["refreshToken"], second_refresh);
}

#[tokio::test]
async fn logout_password_change_and_removal_revoke_access_and_refresh() {
  let client = http();

  // Logout revokes that session's access and refresh tokens.
  let server = local_server(&bucket("local-logout")).await;
  let owner = bootstrap(&client, &server, OWNER_EMAIL, OWNER_PASSWORD).await;
  let access = owner["accessToken"].as_str().unwrap().to_string();
  let refresh = owner["refreshToken"].as_str().unwrap().to_string();
  let (status, _) = get(&client, &server, "/v1/auth/me", Some(&access)).await;
  assert_eq!(status, 200);
  let (status, _) = post(
    &client,
    &server,
    "/v1/auth/logout",
    Some(&access),
    json!({}),
  )
  .await;
  assert_eq!(status, 204);
  let (status, _) = get(&client, &server, "/v1/auth/me", Some(&access)).await;
  assert_eq!(status, 401);
  let (status, _) = post(
    &client,
    &server,
    "/v1/auth/refresh",
    None,
    json!({ "refreshToken": refresh }),
  )
  .await;
  assert_eq!(status, 401);

  // Password change bumps the token version and revokes every session; the
  // old access token stops working at once despite the 30 second cache.
  let (status, second) = login(&client, &server, OWNER_EMAIL, OWNER_PASSWORD).await;
  assert_eq!(status, 200, "{second}");
  let access = second["accessToken"].as_str().unwrap().to_string();
  let refresh = second["refreshToken"].as_str().unwrap().to_string();
  let (status, _) = get(&client, &server, "/v1/auth/me", Some(&access)).await;
  assert_eq!(status, 200);
  let (status, refused) = post(
    &client,
    &server,
    "/v1/auth/password",
    Some(&access),
    json!({ "currentPassword": "wrong-current-123", "newPassword": "new-owner-password-456" }),
  )
  .await;
  assert_eq!(status, 401, "{refused}");
  assert_eq!(refused["code"], "AUTH_INVALID_CREDENTIALS");
  let (status, body) = post(
    &client,
    &server,
    "/v1/auth/password",
    Some(&access),
    json!({ "currentPassword": OWNER_PASSWORD, "newPassword": "short" }),
  )
  .await;
  assert_eq!(status, 400, "{body}");
  let (status, body) = post(
    &client,
    &server,
    "/v1/auth/password",
    Some(&access),
    json!({ "currentPassword": OWNER_PASSWORD, "newPassword": "new-owner-password-456" }),
  )
  .await;
  assert_eq!(status, 204, "{body}");
  let (status, _) = get(&client, &server, "/v1/auth/me", Some(&access)).await;
  assert_eq!(status, 401);
  let (status, _) = post(
    &client,
    &server,
    "/v1/auth/refresh",
    None,
    json!({ "refreshToken": refresh }),
  )
  .await;
  assert_eq!(status, 401);
  let (status, body) = login(&client, &server, OWNER_EMAIL, OWNER_PASSWORD).await;
  assert_eq!(status, 401, "{body}\n{}", server.logs());
  let (status, relogged) = login(&client, &server, OWNER_EMAIL, "new-owner-password-456").await;
  assert_eq!(status, 200, "{relogged}");
  let owner_access = relogged["accessToken"].as_str().unwrap().to_string();

  // Removing a member revokes their access and refresh at once, even though
  // their caller was cached by the 30 second guard cache.
  let member = invite_and_register(
    &client,
    &server,
    &owner_access,
    "member@example.test",
    "member",
    Value::Null,
  )
  .await;
  let member_access = member["accessToken"].as_str().unwrap().to_string();
  let member_refresh = member["refreshToken"].as_str().unwrap().to_string();
  let member_id = member["user"]["id"].as_str().unwrap().to_string();
  let (status, _) = get(&client, &server, "/v1/auth/me", Some(&member_access)).await;
  assert_eq!(status, 200);
  let (status, body) = call(
    &client,
    reqwest::Method::DELETE,
    &server,
    &format!("/v1/team/members/{member_id}"),
    Some(&owner_access),
    None,
  )
  .await;
  assert_eq!(status, 204, "{body}");
  let (status, _) = get(&client, &server, "/v1/auth/me", Some(&member_access)).await;
  assert_eq!(status, 401);
  let (status, _) = post(
    &client,
    &server,
    "/v1/auth/refresh",
    None,
    json!({ "refreshToken": member_refresh }),
  )
  .await;
  assert_eq!(status, 401);
  // The removed address was freed for a new invite, so the old account can no
  // longer sign in: its email no longer resolves to an account.
  let (status, body) = login(
    &client,
    &server,
    "member@example.test",
    "member-password-123",
  )
  .await;
  assert_eq!(status, 401, "{body}");
  assert_eq!(body["code"], "AUTH_INVALID_CREDENTIALS");
}

#[tokio::test]
async fn invites_check_email_expiry_reuse_and_permissions() {
  let name = bucket("local-invites");
  let server = local_server(&name).await;
  let client = http();
  let owner = bootstrap(&client, &server, OWNER_EMAIL, OWNER_PASSWORD).await;
  let owner_token = owner["accessToken"].as_str().unwrap().to_string();
  let team_id = owner["team"]["id"].as_str().unwrap().to_string();

  // Create an invite for a member.
  let (status, created) = post(
    &client,
    &server,
    "/v1/team/invites",
    Some(&owner_token),
    json!({ "email": "new@example.test", "role": "member" }),
  )
  .await;
  assert_eq!(status, 201, "{created}");
  let invite = &created["invite"];
  let invite_id = invite["id"].as_str().unwrap().to_string();
  let token = created["token"].as_str().unwrap().to_string();
  assert!(!token.is_empty());
  assert_eq!(invite["email"], "new@example.test");
  assert_eq!(invite["role"], "member");
  assert!(invite["groupIds"].is_null());
  assert!(invite["expiresAt"].is_string());
  assert_eq!(invite["createdBy"], owner["user"]["id"]);
  assert_eq!(invite["createdByEmail"], OWNER_EMAIL);
  assert!(invite.get("tokenHash").is_none());

  // The token is never stored in plaintext.
  let stored_text = raw_store(&name)
    .get_object_text(&format!("_team/teams/{team_id}/invites/{invite_id}.json"))
    .await
    .unwrap();
  assert!(!stored_text.contains(&token), "{stored_text}");
  assert!(stored_text.contains("tokenHash"));
  assert!(
    raw_store(&name)
      .head_object(&donut_sync::local_team::invite_token_key(
        &donut_sync::local_team::token_hash(&token)
      ))
      .await
      .is_ok()
  );

  // Listed for managers.
  let (status, listed) = get(&client, &server, "/v1/team/invites", Some(&owner_token)).await;
  assert_eq!(status, 200, "{listed}");
  assert_eq!(listed["invites"].as_array().unwrap().len(), 1);
  assert_eq!(listed["invites"][0]["id"], invite_id);

  // A second pending invite for the same address is refused.
  let (status, duplicate) = post(
    &client,
    &server,
    "/v1/team/invites",
    Some(&owner_token),
    json!({ "email": "NEW@example.test", "role": "member" }),
  )
  .await;
  assert_eq!(status, 409, "{duplicate}");
  assert_eq!(duplicate["code"], "TEAM_CONFLICT");

  // Wrong e-mail is refused.
  let (status, body) = post(
    &client,
    &server,
    "/v1/auth/register",
    None,
    json!({
      "inviteToken": token,
      "email": "other@example.test",
      "password": "member-password-123",
    }),
  )
  .await;
  assert_eq!(status, 400, "{body}");
  assert_eq!(body["code"], "INVITE_INVALID");

  // Registration creates the account and joins the team.
  let (status, member) = post(
    &client,
    &server,
    "/v1/auth/register",
    None,
    json!({
      "inviteToken": token,
      "email": "NEW@example.test",
      "password": "member-password-123",
      "name": "New Member",
    }),
  )
  .await;
  assert_eq!(status, 201, "{member}");
  assert_eq!(member["team"]["role"], "member");
  assert_eq!(member["team"]["id"], team_id);
  let member_token = member["accessToken"].as_str().unwrap().to_string();
  let member_id = member["user"]["id"].as_str().unwrap().to_string();
  let (status, me) = get(&client, &server, "/v1/auth/me", Some(&member_token)).await;
  assert_eq!(status, 200, "{me}");
  assert_eq!(me["user"]["role"], "member");
  assert_eq!(me["user"]["teamId"], team_id);
  assert_eq!(me["team"]["memberCount"], 2);

  // The same token cannot be used again.
  let (status, body) = post(
    &client,
    &server,
    "/v1/auth/register",
    None,
    json!({
      "inviteToken": token,
      "email": "new@example.test",
      "password": "member-password-123",
    }),
  )
  .await;
  assert_eq!(status, 400, "{body}");
  assert_eq!(body["code"], "INVITE_INVALID");

  // An address that already has an account cannot be invited again: the
  // invite could never be redeemed, so creating it is refused up front.
  let (status, listed) = get(&client, &server, "/v1/team/invites", Some(&owner_token)).await;
  assert_eq!(status, 200);
  assert!(listed["invites"][0]["acceptedAt"].is_string());
  let (status, second) = post(
    &client,
    &server,
    "/v1/team/invites",
    Some(&owner_token),
    json!({ "email": "new@example.test", "role": "member" }),
  )
  .await;
  assert_eq!(status, 409, "{second}");
  assert_eq!(second["code"], "EMAIL_TAKEN");

  // Members cannot manage invites.
  let (status, body) = get(&client, &server, "/v1/team/invites", Some(&member_token)).await;
  assert_eq!(status, 403, "{body}");
  assert_eq!(body["code"], "TEAM_ACCESS_FORBIDDEN");
  let (status, body) = post(
    &client,
    &server,
    "/v1/team/invites",
    Some(&member_token),
    json!({ "email": "x@example.test", "role": "member" }),
  )
  .await;
  assert_eq!(status, 403, "{body}");

  // An expired invite is refused.
  let (status, expired) = post(
    &client,
    &server,
    "/v1/team/invites",
    Some(&owner_token),
    json!({ "email": "late@example.test", "role": "member" }),
  )
  .await;
  assert_eq!(status, 201, "{expired}");
  let expired_id = expired["invite"]["id"].as_str().unwrap();
  let ikey = format!("_team/teams/{team_id}/invites/{expired_id}.json");
  let mut record = raw_json(&name, &ikey).await;
  record["expiresAtMs"] = json!(donut_sync::time::now_ms() - 1000);
  write_raw_json(&name, &ikey, &record).await;
  let (status, body) = post(
    &client,
    &server,
    "/v1/auth/register",
    None,
    json!({
      "inviteToken": expired["token"],
      "email": "late@example.test",
      "password": "member-password-123",
    }),
  )
  .await;
  assert_eq!(status, 400, "{body}");
  assert_eq!(body["code"], "INVITE_INVALID");

  // A cancelled invite is refused.
  let (status, cancelled) = post(
    &client,
    &server,
    "/v1/team/invites",
    Some(&owner_token),
    json!({ "email": "cancel@example.test", "role": "launcher" }),
  )
  .await;
  assert_eq!(status, 201, "{cancelled}");
  let cancel_id = cancelled["invite"]["id"].as_str().unwrap();
  let (status, _) = call(
    &client,
    reqwest::Method::DELETE,
    &server,
    &format!("/v1/team/invites/{cancel_id}"),
    Some(&owner_token),
    None,
  )
  .await;
  assert_eq!(status, 204);
  let (status, body) = post(
    &client,
    &server,
    "/v1/auth/register",
    None,
    json!({
      "inviteToken": cancelled["token"],
      "email": "cancel@example.test",
      "password": "member-password-123",
    }),
  )
  .await;
  assert_eq!(status, 400, "{body}");
  assert_eq!(body["code"], "INVITE_INVALID");

  // Invalid invite fields are validation errors.
  for body in [
    json!({ "email": "not-an-email", "role": "member" }),
    json!({ "email": "a@example.test", "role": "owner" }),
    json!({ "email": "a@example.test", "role": "member", "expiresInDays": 0 }),
    json!({ "email": "a@example.test", "role": "member", "expiresInDays": 91 }),
    json!({ "email": "a@example.test", "role": "member", "expiresInDays": "7" }),
  ] {
    let (status, refused) = post(
      &client,
      &server,
      "/v1/team/invites",
      Some(&owner_token),
      body,
    )
    .await;
    assert_eq!(status, 400, "{refused}");
  }

  // An admin cannot invite another admin, but can invite a member.
  let (status, body) = call(
    &client,
    reqwest::Method::PATCH,
    &server,
    &format!("/v1/team/members/{member_id}/role"),
    Some(&owner_token),
    Some(json!({ "role": "admin" })),
  )
  .await;
  assert_eq!(status, 200, "{body}");
  let (status, admin_login) =
    login(&client, &server, "new@example.test", "member-password-123").await;
  assert_eq!(status, 200, "{admin_login}");
  let admin_token = admin_login["accessToken"].as_str().unwrap().to_string();
  let (status, refused) = post(
    &client,
    &server,
    "/v1/team/invites",
    Some(&admin_token),
    json!({ "email": "admin2@example.test", "role": "admin" }),
  )
  .await;
  assert_eq!(status, 403, "{refused}");
  assert_eq!(refused["code"], "TEAM_ACCESS_FORBIDDEN");
  let (status, allowed) = post(
    &client,
    &server,
    "/v1/team/invites",
    Some(&admin_token),
    json!({ "email": "admin2@example.test", "role": "member" }),
  )
  .await;
  assert_eq!(status, 201, "{allowed}");
}

#[tokio::test]
async fn roles_and_groups_guard_the_team_namespace() {
  let name = bucket("local-roles");
  let server = local_server(&name).await;
  let client = http();
  let owner = bootstrap(&client, &server, OWNER_EMAIL, OWNER_PASSWORD).await;
  let owner_token = owner["accessToken"].as_str().unwrap().to_string();
  let owner_id = owner["user"]["id"].as_str().unwrap().to_string();

  // The owner fills the shared namespace.
  for (key, metadata) in [
    ("profiles/p1/metadata.json", json!({ "group-id": "g1" })),
    ("profiles/p1/manifest.json", json!(null)),
    ("profiles/p2/metadata.json", json!({ "group-id": "g2" })),
    ("profiles/p2/manifest.json", json!(null)),
    ("groups/g2.json", json!(null)),
  ] {
    assert_eq!(
      put(&client, &server, &owner_token, key, metadata).await.0,
      200,
      "{key}"
    );
  }

  // A member limited to g1 sees only g1's profile and may only write in it.
  let member = invite_and_register(
    &client,
    &server,
    &owner_token,
    "limited@example.test",
    "member",
    json!(["g1"]),
  )
  .await;
  let member_id = member["user"]["id"].as_str().unwrap().to_string();
  let member_token = member["accessToken"].as_str().unwrap().to_string();
  let (status, list) = post(
    &client,
    &server,
    "/v1/objects/list",
    Some(&member_token),
    json!({ "prefix": "" }),
  )
  .await;
  assert_eq!(status, 200, "{list}");
  let keys: Vec<&str> = list["objects"]
    .as_array()
    .unwrap()
    .iter()
    .map(|o| o["key"].as_str().unwrap())
    .collect();
  assert!(keys.contains(&"profiles/p1/manifest.json"));
  assert!(!keys.iter().any(|key| key.starts_with("profiles/p2/")));
  assert!(!keys.contains(&"groups/g2.json"));
  let (status, body) = post(
    &client,
    &server,
    "/v1/objects/stat",
    Some(&member_token),
    json!({ "key": "profiles/p2/manifest.json" }),
  )
  .await;
  assert_eq!(status, 403, "{body}");
  assert_eq!(body["code"], "TEAM_GROUP_ACCESS_DENIED");
  assert_eq!(
    put(
      &client,
      &server,
      &member_token,
      "profiles/p3/metadata.json",
      json!({ "group-id": "g1" })
    )
    .await
    .0,
    200
  );
  let (status, body) = put(
    &client,
    &server,
    &member_token,
    "profiles/p4/metadata.json",
    json!({ "group-id": "g2" }),
  )
  .await;
  assert_eq!(status, 403, "{body}");
  assert_eq!(body["code"], "TEAM_GROUP_ACCESS_DENIED");

  // Team info and member listing by role.
  let (status, info) = get(&client, &server, "/v1/team/info", Some(&member_token)).await;
  assert_eq!(status, 200, "{info}");
  assert_eq!(info["role"], "member");
  assert_eq!(info["groupIds"], json!(["g1"]));
  assert_eq!(info["memberCount"], 2);
  assert_eq!(info["ownerId"], owner_id);
  let (status, body) = get(&client, &server, "/v1/team/members", Some(&member_token)).await;
  assert_eq!(status, 403, "{body}");
  assert_eq!(body["code"], "TEAM_ACCESS_FORBIDDEN");

  // The owner widens access; the member sees g2 immediately (cache busted).
  let (status, updated) = call(
    &client,
    reqwest::Method::PUT,
    &server,
    &format!("/v1/team/members/{member_id}/access"),
    Some(&owner_token),
    Some(json!({ "groups": ["g1", "g2", "g1"] })),
  )
  .await;
  assert_eq!(status, 200, "{updated}");
  assert_eq!(
    updated,
    json!({
      "userId": member_id,
      "email": "limited@example.test",
      "role": "member",
      "groupAccess": ["g1", "g2"],
    })
  );
  let (status, body) = put(
    &client,
    &server,
    &member_token,
    "profiles/p4/metadata.json",
    json!({ "group-id": "g2" }),
  )
  .await;
  assert_eq!(status, 200, "{body}");
  // Invalid group ids are refused.
  let (status, body) = call(
    &client,
    reqwest::Method::PUT,
    &server,
    &format!("/v1/team/members/{member_id}/access"),
    Some(&owner_token),
    Some(json!({ "groups": ["bad/id"] })),
  )
  .await;
  assert_eq!(status, 400, "{body}");
  assert_eq!(body["code"], "TEAM_ACCESS_INVALID");
  // The owner's own access cannot be changed.
  let (status, body) = call(
    &client,
    reqwest::Method::PUT,
    &server,
    &format!("/v1/team/members/{owner_id}/access"),
    Some(&owner_token),
    Some(json!({ "groups": null })),
  )
  .await;
  assert_eq!(status, 403, "{body}");
  assert_eq!(body["code"], "TEAM_ACCESS_FORBIDDEN");

  // Making the member a launcher bumps their token version: the old access
  // token is refused at once, and the refreshed token is read-only.
  let (status, changed) = call(
    &client,
    reqwest::Method::PATCH,
    &server,
    &format!("/v1/team/members/{member_id}/role"),
    Some(&owner_token),
    Some(json!({ "role": "launcher" })),
  )
  .await;
  assert_eq!(status, 200, "{changed}");
  assert_eq!(changed["role"], "launcher");
  let (status, _) = get(&client, &server, "/v1/auth/me", Some(&member_token)).await;
  assert_eq!(status, 401);
  let (status, relogin) = login(
    &client,
    &server,
    "limited@example.test",
    "member-password-123",
  )
  .await;
  assert_eq!(status, 200, "{relogin}");
  assert_eq!(relogin["team"]["role"], "launcher");
  let launcher_token = relogin["accessToken"].as_str().unwrap().to_string();
  assert_eq!(
    put(
      &client,
      &server,
      &launcher_token,
      "profiles/p1/files/Default/Cookies",
      json!(null)
    )
    .await
    .0,
    200
  );
  let (status, body) = put(
    &client,
    &server,
    &launcher_token,
    "profiles/p1/metadata.json",
    json!({ "group-id": "g1" }),
  )
  .await;
  assert_eq!(status, 403, "{body}");
  assert_eq!(body["code"], "TEAM_ROLE_READ_ONLY");

  // Every team write endpoint tells a launcher it is read-only.
  let (status, launcher_invite) = post(
    &client,
    &server,
    "/v1/team/invites",
    Some(&owner_token),
    json!({ "email": "launcher-cancel@example.test", "role": "member" }),
  )
  .await;
  assert_eq!(status, 201, "{launcher_invite}");
  let launcher_invite_id = launcher_invite["invite"]["id"]
    .as_str()
    .unwrap()
    .to_string();
  for (method, path, body) in [
    (
      reqwest::Method::PATCH,
      "/v1/team/info".to_string(),
      Some(json!({ "name": "Launcher" })),
    ),
    (
      reqwest::Method::PUT,
      format!("/v1/team/members/{member_id}/access"),
      Some(json!({ "groups": null })),
    ),
    (
      reqwest::Method::PATCH,
      format!("/v1/team/members/{member_id}/role"),
      Some(json!({ "role": "member" })),
    ),
    (
      reqwest::Method::DELETE,
      format!("/v1/team/members/{member_id}"),
      None,
    ),
    (
      reqwest::Method::POST,
      "/v1/team/invites".to_string(),
      Some(json!({ "email": "nope@example.test", "role": "member" })),
    ),
    (
      reqwest::Method::DELETE,
      format!("/v1/team/invites/{launcher_invite_id}"),
      None,
    ),
  ] {
    let (status, body) = call(&client, method, &server, &path, Some(&launcher_token), body).await;
    assert_eq!(status, 403, "{path}: {body}");
    assert_eq!(body["code"], "TEAM_ROLE_READ_ONLY", "{path}");
  }
  // Reading the member list is still forbidden, not read-only.
  let (status, body) = get(&client, &server, "/v1/team/members", Some(&launcher_token)).await;
  assert_eq!(status, 403, "{body}");
  assert_eq!(body["code"], "TEAM_ACCESS_FORBIDDEN");
  // An unknown target is TEAM_MEMBER_NOT_FOUND.
  let (status, body) = call(
    &client,
    reqwest::Method::PUT,
    &server,
    "/v1/team/members/no-such-member/access",
    Some(&owner_token),
    Some(json!({ "groups": null })),
  )
  .await;
  assert_eq!(status, 404, "{body}");
  assert_eq!(body["code"], "TEAM_MEMBER_NOT_FOUND");

  // An admin manages members and launchers only, never the owner or admins.
  let admin = invite_and_register(
    &client,
    &server,
    &owner_token,
    "admin@example.test",
    "admin",
    Value::Null,
  )
  .await;
  let admin_token = admin["accessToken"].as_str().unwrap().to_string();
  let admin_id = admin["user"]["id"].as_str().unwrap().to_string();
  let (status, members) = get(&client, &server, "/v1/team/members", Some(&admin_token)).await;
  assert_eq!(status, 200, "{members}");
  assert_eq!(members.as_array().unwrap().len(), 3);
  for (method, path, body) in [
    (
      reqwest::Method::PUT,
      format!("/v1/team/members/{owner_id}/access"),
      Some(json!({ "groups": null })),
    ),
    (
      reqwest::Method::PATCH,
      format!("/v1/team/members/{owner_id}/role"),
      Some(json!({ "role": "member" })),
    ),
    (
      reqwest::Method::DELETE,
      format!("/v1/team/members/{owner_id}"),
      None,
    ),
    (
      reqwest::Method::PATCH,
      format!("/v1/team/members/{admin_id}/role"),
      Some(json!({ "role": "member" })),
    ),
    (
      reqwest::Method::DELETE,
      format!("/v1/team/members/{admin_id}"),
      None,
    ),
  ] {
    let (status, body) = call(&client, method, &server, &path, Some(&admin_token), body).await;
    assert_eq!(status, 403, "{path}: {body}");
    assert_eq!(body["code"], "TEAM_ACCESS_FORBIDDEN", "{path}");
  }
  // Admin changes access and role of a member/launcher.
  let (status, body) = call(
    &client,
    reqwest::Method::PUT,
    &server,
    &format!("/v1/team/members/{member_id}/access"),
    Some(&admin_token),
    Some(json!({ "groups": ["g1"] })),
  )
  .await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(body["groupAccess"], json!(["g1"]));
  let (status, body) = call(
    &client,
    reqwest::Method::PATCH,
    &server,
    &format!("/v1/team/members/{member_id}/role"),
    Some(&admin_token),
    Some(json!({ "role": "member" })),
  )
  .await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(body["role"], "member");
  let (status, body) = call(
    &client,
    reqwest::Method::PATCH,
    &server,
    &format!("/v1/team/members/{member_id}/role"),
    Some(&admin_token),
    Some(json!({ "role": "admin" })),
  )
  .await;
  assert_eq!(status, 403, "{body}");

  // Team rename: owner only.
  let (status, body) = call(
    &client,
    reqwest::Method::PATCH,
    &server,
    "/v1/team/info",
    Some(&admin_token),
    Some(json!({ "name": "Nope" })),
  )
  .await;
  assert_eq!(status, 403, "{body}");
  let (status, renamed) = call(
    &client,
    reqwest::Method::PATCH,
    &server,
    "/v1/team/info",
    Some(&owner_token),
    Some(json!({ "name": "Renamed Team" })),
  )
  .await;
  assert_eq!(status, 200, "{renamed}");
  assert_eq!(renamed["name"], "Renamed Team");
  let (status, info) = get(&client, &server, "/v1/team/info", Some(&admin_token)).await;
  assert_eq!(status, 200, "{info}\n{}", server.logs());
  assert_eq!(info["name"], "Renamed Team");

  // Removing a member deletes the membership and revokes them.
  let (status, body) = call(
    &client,
    reqwest::Method::DELETE,
    &server,
    &format!("/v1/team/members/{member_id}"),
    Some(&owner_token),
    None,
  )
  .await;
  assert_eq!(status, 204, "{body}");
  let (status, _) = get(
    &client,
    &server,
    "/v1/auth/me",
    Some(relogin["accessToken"].as_str().unwrap()),
  )
  .await;
  assert_eq!(status, 401);
  let (status, members) = get(&client, &server, "/v1/team/members", Some(&owner_token)).await;
  assert_eq!(status, 200);
  assert_eq!(members.as_array().unwrap().len(), 2);

  // The removed address can be invited again and signs up as a fresh account.
  let rejoined = invite_and_register(
    &client,
    &server,
    &owner_token,
    "limited@example.test",
    "member",
    Value::Null,
  )
  .await;
  assert_eq!(rejoined["team"]["role"], "member");
  assert_ne!(rejoined["user"]["id"], member_id);

  let (status, body) = call(
    &client,
    reqwest::Method::DELETE,
    &server,
    &format!("/v1/team/members/{owner_id}"),
    Some(&owner_token),
    None,
  )
  .await;
  assert_eq!(status, 403, "{body}");
}

#[tokio::test]
async fn locks_and_subscriptions_accept_local_tokens() {
  let name = bucket("local-locks");
  let server = local_server(&name).await;
  let client = http();
  let owner = bootstrap(&client, &server, OWNER_EMAIL, OWNER_PASSWORD).await;
  let owner_token = owner["accessToken"].as_str().unwrap().to_string();
  let member = invite_and_register(
    &client,
    &server,
    &owner_token,
    "member@example.test",
    "member",
    Value::Null,
  )
  .await;
  let member_token = member["accessToken"].as_str().unwrap().to_string();

  let acquire = |device: &str| {
    json!({
      "profileRoot": "profiles/p1/",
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
    acquire("dev-a"),
  )
  .await;
  assert_eq!(status, 200, "{lease}");
  let (status, refused) = post(
    &client,
    &server,
    "/v1/locks/acquire",
    Some(&member_token),
    acquire("dev-b"),
  )
  .await;
  assert_eq!(status, 409, "{refused}");
  assert_eq!(refused["code"], "PROFILE_LEASE_HELD");
  assert_eq!(refused["holder"]["deviceName"], "dev-a");
  let (status, body) = post(
    &client,
    &server,
    "/v1/locks/release",
    Some(&owner_token),
    json!({ "profileRoot": "profiles/p1/", "token": lease["token"] }),
  )
  .await;
  assert_eq!((status, body), (200, json!({ "released": true })));
  let (status, member_lease) = post(
    &client,
    &server,
    "/v1/locks/acquire",
    Some(&member_token),
    acquire("dev-b"),
  )
  .await;
  assert_eq!(status, 200, "{member_lease}");

  // The change stream works on a local token in the shared namespace and
  // never leaks the team's own records.
  assert_eq!(
    put(
      &client,
      &server,
      &owner_token,
      "profiles/a/metadata.json",
      json!(null)
    )
    .await
    .0,
    200
  );
  let mut response = client
    .get(format!("{}/v1/objects/subscribe", server.url))
    .bearer_auth(&member_token)
    .send()
    .await
    .unwrap();
  assert_eq!(response.status(), 200);
  assert_eq!(response.headers()["content-type"], "text/event-stream");
  assert_eq!(response.headers()["x-accel-buffering"], "no");
  let mut text = String::new();
  let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
  while !text.contains("profiles/a/metadata.json") {
    let chunk = tokio::time::timeout_at(deadline, response.chunk())
      .await
      .expect("event did not arrive")
      .unwrap()
      .unwrap();
    text.push_str(&String::from_utf8_lossy(&chunk));
  }
  assert!(text.contains("\"type\":\"change\""), "{text}");
  assert!(!text.contains("_team"), "{text}");

  // A subscription without a token is refused.
  let response = client
    .get(format!("{}/v1/objects/subscribe", server.url))
    .send()
    .await
    .unwrap();
  assert_eq!(response.status(), 401);
}

#[tokio::test]
async fn sealed_team_records_are_encrypted_and_verify_at_rest_passes() {
  let name = bucket("local-sealed");
  let server = local_server_with(&name, &[("SYNC_AT_REST_KEY", Some(AT_REST_KEY))]).await;
  let client = http();
  let owner = bootstrap(&client, &server, OWNER_EMAIL, OWNER_PASSWORD).await;
  let owner_token = owner["accessToken"].as_str().unwrap().to_string();
  let _ = invite_and_register(
    &client,
    &server,
    &owner_token,
    "member@example.test",
    "member",
    Value::Null,
  )
  .await;

  let raw = raw_store(&name);
  let listed = raw
    .list_objects_v2(&donut_sync::store::ListInput::default())
    .await
    .unwrap();
  let team_keys: Vec<String> = listed
    .contents
    .iter()
    .filter(|o| o.key.starts_with("_team/"))
    .map(|o| o.key.clone())
    .collect();
  assert!(team_keys.iter().any(|k| k.starts_with("_team/users/")));
  assert!(team_keys.iter().any(|k| k == "_team/team.json"));
  for key in &team_keys {
    let head = raw.head_object(key).await.unwrap();
    assert_eq!(
      head.metadata_value("donut-at-rest"),
      Some("1:k1"),
      "{key} is not marked sealed"
    );
    let object = raw.get_object(key).await.unwrap();
    let body = collect(object.body).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(!text.contains(OWNER_EMAIL), "{key} leaks the email");
    assert!(!text.contains("passwordHash"), "{key} leaks the record");
    assert!(!text.contains("tokenHash"), "{key} leaks the record");
  }

  // The server still signs in against its sealed records.
  let (status, body) = login(&client, &server, OWNER_EMAIL, OWNER_PASSWORD).await;
  assert_eq!(status, 200, "{body}");

  let storage = storage_env(&name);
  let mut env: Vec<(&str, &str)> = storage
    .iter()
    .map(|(key, value)| (*key, value.as_str()))
    .collect();
  env.push(("SYNC_AT_REST_KEY", AT_REST_KEY));
  let (code, out) = run_command(&["verify-at-rest", "--sample", "5"], &env);
  assert_eq!(code, 0, "{out}");
  assert!(out.contains("plaintext=0"), "{out}");
  assert!(out.contains("complete=true"), "{out}");
}

#[tokio::test]
async fn local_mode_keeps_official_api_off_and_refuses_mixed_env() {
  let path = PRIVATE_KEY_PATH;
  let local_env = [
    ("SYNC_AUTH_MODE", "local"),
    ("SYNC_PUBLIC_URL", ISSUER),
    ("SYNC_JWT_PRIVATE_KEY_PATH", path),
  ];
  let run = |extra: &[(&str, &str)]| -> (i32, String) {
    let mut env = local_env.to_vec();
    env.extend_from_slice(extra);
    run_to_exit(&env)
  };

  for (name, value) in [
    ("SYNC_TOKEN", "test-sync-token-0123456789abcdef"),
    (
      "SYNC_JWT_PUBLIC_KEY",
      "-----BEGIN PUBLIC KEY-----\nnot-a-key\n-----END PUBLIC KEY-----",
    ),
    ("BACKEND_INTERNAL_URL", "http://127.0.0.1:1"),
    ("BACKEND_INTERNAL_KEY", "backend-key"),
    ("DONUT_API_URL", "https://api.donutbrowser.com"),
  ] {
    let (code, out) = run(&[(name, value)]);
    assert_eq!(code, 1, "{name}: {out}");
    assert!(
      out.contains(&format!("cannot be combined with {name}")),
      "{name}: {out}"
    );
  }
  let (code, out) = run(&[("SYNC_AUTH_MODE", "remote")]);
  assert_eq!(code, 1, "{out}");
  assert!(out.contains("SYNC_AUTH_MODE must be"), "{out}");
  let (code, out) = run(&[("SYNC_PUBLIC_URL", "")]);
  assert_eq!(code, 1, "{out}");
  assert!(out.contains("requires SYNC_PUBLIC_URL"), "{out}");
  let (code, out) = run(&[("SYNC_JWT_PRIVATE_KEY_PATH", "")]);
  assert_eq!(code, 1, "{out}");
  assert!(
    out.contains("requires SYNC_JWT_PRIVATE_KEY or SYNC_JWT_PRIVATE_KEY_PATH"),
    "{out}"
  );
  // A valid local configuration still needs storage to start.
  let (code, out) = run(&[("S3_ENDPOINT", "http://127.0.0.1:8987")]);
  assert_eq!(code, 1, "{out}");
  assert!(
    out.contains("Required environment variable S3_BUCKET is not set"),
    "{out}"
  );

  // A local server runs without any Donut API setting and never calls one.
  let server = local_server(&bucket("local-zero")).await;
  let client = http();
  let owner = bootstrap(&client, &server, OWNER_EMAIL, OWNER_PASSWORD).await;
  let token = owner["accessToken"].as_str().unwrap().to_string();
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
  assert_eq!(
    get(&client, &server, "/v1/auth/me", Some(&token)).await.0,
    200
  );
  let logs = server.logs();
  assert!(!logs.contains("api.donutbrowser.com"), "{logs}");
  assert!(!logs.contains("Donut account sign-in enabled"), "{logs}");

  // The routes do not exist in the old modes.
  let old = Server::start(&bucket("old-mode"), &[]).await;
  let (status, body) = post(
    &client,
    &old,
    "/v1/auth/login",
    None,
    json!({ "email": OWNER_EMAIL, "password": OWNER_PASSWORD }),
  )
  .await;
  assert_eq!(status, 404, "{body}");
  // Preflight in local mode allows PATCH; old modes keep their methods.
  let preflight = client
    .request(
      reqwest::Method::OPTIONS,
      format!("{}/v1/team/members/x/role", server.url),
    )
    .send()
    .await
    .unwrap();
  assert_eq!(preflight.status(), 204);
  assert!(
    preflight.headers()["access-control-allow-methods"]
      .to_str()
      .unwrap()
      .contains("PATCH")
  );
}

#[tokio::test]
async fn create_owner_cli_creates_the_first_owner() {
  let name = bucket("local-cli");
  let storage = storage_env(&name);
  let mut env: Vec<(&str, &str)> = storage
    .iter()
    .map(|(key, value)| (*key, value.as_str()))
    .collect();
  env.push(("SYNC_AUTH_MODE", "local"));
  env.push(("SYNC_PUBLIC_URL", ISSUER));
  env.push(("SYNC_JWT_PRIVATE_KEY_PATH", PRIVATE_KEY_PATH));
  env.push(("SYNC_OWNER_PASSWORD", "cli-owner-password-123"));
  let (code, out) = run_command(
    &[
      "create-owner",
      "--email",
      "cli@example.test",
      "--name",
      "CLI Owner",
      "--team-name",
      "CLI Team",
    ],
    &env,
  );
  assert_eq!(code, 0, "{out}");
  assert!(out.contains("Created owner cli@example.test"), "{out}");

  // The server accepts what the CLI wrote.
  let server = local_server(&name).await;
  let client = http();
  let (status, body) = login(
    &client,
    &server,
    "cli@example.test",
    "cli-owner-password-123",
  )
  .await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(body["team"]["role"], "owner");
  assert_eq!(body["team"]["name"], "CLI Team");
  assert_eq!(body["user"]["name"], "CLI Owner");

  // Running it again cannot create a second owner.
  let (code, out) = run_command(&["create-owner", "--email", "cli2@example.test"], &env);
  assert_eq!(code, 1, "{out}");
  assert!(out.contains("ALREADY_BOOTSTRAPPED"), "{out}");
}
