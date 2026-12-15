//! The routes of the local identity mode: `/v1/auth/*` and `/v1/team/*`.
//! In any other mode they do not exist (the caller answers 404), so the
//! original three modes keep behaving exactly as before.

use hyper::http::request::Parts;
use hyper::{Method, Response, header};
use serde_json::Value;

use crate::auth::AuthError;
use crate::error::ApiError;
use crate::http::{AppState, PeerAddr, ResBody, error_response, full, json_response, no_content};
use crate::jsval::Body;
use crate::local_auth::LocalAuth;
use crate::local_team::code_error;
use crate::transfer::header_text;

pub async fn dispatch(
  state: &AppState,
  method: &Method,
  path: &str,
  parts: &Parts,
  body: &Body,
) -> Option<Response<ResBody>> {
  let local = state.local.as_ref()?;
  let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
  let response = match (method, segments.as_slice()) {
    (&Method::GET, ["v1", "auth", "jwks"]) => json_response(200, local.jwks()),
    (&Method::POST, ["v1", "auth", "bootstrap"]) => ok(201, bootstrap(local, parts, body).await),
    (&Method::POST, ["v1", "auth", "register"]) => ok(201, register(local, body).await),
    (&Method::POST, ["v1", "auth", "login"]) => ok(200, login(local, parts, body).await),
    (&Method::POST, ["v1", "auth", "refresh"]) => ok(200, refresh(local, body).await),
    (&Method::GET, ["v1", "auth", "me"]) => ok(200, me(local, parts).await),
    (&Method::POST, ["v1", "auth", "logout"]) => empty(logout(local, parts).await),
    (&Method::POST, ["v1", "auth", "password"]) => empty(change_password(local, parts, body).await),
    (&Method::GET, ["v1", "team", "info"]) => ok(200, team_info(local, parts).await),
    (&Method::PATCH, ["v1", "team", "info"]) => ok(200, rename_team(local, parts, body).await),
    (&Method::GET, ["v1", "team", "members"]) => ok(200, list_members(local, parts).await),
    (&Method::PUT, ["v1", "team", "members", id, "access"]) => {
      let id = decode_segment(id)?;
      ok(200, set_member_access(local, parts, &id, body).await)
    }
    (&Method::PATCH, ["v1", "team", "members", id, "role"]) => {
      let id = decode_segment(id)?;
      ok(200, set_member_role(local, parts, &id, body).await)
    }
    (&Method::DELETE, ["v1", "team", "members", id]) => {
      let id = decode_segment(id)?;
      empty(remove_member(local, parts, &id).await)
    }
    (&Method::GET, ["v1", "team", "invites"]) => ok(200, list_invites(local, parts).await),
    (&Method::POST, ["v1", "team", "invites"]) => ok(201, create_invite(local, parts, body).await),
    (&Method::DELETE, ["v1", "team", "invites", id]) => {
      let id = decode_segment(id)?;
      empty(cancel_invite(local, parts, &id).await)
    }
    (&Method::GET, ["v1", "team", "activity"]) => ok(200, activity_page(local, parts).await),
    (&Method::POST, ["v1", "team", "activity"]) => {
      ok(200, activity_report(local, parts, body).await)
    }
    (&Method::GET, ["v1", "team", "activity.csv"]) => match activity_csv(local, parts).await {
      Ok(csv) => csv_response(csv),
      Err(error) => error_response(error),
    },
    (&Method::GET, ["v1", "locks"]) => ok(200, active_locks(local, parts).await),
    _ => return None,
  };
  Some(response)
}

fn ok(status: u16, result: Result<Value, ApiError>) -> Response<ResBody> {
  match result {
    Ok(value) => json_response(status, &value),
    Err(error) => error_response(error),
  }
}

fn empty(result: Result<(), ApiError>) -> Response<ResBody> {
  match result {
    Ok(()) => no_content(),
    Err(error) => error_response(error),
  }
}

/// Percent-decodes one path segment (a malformed escape is not a route).
fn decode_segment(segment: &str) -> Option<String> {
  let bytes = segment.as_bytes();
  let mut out = Vec::with_capacity(bytes.len());
  let mut index = 0;
  while index < bytes.len() {
    if bytes[index] == b'%' {
      let hex = |byte: u8| -> Option<u8> {
        match byte {
          b'0'..=b'9' => Some(byte - b'0'),
          b'a'..=b'f' => Some(byte - b'a' + 10),
          b'A'..=b'F' => Some(byte - b'A' + 10),
          _ => None,
        }
      };
      let high = hex(*bytes.get(index + 1)?)?;
      let low = hex(*bytes.get(index + 2)?)?;
      out.push((high << 4) | low);
      index += 3;
    } else {
      out.push(bytes[index]);
      index += 1;
    }
  }
  String::from_utf8(out).ok()
}

