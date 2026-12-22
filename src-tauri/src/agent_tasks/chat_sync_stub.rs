//! Community stub for the official-cloud agent chat sync.
//!
//! fpbox builds with the `official-cloud` feature off: chats stay on this
//! machine and no chat key or sealed chat ever reaches Donut cloud. The
//! commands keep their shape: a selected local agent answers "nothing is
//! locked, nothing is elsewhere", and everything else answers
//! `OFFICIAL_CLOUD_DISABLED`.

use super::chat::Chat;
use serde::Serialize;

/// Called once at startup. There is no cloud sync loop to start.
pub(super) fn start(_app: &tauri::AppHandle) {}

/// A chat changed on this device.
pub(super) fn changed() {}

/// A chat was deleted on this device.
pub(super) fn deleted(_chat_id: &str) {}

/// Whether this device runs the chat's current turn. Without another device
/// to hand a turn to, every active turn runs here.
pub(super) fn runs_here(chat: &Chat) -> bool {
  chat
    .turns
    .last()
    .is_some_and(|turn| turn.task.status.is_active())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSyncView {
  locked: bool,
}

fn disabled() -> String {
  crate::backend_error(crate::OFFICIAL_CLOUD_DISABLED)
}

#[tauri::command]
pub async fn get_agent_chat_sync() -> Result<ChatSyncView, String> {
  super::ensure_entitled().await?;
  if crate::local_agent::selected().await {
    return Ok(ChatSyncView { locked: false });
  }
  Err(disabled())
}

/// The chat panel opened or closed. There is no cloud to poll.
#[tauri::command]
pub async fn watch_agent_chats(_open: bool) -> Result<(), String> {
  super::ensure_entitled().await?;
  if crate::local_agent::selected().await {
    return Ok(());
  }
  Err(disabled())
}

/// Erase the synced chats of every device and the account's chat key. No
/// chat was ever uploaded, so only the local agent path answers Ok.
#[tauri::command]
pub async fn erase_synced_agent_chats() -> Result<(), String> {
  super::ensure_entitled().await?;
  if crate::local_agent::selected().await {
    return Ok(());
  }
  Err(disabled())
}
