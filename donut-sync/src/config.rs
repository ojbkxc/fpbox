//! Environment variables. An empty value counts as unset, as it did before.

#[derive(Clone, Debug, Default)]
pub struct Config {
  pub sync_token: Option<String>,
  pub sync_public_url: Option<String>,
  pub jwt_public_key: Option<String>,
  pub donut_api_url: Option<String>,
  pub backend_internal_url: Option<String>,
  pub backend_internal_key: Option<String>,
  pub internal_key: Option<String>,
  pub s3_endpoint: Option<String>,
  pub s3_region: Option<String>,
  pub s3_access_key_id: Option<String>,
  pub s3_secret_access_key: Option<String>,
  pub s3_bucket: Option<String>,
  pub s3_force_path_style: Option<String>,
  pub s3_public_endpoint: Option<String>,
  pub port: Option<String>,
  pub at_rest_key: Option<String>,
  /// `local` turns on the server's own identity and team (W6). Unset keeps
  /// the original modes exactly as they were.
  pub sync_auth_mode: Option<String>,
  /// PKCS#8 RSA key the local mode signs access tokens with (inline PEM with
  /// `\n`, or a file path). Previous keys stay in the JWKS only.
  pub sync_jwt_private_key: Option<String>,
  pub sync_jwt_private_key_path: Option<String>,
  pub sync_jwt_previous_keys: Option<String>,
  /// Guards the first-owner bootstrap on a non-loopback address.
  pub sync_bootstrap_token: Option<String>,
  pub sync_access_ttl_secs: Option<String>,
  pub sync_refresh_ttl_days: Option<String>,
  pub sync_auth_cache_secs: Option<String>,
  /// Positive days to keep team activity; unset or 0 leaves pruning manual.
  pub sync_activity_retention_days: Option<String>,
}

fn env(name: &str) -> Option<String> {
  std::env::var(name).ok().filter(|value| !value.is_empty())
}

impl Config {
  pub fn from_env() -> Self {
    Self {
      sync_token: env("SYNC_TOKEN"),
      sync_public_url: env("SYNC_PUBLIC_URL"),
      jwt_public_key: env("SYNC_JWT_PUBLIC_KEY"),
      donut_api_url: env("DONUT_API_URL"),
      backend_internal_url: env("BACKEND_INTERNAL_URL"),
      backend_internal_key: env("BACKEND_INTERNAL_KEY"),
      internal_key: env("INTERNAL_KEY"),
      s3_endpoint: env("S3_ENDPOINT"),
      s3_region: env("S3_REGION"),
      s3_access_key_id: env("S3_ACCESS_KEY_ID"),
      s3_secret_access_key: env("S3_SECRET_ACCESS_KEY"),
      s3_bucket: env("S3_BUCKET"),
      s3_force_path_style: env("S3_FORCE_PATH_STYLE"),
      s3_public_endpoint: env("S3_PUBLIC_ENDPOINT"),
      port: env("PORT"),
      at_rest_key: env("SYNC_AT_REST_KEY"),
      sync_auth_mode: env("SYNC_AUTH_MODE"),
      sync_jwt_private_key: env("SYNC_JWT_PRIVATE_KEY"),
      sync_jwt_private_key_path: env("SYNC_JWT_PRIVATE_KEY_PATH"),
      sync_jwt_previous_keys: env("SYNC_JWT_PREVIOUS_KEYS"),
      sync_bootstrap_token: env("SYNC_BOOTSTRAP_TOKEN"),
      sync_access_ttl_secs: env("SYNC_ACCESS_TTL_SECS"),
      sync_refresh_ttl_days: env("SYNC_REFRESH_TTL_DAYS"),
      sync_auth_cache_secs: env("SYNC_AUTH_CACHE_SECS"),
      sync_activity_retention_days: env("SYNC_ACTIVITY_RETENTION_DAYS"),
    }
  }

  /// Whether this server runs its own identity and team (`SYNC_AUTH_MODE=local`).
  pub fn local_identity(&self) -> bool {
    self.sync_auth_mode.as_deref() == Some("local")
  }

  /// Both backend settings, or neither.
  pub fn backend(&self) -> Option<(String, String)> {
    Some((
      self.backend_internal_url.clone()?,
      self.backend_internal_key.clone()?,
    ))
  }
}
