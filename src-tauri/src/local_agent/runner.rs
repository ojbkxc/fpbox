//! The local agent's model loop.
//!
//! The official engine kept this loop inside the browser; here it runs in the
//! app, over an OpenAI-compatible `chat/completions` endpoint and the browser
//! tools the MCP server already owns. One turn is: ask the model, run the tool
//! calls it asks for, feed the answers back, until it answers without a tool
//! call. The steps the person sees are the same `Wayfern.agentStep` events the
//! official engine sends, so chats and batches above are untouched.
//!
//! Effort bounds the loop (fast 20, standard 40, thorough 80 model turns); at
//! a human pace every tool waits 0.5–1.5 s, as a person's hand would; and the
//! task's daily caps are enforced against real local counts before every
//! action. Credits are a cloud billing unit and are reported as zero.

use crate::agent_tasks::options::{Caps, Effort, Pace, RunOptions};
use crate::local_agent::{llm, store, tools};
use rand::RngExt;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

/// The longest step text kept, so one huge page cannot fill the record.
const MAX_TEXT_CHARS: usize = 4_000;
/// The longest tool result fed back to the model.
const MAX_TOOL_RESULT_CHARS: usize = 24_000;

const SYSTEM_PROMPT: &str =
  "You are Donut's agent, working in a real browser window on this computer. \
Use the tools to do the task on the page: open addresses, read the page, click, type, and so on. \
Act rather than describe, never claim something you did not do, and never invent what a page says. \
When the task is finished, answer in Markdown for the person who asked, without any tool call in \
that final message. If the task cannot be completed, say what stopped it in your final message.";

/// What a control request means to the loop.
pub(super) enum Control {
  Pause,
  Resume,
  Stop,
  Steer(String),
}

/// How a turn ended.
enum Ending {
  Done(String),
  Failed { code: &'static str, detail: String },
  Stopped,
}

/// Steps each effort may take. The cloud's gateway mapped effort to a model;
/// locally it bounds how many model turns a task may use.
fn max_turns(effort: Effort) -> u32 {
  match effort {
    Effort::Fast => 20,
    Effort::Standard => 40,
    Effort::Thorough => 80,
  }
}

/// Text cut to `max` characters on a whole-character boundary.
fn snippet(text: &str, max: usize) -> String {
  if text.chars().count() <= max {
    return text.to_string();
  }
  let cut: String = text.chars().take(max.saturating_sub(1)).collect();
  format!("{}…", cut.trim_end())
}

/// The first message pair a task starts with: the standing instructions and
/// the prompt the briefing built (task, known facts, how to end the answer).
pub(super) fn start_messages(profile_id: &str, prompt: &str) -> Vec<Value> {
  vec![
    json!({
      "role": "system",
      "content": format!("{SYSTEM_PROMPT}\n\nYou are working in profile {profile_id}; the tools act on its browser."),
    }),
    json!({ "role": "user", "content": prompt }),
  ]
}

/// The pace a human would keep between actions.
fn pace_delay(pace: Pace) -> Duration {
  match pace {
    // `ThreadRng` is not `Send`; draw and let it drop before the sleep.
    Pace::Human => Duration::from_millis(rand::rng().random_range(500..=1_500)),
    Pace::Fast => Duration::ZERO,
  }
}

/// Actions this profile already took today, checked before another one is
/// spent. A failed count never blocks a run; the caps are guardrails, and the
/// store's readiness is the probe's concern.
fn over_cap(profile_id: &str, site: &str, caps: Caps) -> bool {
  let day = store::today();
  let reached = |limit: Option<u32>, count: u64| {
    limit.is_some_and(|limit| limit > 0 && count >= u64::from(limit))
  };
  if let Some(limit) = caps.actions_per_day {
    match store::actions_today(profile_id, &day) {
      Ok(count) if reached(Some(limit), count) => return true,
      Ok(_) => {}
      Err(e) => log::warn!("Local agent cap count failed err=\"{e}\""),
    }
  }
  if let Some(limit) = caps.actions_per_site_per_day.filter(|_| site != "-") {
    match store::actions_today_on(profile_id, &day, site) {
      Ok(count) if reached(Some(limit), count) => return true,
      Ok(_) => {}
      Err(e) => log::warn!("Local agent cap count failed err=\"{e}\""),
    }
  }
  false
}

fn host_of(url: &str) -> Option<String> {
  url::Url::parse(url)
    .ok()
    .and_then(|parsed| parsed.host_str().map(str::to_string))
}

/// The assistant message that asked for the tools, as the endpoint wants it
/// back on the next turn.
fn assistant_message(content: &str, calls: &[llm::ToolCall]) -> Value {
  let calls: Vec<Value> = calls
    .iter()
    .map(|call| {
      json!({
        "id": call.id,
        "type": "function",
        "function": {
          "name": call.name,
          "arguments": serde_json::to_string(&call.arguments).unwrap_or_else(|_| "{}".to_string()),
        },
      })
    })
    .collect();
  json!({
    "role": "assistant",
    "content": if content.trim().is_empty() { Value::Null } else { Value::from(content) },
    "tool_calls": calls,
  })
}

fn tool_message(call: &llm::ToolCall, text: &str) -> Value {
  json!({ "role": "tool", "tool_call_id": call.id, "content": text })
}

fn now_ms() -> u64 {
  std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map(|d| d.as_millis() as u64)
    .unwrap_or(0)
}

/// One task's view of the events it emits: the step number keeps counting
/// across a chat's follow-up turns, so the task never drops a step as a
/// repeat.
struct Session<'a> {
  profile_id: &'a str,
  task_id: &'a str,
  index: u64,
}

