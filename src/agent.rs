use crate::config::NinaConfig;
use crate::prompts::build_system_prompt;
use crate::tools::ToolEngine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiToolFunction {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub call_type: String,
    pub function: ApiToolFunction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ApiToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ApiMessage,
}

pub enum UiToAgent {
    SendPrompt {
        prompt: String,
        config: NinaConfig,
    },
    ApproveTool(bool),
    ClearHistory(NinaConfig),
    RunTerminalCommand {
        command: String,
        workspace: String,
    },
}

#[derive(Debug, Clone)]
pub enum AgentToUi {
    Status(String),
    ToolApprovalRequest {
        tool_name: String,
        arguments: String,
    },
    ToolExecuted {
        tool_name: String,
        arguments: String,
        result: String,
        modified_files: bool,
    },
    AssistantReply(String),
    Error(String),
    TerminalOutput {
        command: String,
        output: String,
    },
    Busy(bool),
}

pub struct AgentHandle {
    pub tx: Sender<UiToAgent>,
    pub rx: Receiver<AgentToUi>,
}

pub fn spawn_agent_worker(initial_config: NinaConfig) -> AgentHandle {
    let (ui_tx, worker_rx) = mpsc::channel::<UiToAgent>();
    let (worker_tx, ui_rx) = mpsc::channel::<AgentToUi>();

    thread::spawn(move || {
        let mut history: Vec<ApiMessage> = vec![ApiMessage {
            role: "system".to_string(),
            content: Some(build_system_prompt(&initial_config.workspace_path())),
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }];

        while let Ok(cmd) = worker_rx.recv() {
            match cmd {
                UiToAgent::ClearHistory(cfg) => {
                    history = vec![ApiMessage {
                        role: "system".to_string(),
                        content: Some(build_system_prompt(&cfg.workspace_path())),
                        tool_calls: None,
                        tool_call_id: None,
                        name: None,
                    }];
                    let _ = worker_tx.send(AgentToUi::Status("Conversation cleared.".into()));
                }
                UiToAgent::RunTerminalCommand { command, workspace } => {
                    let _ = worker_tx.send(AgentToUi::Busy(true));
                    let engine = ToolEngine::new(workspace.into());
                    let output = engine.run_command(&command, ".");
                    let _ = worker_tx.send(AgentToUi::TerminalOutput { command, output });
                    let _ = worker_tx.send(AgentToUi::Busy(false));
                }
                UiToAgent::ApproveTool(_) => {}
                UiToAgent::SendPrompt { prompt, config } => {
                    let _ = worker_tx.send(AgentToUi::Busy(true));
                    if let Err(err) = config.validate() {
                        let _ = worker_tx.send(AgentToUi::Error(err));
                        let _ = worker_tx.send(AgentToUi::Busy(false));
                        continue;
                    }

                    if let Some(first) = history.first_mut() {
                        first.content = Some(build_system_prompt(&config.workspace_path()));
                    }

                    history.push(ApiMessage {
                        role: "user".to_string(),
                        content: Some(prompt),
                        tool_calls: None,
                        tool_call_id: None,
                        name: None,
                    });
                    trim_history(&mut history, 60);

                    if let Err(err) = run_turn(&config, &mut history, &worker_tx, &worker_rx) {
                        let _ = worker_tx.send(AgentToUi::Error(err));
                    }
                    let _ = worker_tx.send(AgentToUi::Busy(false));
                }
            }
        }
    });

    AgentHandle {
        tx: ui_tx,
        rx: ui_rx,
    }
}

fn trim_history(history: &mut Vec<ApiMessage>, max_len: usize) {
    if history.len() <= max_len {
        return;
    }
    let system = history[0].clone();
    let mut tail = history[(history.len() - (max_len - 1))..].to_vec();
    while tail.first().map(|m| m.role.as_str()) == Some("tool") {
        tail.remove(0);
    }
    history.clear();
    history.push(system);
    history.extend(tail);
}

fn build_http_client(config: &NinaConfig) -> Result<reqwest::blocking::Client, String> {
    let mut builder = reqwest::blocking::Client::builder().timeout(Duration::from_secs(120));
    if !config.proxy.trim().is_empty() {
        let proxy = reqwest::Proxy::all(config.proxy.trim())
            .map_err(|e| format!("Invalid proxy URL '{}': {e}", config.proxy))?;
        builder = builder.proxy(proxy);
    }
    builder
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))
}