/// Whether the request reached this server over loopback directly. A request
/// a proxy forwarded is never loopback: it came from wherever the proxy is.
fn is_loopback(parts: &Parts) -> bool {
  let proxied = [
    "x-forwarded-for",
    "x-real-ip",
    "forwarded",
    "cf-connecting-ip",
  ]
  .iter()
  .any(|name| parts.headers.contains_key(*name));
  if proxied {
    return false;
  }
  matches!(
    parts.extensions.get::<PeerAddr>(),
    Some(PeerAddr(addr)) if is_loopback_ip(addr.ip())
  )
}

fn is_loopback_ip(ip: std::net::IpAddr) -> bool {
  match ip {
    std::net::IpAddr::V4(ip) => ip.is_loopback(),
    std::net::IpAddr::V6(ip) => {
      ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|ip| ip.is_loopback())
    }
  }
}

/// The address a login attempt is counted against: the proxy's word when
/// there is one, else the peer.
fn client_ip(parts: &Parts) -> String {
  let first = |name: &str| {
    header_text(parts, name)
      .and_then(|value| value.split(',').next().map(|s| s.trim().to_string()))
      .filter(|ip| !ip.is_empty())
  };
  first("x-forwarded-for")
    .or_else(|| first("x-real-ip"))
    .or_else(|| {
      parts
        .extensions
        .get::<PeerAddr>()
        .map(|PeerAddr(addr)| addr.ip().to_string())
    })
    .unwrap_or_else(|| "local".to_string())
}

async fn caller_of(
  local: &LocalAuth,
  parts: &Parts,
) -> Result<crate::local_auth::LocalCaller, ApiError> {
  let authorization = header_text(parts, header::AUTHORIZATION);
  local
    .authenticate_token(authorization.as_deref())
    .await
    .map_err(|error| match error {
      AuthError::Unauthorized(message) => {
        if authorization.is_none() {
          code_error(401, "AUTH_REQUIRED", message)
        } else {
          code_error(401, "AUTH_INVALID_TOKEN", message)
        }
      }
      AuthError::Unavailable(message) => code_error(503, "SERVICE_UNAVAILABLE", message),
    })
}

async fn bootstrap(local: &LocalAuth, parts: &Parts, body: &Body) -> Result<Value, ApiError> {
  local
    .bootstrap(crate::local_auth::BootstrapInput {
      email: body.optional_field("email").as_str().unwrap_or(""),
      password: body.optional_field("password").as_str().unwrap_or(""),
      name: body.optional_field("name").as_str(),
      team_name: body.optional_field("teamName").as_str(),
      setup_token: body.optional_field("setupToken").as_str(),
      loopback: is_loopback(parts),
      device_name: body.optional_field("deviceName").as_str(),
    })
    .await
}

async fn register(local: &LocalAuth, body: &Body) -> Result<Value, ApiError> {
  let invite_token = body.optional_field("inviteToken").as_str().unwrap_or("");
  let email = body.optional_field("email").as_str().unwrap_or("");
  let password = body.optional_field("password").as_str().unwrap_or("");
  let name = body.optional_field("name").as_str();
  let device_name = body.optional_field("deviceName").as_str();
  local
    .register(invite_token, email, password, name, device_name)
    .await
}

async fn login(local: &LocalAuth, parts: &Parts, body: &Body) -> Result<Value, ApiError> {
  let email = body.optional_field("email").as_str().unwrap_or("");
  let password = body.optional_field("password").as_str().unwrap_or("");
  let device_name = body.optional_field("deviceName").as_str();
  local
    .login(email, password, device_name, &client_ip(parts))
    .await
}

async fn refresh(local: &LocalAuth, body: &Body) -> Result<Value, ApiError> {
  let token = body.optional_field("refreshToken").as_str().unwrap_or("");
  local.refresh(token).await
}

async fn me(local: &LocalAuth, parts: &Parts) -> Result<Value, ApiError> {
  let caller = caller_of(local, parts).await?;
  local.me(&caller).await
}

async fn logout(local: &LocalAuth, parts: &Parts) -> Result<(), ApiError> {
  let caller = caller_of(local, parts).await?;
  local.logout(&caller).await
}

async fn change_password(local: &LocalAuth, parts: &Parts, body: &Body) -> Result<(), ApiError> {
  let caller = caller_of(local, parts).await?;
  let current = body
    .optional_field("currentPassword")
    .as_str()
    .unwrap_or("");
  let new = body.optional_field("newPassword").as_str().unwrap_or("");
  local.change_password(&caller, current, new).await
}

async fn team_info(local: &LocalAuth, parts: &Parts) -> Result<Value, ApiError> {
  let caller = caller_of(local, parts).await?;
  local.team_info(&caller).await
}

async fn rename_team(local: &LocalAuth, parts: &Parts, body: &Body) -> Result<Value, ApiError> {
  let caller = caller_of(local, parts).await?;
  let name = body.optional_field("name").as_str();
  local.rename_team(&caller, name).await
}

