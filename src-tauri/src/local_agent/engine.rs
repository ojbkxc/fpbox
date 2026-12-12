//! The local stand-in for Wayfern's agent engine.
//!
//! The official agent runs its model loop inside the browser engine and Donut
//! drives it over CDP (`agent_tasks::engine`). A community install has no
//! engine, so this module answers the same `Wayfern.agent*` methods over the
//! same channel: `agent_tasks::attach` builds the link here instead of
//! connecting a socket, and every driver above it — chats, batches, events —
//! is unchanged.
//!
//! One pump per profile owns its tasks: at most one runs at a time, finished
//! conversations are kept so a chat's follow-up continues where it was, and
//! pause, resume, stop and steer are forwarded to the runner.

use crate::agent_tasks::engine::{EngineError, EngineLink, Request};
use crate::local_agent::runner::{self, Control};
use serde_json::{json, Value};
use std::collections::HashMap;
use tokio::sync::mpsc::{self, UnboundedSender};

/// Conversations kept per profile after they finish, so follow-ups continue.
const MAX_KEPT: usize = 32;

struct Conversation {
  /// The words so far, system prompt first: returned by the runner after each
  /// turn so the next one goes on from the same place.
  messages: Vec<Value>,
  running: bool,
  control: Option<UnboundedSender<Control>>,
  /// The step number the next turn starts from: a follow-up goes on counting,
  /// so the task never drops a step as a repeat of an earlier one.
  next_index: u64,
}

#[derive(Default)]
struct Tasks {
  /// Task ids in the order they were last started, for the eviction bound.
  order: Vec<String>,
  conversations: HashMap<String, Conversation>,
}

impl Tasks {
  fn running(&self) -> bool {
    self.conversations.values().any(|chat| chat.running)
  }

  /// Forget the oldest finished conversations past the bound.
  fn trim(&mut self) {
    while self.order.len() > MAX_KEPT {
      let Some(task_id) = self.order.first().cloned() else {
        break;
      };
      let finished = self
        .conversations
        .get(&task_id)
        .is_some_and(|conversation| !conversation.running);
      if !finished {
        break;
      }
      self.order.remove(0);
      self.conversations.remove(&task_id);
    }
  }
}

/// The link the app drives instead of a browser engine.
pub(crate) fn link(profile_id: &str) -> EngineLink {
  let (link, rx) = EngineLink::local_channel();
  tauri::async_runtime::spawn(serve(profile_id.to_string(), rx));
  link
}

async fn serve(profile_id: String, mut rx: mpsc::Receiver<Request>) {
  let mut tasks = Tasks::default();
  let (done_tx, mut done_rx) = mpsc::unbounded_channel::<(String, Vec<Value>, u64)>();
  loop {
    tokio::select! {
      request = rx.recv() => {
        let Some(request) = request else { break };
        let reply = handle(&profile_id, &mut tasks, &request, &done_tx);
        let _ = request.reply.send(reply);
      }
      done = done_rx.recv() => {
        if let Some((task_id, messages, next_index)) = done {
          if let Some(conversation) = tasks.conversations.get_mut(&task_id) {
            conversation.messages = messages;
            conversation.running = false;
            conversation.control = None;
            conversation.next_index = next_index;
          }
          tasks.trim();
        }
      }
    }
  }
  // The link is gone: the app is quitting or the store dropped it. Whatever
  // still runs here ends now.
  for conversation in tasks.conversations.values() {
    if let Some(control) = &conversation.control {
      let _ = control.send(Control::Stop);
    }
  }
  crate::agent_tasks::on_link_closed(&profile_id);
}

