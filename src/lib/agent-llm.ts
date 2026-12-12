import { invoke } from "@tauri-apps/api/core";

/**
 * The local agent's model provider key, as a community install keeps it.
 *
 * The key itself never crosses this boundary back to the UI: the backend
 * seals it in its own file (`agent_llm_key.dat`) and answers with whether a
 * key is present plus its last four characters. It is deliberately not part
 * of `AppSettings`, so no settings save can echo it.
 */

/** Mirrors `AgentLlmKeyStatus` in `src-tauri/src/local_agent/llm.rs`. */
export interface AgentLlmKeyStatus {
  /** Whether a key is stored at all. An endpoint without one is supported. */
  present: boolean;
  /** `••••abcd`: enough to recognise the key, never enough to use it. */
  hint: string | null;
}

/** Mirrors `AgentLlmTestResult`: one live token against the configured model. */
export interface AgentLlmTestResult {
  ok: boolean;
  /** The HTTP status the model answered with, when it answered. */
  status: number | null;
}

export const getAgentLlmKeyStatus = () =>
  invoke<AgentLlmKeyStatus>("get_agent_llm_key_status");

export const setAgentLlmApiKey = (key: string) =>
  invoke<AgentLlmKeyStatus>("set_agent_llm_api_key", { key });

export const clearAgentLlmApiKey = () =>
  invoke<AgentLlmKeyStatus>("clear_agent_llm_api_key");

/**
 * A one-token call through the configured endpoint, model and key. A model
 * that answers with an error status rejects with `LOCAL_LLM_REFUSED`; a
 * transport failure rejects with `LOCAL_LLM_UNREACHABLE`.
 */
export const testAgentLlmConnection = () =>
  invoke<AgentLlmTestResult>("test_agent_llm_connection");