async fn list_members(local: &LocalAuth, parts: &Parts) -> Result<Value, ApiError> {
  let caller = caller_of(local, parts).await?;
  local.list_members(&caller).await
}

async fn set_member_access(
  local: &LocalAuth,
  parts: &Parts,
  user_id: &str,
  body: &Body,
) -> Result<Value, ApiError> {
  let caller = caller_of(local, parts).await?;
  let groups = groups_field(body)?;
  local.set_member_access(&caller, user_id, groups).await
}

async fn set_member_role(
  local: &LocalAuth,
  parts: &Parts,
  user_id: &str,
  body: &Body,
) -> Result<Value, ApiError> {
  let caller = caller_of(local, parts).await?;
  let role = body.optional_field("role").as_str().unwrap_or("");
  local.set_member_role(&caller, user_id, role).await
}

async fn remove_member(local: &LocalAuth, parts: &Parts, user_id: &str) -> Result<(), ApiError> {
  let caller = caller_of(local, parts).await?;
  local.remove_member(&caller, user_id).await
}

async fn list_invites(local: &LocalAuth, parts: &Parts) -> Result<Value, ApiError> {
  let caller = caller_of(local, parts).await?;
  local.list_invites(&caller).await
}

async fn create_invite(local: &LocalAuth, parts: &Parts, body: &Body) -> Result<Value, ApiError> {
  let caller = caller_of(local, parts).await?;
  let email = body.optional_field("email").as_str().unwrap_or("");
  let role = body.optional_field("role").as_str().unwrap_or("");
  let groups = groups_field(body)?;
  let days = expires_in_days(body)?;
  local
    .create_invite(&caller, email, role, groups, days)
    .await
}

async fn cancel_invite(local: &LocalAuth, parts: &Parts, invite_id: &str) -> Result<(), ApiError> {
  let caller = caller_of(local, parts).await?;
  local.cancel_invite(&caller, invite_id).await
}

async fn activity_page(local: &LocalAuth, parts: &Parts) -> Result<Value, ApiError> {
  let caller = caller_of(local, parts).await?;
  local
    .activity_page(&caller, parts.uri.query().unwrap_or(""))
    .await
}

async fn activity_report(local: &LocalAuth, parts: &Parts, body: &Body) -> Result<Value, ApiError> {
  let caller = caller_of(local, parts).await?;
  let events = body.optional_field("events");
  local.activity_report(&caller, events).await
}

async fn activity_csv(local: &LocalAuth, parts: &Parts) -> Result<String, ApiError> {
  let caller = caller_of(local, parts).await?;
  local
    .activity_csv(&caller, parts.uri.query().unwrap_or(""))
    .await
}

fn csv_response(text: String) -> Response<ResBody> {
  Response::builder()
    .status(200)
    .header(header::CONTENT_TYPE, "text/csv; charset=utf-8")
    .header(header::CONTENT_LENGTH, text.len())
    .body(full(text.into_bytes()))
    .expect("static response parts are valid")
}

async fn active_locks(local: &LocalAuth, parts: &Parts) -> Result<Value, ApiError> {
  let caller = caller_of(local, parts).await?;
  local.active_locks(&caller).await
}

/// `groupIds` (invites) or `groups` (member access): null/absent is every
/// group; anything else must be a list of strings.
fn groups_field_for(body: &Body, names: &[&str]) -> Result<Option<Vec<String>>, ApiError> {
  let mut chosen = body.optional_field(names[0]);
  for name in &names[1..] {
    if chosen.is_undefined() {
      chosen = body.optional_field(name);
    }
  }
  if chosen.is_nullish() {
    return Ok(None);
  }
  let invalid = || {
    code_error(
      400,
      "TEAM_ACCESS_INVALID",
      "group access must be a list of valid group ids",
    )
  };
  let Some(items) = chosen.as_array() else {
    return Err(invalid());
  };
  let mut groups = Vec::with_capacity(items.len());
  for item in items {
    match item.as_str() {
      Some(group) => groups.push(group.to_string()),
      None => return Err(invalid()),
    }
  }
  Ok(Some(groups))
}

fn groups_field(body: &Body) -> Result<Option<Vec<String>>, ApiError> {
  // Invitations name the field `groupIds`; member access names it `groups`
  // (some clients send `groupAccess`, the member shape's name).
  // Try whichever the body carries.
  groups_field_for(body, &["groupIds", "groups", "groupAccess"])
}

fn expires_in_days(body: &Body) -> Result<Option<f64>, ApiError> {
  let field = body.optional_field("expiresInDays");
  if field.is_nullish() {
    return Ok(None);
  }
  match field.as_number() {
    Some(days) => Ok(Some(days)),
    None => Err(code_error(
      400,
      "VALIDATION_ERROR",
      "expiresInDays must be a whole number from 1 to 90",
    )),
  }
}