fn run_turn(
    config: &NinaConfig,
    history: &mut Vec<ApiMessage>,
    tx: &Sender<AgentToUi>,
    rx: &Receiver<UiToAgent>,
) -> Result<(), String> {
    let client = build_http_client(config)?;
    let engine = ToolEngine::new(config.workspace_path());
    let schemas = ToolEngine::schemas();
    let endpoint = format!("{}/chat/completions", config.base_url.trim_end_matches('/'));

    for step in 1..=config.max_steps {
        let _ = tx.send(AgentToUi::Status(format!(
            "Nina is thinking... (step {step}/{})",
            config.max_steps
        )));

        let body = json!({
            "model": config.model,
            "messages": history,
            "tools": schemas,
            "tool_choice": "auto",
            "temperature": config.temperature
        });

        let mut req = client.post(&endpoint).json(&body);
        if !config.api_key.trim().is_empty() {
            req = req.bearer_auth(config.api_key.trim());
        }

        let resp = req
            .send()
            .map_err(|e| format!("Network/API error: {e}"))?;

        let status = resp.status();
        let text = resp
            .text()
            .map_err(|e| format!("Failed reading API response: {e}"))?;

        if !status.is_success() {
            return Err(format!("API HTTP {status}: {text}"));
        }

        let parsed: ChatCompletionResponse = serde_json::from_str(&text)
            .map_err(|e| format!("Failed to parse API JSON: {e}\nRaw: {text}"))?;

        let msg = parsed
            .choices
            .into_iter()
            .next()
            .map(|c| c.message)
            .ok_or_else(|| "API returned no choices.".to_string())?;

        let calls = msg.tool_calls.clone().unwrap_or_default();
        if !calls.is_empty() {
            history.push(msg);

            for tc in calls {
                let tname = tc.function.name.clone();
                let targs = tc.function.arguments.clone();

                let approved = if config.auto_approve || !ToolEngine::requires_approval(&tname) {
                    true
                } else {
                    let _ = tx.send(AgentToUi::ToolApprovalRequest {
                        tool_name: tname.clone(),
                        arguments: targs.clone(),
                    });
                    wait_for_approval(rx)
                };

                let result = if approved {
                    let _ = tx.send(AgentToUi::Status(format!("Running tool: {tname}...")));
                    engine.execute(&tname, &targs)
                } else {
                    format!("Cancelled by user: tool '{tname}' was denied.")
                };

                if tname == "run_command" && approved {
                    let cmd_str = serde_json::from_str::<Value>(&targs)
                        .ok()
                        .and_then(|v| v.get("command").and_then(|c| c.as_str()).map(|s| s.to_string()))
                        .unwrap_or_else(|| targs.clone());
                    let _ = tx.send(AgentToUi::TerminalOutput {
                        command: format!("[Nina] {cmd_str}"),
                        output: result.clone(),
                    });
                }

                let modified = approved && ToolEngine::modifies_files(&tname);
                let _ = tx.send(AgentToUi::ToolExecuted {
                    tool_name: tname.clone(),
                    arguments: targs,
                    result: result.clone(),
                    modified_files: modified,
                });

                history.push(ApiMessage {
                    role: "tool".to_string(),
                    content: Some(result),
                    tool_calls: None,
                    tool_call_id: Some(tc.id),
                    name: Some(tname),
                });
            }
            continue;
        }

        let final_text = msg.content.clone().unwrap_or_default();
        history.push(msg);
        let _ = tx.send(AgentToUi::AssistantReply(final_text));
        let _ = tx.send(AgentToUi::Status("Ready".into()));
        return Ok(());
    }

    let msg = format!(
        "Nina reached the maximum autonomous step limit ({}). Send a follow-up message to continue.",
        config.max_steps
    );
    let _ = tx.send(AgentToUi::AssistantReply(msg));
    let _ = tx.send(AgentToUi::Status("Ready".into()));
    Ok(())
}

fn wait_for_approval(rx: &Receiver<UiToAgent>) -> bool {
    while let Ok(msg) = rx.recv() {
        if let UiToAgent::ApproveTool(decision) = msg {
            return decision;
        }
    }
    false
}
