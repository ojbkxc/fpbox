//! The browser tools the local agent's model may call, and the one way it
//! calls them.
//!
//! The tools are the MCP server's own browser actions, whitelisted there and
//! run in-process on the task's profile; this module only shapes them for an
//! OpenAI-compatible `tools` array and hands back text for the model.

use serde_json::Value;

/// The `tools` array of every completion request: the whitelisted browser
/// tools, with the profile filled in by the runtime rather than the model.
pub(super) fn definitions() -> Vec<Value> {
  crate::mcp_server::McpServer::instance().local_agent_tool_definitions()
}

/// Run one tool on the task's profile. The answer is plain text: the useful
/// content of the MCP result, or the refusal's words.
pub(super) async fn call(
  profile_id: &str,
  name: &str,
  arguments: &Value,
) -> Result<String, String> {
  crate::mcp_server::McpServer::instance()
    .call_local_agent_tool(profile_id, name, arguments.clone())
    .await
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn every_definition_is_a_function_of_a_whitelisted_tool() {
    let definitions = definitions();
    assert!(!definitions.is_empty());
    for definition in &definitions {
      assert_eq!(definition["type"], "function");
      let name = definition["function"]["name"]
        .as_str()
        .expect("a named function");
      assert!(
        crate::mcp_server::LOCAL_AGENT_TOOLS.contains(&name),
        "{name} is not whitelisted"
      );
      let parameters = &definition["function"]["parameters"];
      assert!(
        parameters["properties"].get("profile_id").is_none(),
        "the model never names the profile"
      );
      assert!(
        !parameters["required"]
          .as_array()
          .is_some_and(|required| required.iter().any(|field| field == "profile_id")),
        "the model never names the profile"
      );
    }
  }

  #[tokio::test]
  async fn a_tool_outside_the_whitelist_is_refused_before_anything_runs() {
    let error = call("p1", "evaluate_javascript", &serde_json::json!({}))
      .await
      .unwrap_err();
    assert!(error.contains("evaluate_javascript"), "{error}");
  }
}