fn param<'a>(params: &'a Value, key: &str) -> &'a str {
  params.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn handle(
  profile_id: &str,
  tasks: &mut Tasks,
  request: &Request,
  done: &UnboundedSender<(String, Vec<Value>, u64)>,
) -> Result<Value, EngineError> {
  let params = &request.params;
  match request.method.as_str() {
    // A local runtime has no cloud gateway: there is nothing to configure,
    // and saying so keeps a late configure harmless instead of fatal.
    "Wayfern.agentConfigure" => Ok(json!({})),
    "Wayfern.agentStart" => {
      let task_id = param(params, "taskId");
      let prompt = param(params, "prompt");
      if task_id.is_empty() || prompt.trim().is_empty() {
        return Err(EngineError::Coded("AGENT_TASK_NOT_FOUND".into()));
      }
      if tasks.running() {
        return Err(EngineError::Coded("AGENT_BUSY".into()));
      }
      let messages = runner::start_messages(profile_id, prompt);
      let control = start(
        profile_id,
        task_id,
        messages.clone(),
        Some(prompt.to_string()),
        0,
        done,
      );
      tasks.order.retain(|known| known != task_id);
      tasks.order.push(task_id.to_string());
      tasks.conversations.insert(
        task_id.to_string(),
        Conversation {
          messages,
          running: true,
          control: Some(control),
          next_index: 0,
        },
      );
      tasks.trim();
      Ok(json!({ "taskId": task_id }))
    }
    "Wayfern.agentMessage" => {
      let task_id = param(params, "taskId");
      let text = param(params, "text").trim().to_string();
      let Some(conversation) = tasks.conversations.get_mut(task_id) else {
        // The chat starts a new task in the same conversation.
        return Err(EngineError::Coded("AGENT_TASK_UNKNOWN".into()));
      };
      if conversation.running {
        return Err(EngineError::Coded("AGENT_BUSY".into()));
      }
      if text.is_empty() {
        return Err(EngineError::Coded("AGENT_TASK_UNKNOWN".into()));
      }
      conversation
        .messages
        .push(json!({ "role": "user", "content": text }));
      let control = start(
        profile_id,
        task_id,
        conversation.messages.clone(),
        None,
        conversation.next_index,
        done,
      );
      conversation.running = true;
      conversation.control = Some(control);
      Ok(json!({}))
    }
    "Wayfern.agentControl" => {
      let task_id = param(params, "taskId");
      let action = param(params, "action");
      let Some(conversation) = tasks.conversations.get_mut(task_id) else {
        return Err(EngineError::Coded("AGENT_TASK_NOT_FOUND".into()));
      };
      let control = conversation
        .control
        .as_ref()
        .filter(|_| conversation.running)
        .ok_or_else(|| EngineError::Coded("AGENT_TASK_NOT_FOUND".into()))?;
      let message = match action {
        "pause" => Control::Pause,
        "resume" => Control::Resume,
        "stop" => Control::Stop,
        "steer" => Control::Steer(param(params, "message").to_string()),
        _ => return Err(EngineError::Coded("AGENT_ACTION_INVALID".into())),
      };
      control
        .send(message)
        .map_err(|_| EngineError::Coded("AGENT_TASK_NOT_FOUND".into()))?;
      Ok(json!({}))
    }
    // No approval cards in this slice; a late answer changes nothing.
    "Wayfern.agentAnswer" => {
      let task_id = param(params, "taskId");
      match tasks.conversations.get(task_id) {
        Some(conversation) if conversation.running => Ok(json!({})),
        _ => Err(EngineError::Coded("AGENT_TASK_NOT_FOUND".into())),
      }
    }
    _ => Err(EngineError::Unsupported),
  }
}

fn start(
  profile_id: &str,
  task_id: &str,
  messages: Vec<Value>,
  prompt: Option<String>,
  start_index: u64,
  done: &UnboundedSender<(String, Vec<Value>, u64)>,
) -> UnboundedSender<Control> {
  let (control, controls) = mpsc::unbounded_channel();
  runner::spawn(
    profile_id.to_string(),
    task_id.to_string(),
    messages,
    prompt,
    start_index,
    controls,
    done.clone(),
  );
  control
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::agent_tasks::engine::EngineError;
  use serial_test::serial;

  fn test_dir() -> (tempfile::TempDir, crate::app_dirs::TestDirGuard) {
    let dir = tempfile::tempdir().unwrap();
    let guard = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    (dir, guard)
  }

  async fn request(link: &EngineLink, method: &str, params: Value) -> Result<Value, EngineError> {
    link.call(method, params).await
  }

  #[tokio::test]
  #[serial]
  async fn configure_is_a_harmless_no_op_and_unknown_methods_are_unsupported() {
    let (_dir, _data) = test_dir();
    let local = link("profile-test");
    assert_eq!(
      request(&local, "Wayfern.agentConfigure", json!({"token": "x"}))
        .await
        .unwrap(),
      json!({})
    );
    assert!(matches!(
      request(&local, "Wayfern.agentWhatever", json!({})).await,
      Err(EngineError::Unsupported)
    ));
  }

  #[tokio::test]
  #[serial]
  async fn a_message_or_a_control_for_an_unknown_task_names_it() {
    let (_dir, _data) = test_dir();
    let local = link("profile-test");
    assert!(matches!(
      request(&local, "Wayfern.agentMessage", json!({"taskId": "gone", "text": "hi"})).await,
      Err(EngineError::Coded(code)) if code == "AGENT_TASK_UNKNOWN"
    ));
    assert!(matches!(
      request(&local, "Wayfern.agentControl", json!({"taskId": "gone", "action": "stop"})).await,
      Err(EngineError::Coded(code)) if code == "AGENT_TASK_NOT_FOUND"
    ));
    assert!(matches!(
      request(&local, "Wayfern.agentStart", json!({"taskId": "", "prompt": "x"})).await,
      Err(EngineError::Coded(code)) if code == "AGENT_TASK_NOT_FOUND"
    ));
  }
}