impl Session<'_> {
  fn event(&self, method: &str, mut payload: Value) {
    payload["taskId"] = Value::from(self.task_id);
    crate::agent_tasks::on_engine_event(self.profile_id, method, &payload);
  }

  fn step(&mut self, kind: &str, text: &str, url: Option<&str>, tool: Option<&str>) {
    let shown = snippet(text, MAX_TEXT_CHARS);
    let mut payload = json!({ "index": self.index, "kind": kind, "text": shown });
    if let Some(url) = url {
      payload["url"] = Value::from(url);
    }
    if let Some(tool) = tool {
      payload["tool"] = Value::from(tool);
    }
    self.event("Wayfern.agentStep", payload);
    if let Err(e) = store::append_step(self.task_id, self.index, kind, &shown, url, tool, now_ms())
    {
      log::warn!("Local agent step not saved err=\"{e}\"");
    }
    self.index += 1;
  }

  fn finish(&self, ending: &Ending) {
    let (status, result, error) = match ending {
      Ending::Done(result) => ("done", Some(result.as_str()), None),
      Ending::Failed { code, detail } => (
        "failed",
        None,
        Some(crate::backend_error_with_detail(code, detail)),
      ),
      Ending::Stopped => ("stopped", None, None),
    };
    let mut payload = json!({ "status": status, "creditsUsed": 0 });
    if let Some(result) = result {
      payload["result"] = Value::from(result);
    }
    if let Some(error) = &error {
      payload["error"] = Value::from(error.as_str());
    }
    self.event("Wayfern.agentFinished", payload);
    if let Err(e) = store::finish_task(self.task_id, status, error.as_deref(), result) {
      log::warn!("Local agent task not saved err=\"{e}\"");
    }
  }
}

/// Start one turn of a task on the async runtime. Returns at once; progress
/// is observed through the engine events and the store.
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn(
  profile_id: String,
  task_id: String,
  messages: Vec<Value>,
  prompt: Option<String>,
  start_index: u64,
  controls: UnboundedReceiver<Control>,
  done: UnboundedSender<(String, Vec<Value>, u64)>,
) {
  tauri::async_runtime::spawn(run(
    profile_id,
    task_id,
    messages,
    prompt,
    start_index,
    controls,
    done,
  ));
}

#[allow(clippy::too_many_arguments)]
async fn run(
  profile_id: String,
  task_id: String,
  mut messages: Vec<Value>,
  prompt: Option<String>,
  start_index: u64,
  mut controls: UnboundedReceiver<Control>,
  done: UnboundedSender<(String, Vec<Value>, u64)>,
) {
  let started = std::time::Instant::now();
  let mut session = Session {
    profile_id: &profile_id,
    task_id: &task_id,
    index: start_index,
  };
  if let Some(prompt) = &prompt {
    if let Err(e) = store::start_task(&store::TaskRecord {
      id: task_id.clone(),
      profile_id: profile_id.clone(),
      batch_id: None,
      routine_id: None,
      prompt: prompt.clone(),
    }) {
      log::warn!("Local agent task not saved err=\"{e}\"");
    }
  }
  log::info!(
    "Local agent task running profile={profile_id} task={task_id} first={}",
    prompt.is_some()
  );
  let options = crate::local_agent::options_for(&task_id);
  let ending = drive(&mut session, &mut messages, options, &mut controls).await;
  session.finish(&ending);
  let next_index = session.index;
  log::info!(
    "Local agent task ended profile={profile_id} task={task_id} steps={} elapsed_ms={}",
    next_index.saturating_sub(start_index),
    started.elapsed().as_millis()
  );
  let _ = done.send((task_id, messages, next_index));
}

/// What a control request does where it is read.
enum Flow {
  Continue,
  Stop,
}

/// The outcome of racing a call against the control channel. Kept as a value
/// so the handler can borrow the words after the call's future is dropped.
enum Raced<T> {
  Value(T),
  Control(Option<Control>),
}

fn apply_control(
  message: Option<Control>,
  paused: &mut bool,
  session: &mut Session<'_>,
  messages: &mut Vec<Value>,
) -> Flow {
  match message {
    None | Some(Control::Stop) => Flow::Stop,
    Some(Control::Pause) => {
      *paused = true;
      Flow::Continue
    }
    Some(Control::Resume) => {
      *paused = false;
      Flow::Continue
    }
    Some(Control::Steer(text)) => {
      note_steer(session, messages, &text);
      Flow::Continue
    }
  }
}

/// Hold here while a person has the task paused. Returns the ending when the
/// task is stopped meanwhile.
async fn wait_unpaused(
  paused: &mut bool,
  controls: &mut UnboundedReceiver<Control>,
  session: &mut Session<'_>,
  messages: &mut Vec<Value>,
) -> Option<Ending> {
  while *paused {
    match controls.recv().await {
      None | Some(Control::Stop) => return Some(Ending::Stopped),
      Some(Control::Resume) => *paused = false,
      Some(Control::Pause) => {}
      Some(Control::Steer(text)) => note_steer(session, messages, &text),
    }
  }
  None
}

fn note_steer(session: &mut Session<'_>, messages: &mut Vec<Value>, text: &str) {
  session.step(
    "think",
    &format!("Noted: {}", snippet(text, 200)),
    None,
    None,
  );
  messages.push(json!({
    "role": "user",
    "content": format!("The person watching sent an update: {text}"),
  }));
}

fn describe(call: &llm::ToolCall) -> String {
  let arguments = serde_json::to_string(&call.arguments).unwrap_or_default();
  if arguments == "null" || arguments == "{}" {
    return call.name.clone();
  }
  format!("{} {}", call.name, snippet(&arguments, 300))
}

/// Ask the model, run what it asks for, repeat.
async fn drive(
  session: &mut Session<'_>,
  messages: &mut Vec<Value>,
  options: RunOptions,
  controls: &mut UnboundedReceiver<Control>,
) -> Ending {
  let config = match llm::config() {
    Ok(config) => config,
    Err(e) => {
      return Ending::Failed {
        code: "LOCAL_AGENT_NOT_READY",
        detail: e,
      }
    }
  };
  let tool_defs = tools::definitions();
  let limit = max_turns(options.effort);
  // The site the caps count per-site actions against; `-` until a page opens.
  let mut site = "-".to_string();
  let mut paused = false;
  let mut turns = 0u32;
  loop {
    turns += 1;
    if turns > limit {
      return Ending::Failed {
        code: "LOCAL_AGENT_STEP_LIMIT",
        detail: format!("The task used its {limit} model turns without finishing."),
      };
    }
    if let Some(ending) = wait_unpaused(&mut paused, controls, session, messages).await {
      return ending;
    }
    let completion = match tokio::select! {
      message = controls.recv() => Raced::Control(message),
      result = llm::complete(&config, messages.as_slice(), &tool_defs) => Raced::Value(result),
    } {
      Raced::Control(message) => {
        match apply_control(message, &mut paused, session, messages) {
          Flow::Stop => return Ending::Stopped,
          Flow::Continue => {
            if let Some(ending) = wait_unpaused(&mut paused, controls, session, messages).await {
              return ending;
            }
            // A steer reached the words: ask again with them in.
            continue;
          }
        }
      }
      Raced::Value(completion) => match completion {
        Ok(completion) => completion,
        Err(e) => {
          return Ending::Failed {
            code: e.code(),
            detail: e.detail(),
          }
        }
      },
    };
    let content = completion.content.clone().unwrap_or_default();
    if !content.trim().is_empty() {
      session.step("think", &snippet(&content, 400), None, None);
    }
    if completion.tool_calls.is_empty() {
      let answer = if content.trim().is_empty() {
        "Done.".to_string()
      } else {
        content
      };
      return Ending::Done(answer);
    }
    messages.push(assistant_message(&content, &completion.tool_calls));
    for call in &completion.tool_calls {
      if let Some(caps) = options.caps {
        if over_cap(session.profile_id, &site, caps) {
          return Ending::Failed {
            code: "AGENT_ACTION_CAP",
            detail: "The task reached its daily action cap.".to_string(),
          };
        }
      }
      let wait = pace_delay(options.pace);
      if !wait.is_zero() {
        match tokio::select! {
          message = controls.recv() => Raced::Control(message),
          _ = tokio::time::sleep(wait) => Raced::Value(()),
        } {
          Raced::Control(message) => {
            if let Flow::Stop = apply_control(message, &mut paused, session, messages) {
              return Ending::Stopped;
            }
          }
          Raced::Value(()) => {}
        }
      }
      let outcome = loop {
        if let Some(ending) = wait_unpaused(&mut paused, controls, session, messages).await {
          return ending;
        }
        session.step("act", &describe(call), None, Some(&call.name));
        let asked = tokio::select! {
          message = controls.recv() => Raced::Control(message),
          result = tools::call(session.profile_id, &call.name, &call.arguments) => {
            Raced::Value(result)
          }
        };
        match asked {
          Raced::Control(message) => {
            match apply_control(message, &mut paused, session, messages) {
              Flow::Stop => return Ending::Stopped,
              // Whatever came in, the action has not run yet: ask again
              // without spending it.
              Flow::Continue => continue,
            }
          }
          Raced::Value(result) => break result,
        }
      };
      let text = match outcome {
        Ok(text) => {
          let day = store::today();
          if let Err(e) = store::record_action(session.profile_id, &day, &site, 1) {
            log::warn!("Local agent action not counted err=\"{e}\"");
          }
          if call.name == "navigate" {
            if let Some(url) = call.arguments.get("url").and_then(Value::as_str) {
              if let Some(host) = host_of(url) {
                site = host;
              }
            }
          }
          text
        }
        Err(e) => format!("The tool failed: {e}"),
      };
      session.step("observe", &snippet(&text, 400), None, None);
      messages.push(tool_message(call, &snippet(&text, MAX_TOOL_RESULT_CHARS)));
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn effort_bounds_the_loop() {
    assert_eq!(max_turns(Effort::Fast), 20);
    assert_eq!(max_turns(Effort::Standard), 40);
    assert_eq!(max_turns(Effort::Thorough), 80);
  }

  #[test]
  fn a_human_pace_waits_and_a_fast_one_does_not() {
    let wait = pace_delay(Pace::Human);
    assert!(wait >= Duration::from_millis(500) && wait <= Duration::from_millis(1_500));
    assert!(pace_delay(Pace::Fast).is_zero());
  }

  #[test]
  fn only_web_hosts_are_named() {
    assert_eq!(
      host_of("https://shop.example/orders").as_deref(),
      Some("shop.example")
    );
    assert_eq!(host_of("not a url"), None);
  }

  #[test]
  fn a_cap_counts_what_the_store_has() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    store::record_action("cap-profile", &store::today(), "shop.example", 2).unwrap();
    let caps = Caps {
      actions_per_day: Some(3),
      actions_per_site_per_day: None,
    };
    assert!(
      !over_cap("cap-profile", "shop.example", caps),
      "2 of 3 used"
    );
    store::record_action("cap-profile", &store::today(), "shop.example", 1).unwrap();
    assert!(over_cap("cap-profile", "shop.example", caps), "3 of 3 used");
    let per_site = Caps {
      actions_per_day: None,
      actions_per_site_per_day: Some(2),
    };
    assert!(over_cap("cap-profile", "shop.example", per_site));
    assert!(!over_cap("cap-profile", "other.example", per_site));
    assert!(
      !over_cap("cap-profile", "-", per_site),
      "an unknown site is never counted per site"
    );
  }

  #[test]
  fn the_tool_call_round_trips_through_the_assistant_message() {
    let call = llm::ToolCall {
      id: "call-1".into(),
      name: "navigate".into(),
      arguments: json!({ "url": "https://example.com" }),
    };
    let message = assistant_message("opening the site", std::slice::from_ref(&call));
    assert_eq!(message["role"], "assistant");
    assert_eq!(message["content"], "opening the site");
    assert_eq!(message["tool_calls"][0]["function"]["name"], "navigate");
    assert_eq!(
      message["tool_calls"][0]["function"]["arguments"],
      "{\"url\":\"https://example.com\"}"
    );
    let tool = tool_message(&call, "Navigated to https://example.com");
    assert_eq!(tool["role"], "tool");
    assert_eq!(tool["tool_call_id"], "call-1");
    assert!(
      assistant_message("  ", std::slice::from_ref(&call))["content"].is_null(),
      "no words, no content"
    );
  }

  #[test]
  fn a_step_text_is_bounded_on_a_character_boundary() {
    assert_eq!(snippet("short", 10), "short");
    let long = snippet(&"é".repeat(20), 5);
    assert_eq!(long.chars().count(), 5);
    assert!(long.ends_with('…'));
  }
}
