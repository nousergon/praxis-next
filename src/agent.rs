//! One session with a coding agent, over the Agent Client Protocol. The same
//! code talks to every agent, so none is special here.

use std::{
    process::Command,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use agent_client_protocol::{
    Agent, ByteStreams, Client, Error, ErrorCode, UntypedMessage, on_receive_notification, on_receive_request,
    schema::ProtocolVersion,
    v1::{
        ConnectionTo,
        schema::{
            ContentBlock, InitializeRequest, NewSessionRequest, PermissionOption, PermissionOptionKind, PromptRequest,
            RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome,
            SessionNotification, SessionUpdate, SetSessionModeRequest, StopReason,
        },
    },
};
use serde::Deserialize;
use serde_json::Value;
use shipru_core::{Fault, Ours, Tokens};
use tokio::io::AsyncReadExt;
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};
use tracing::warn;

use crate::{
    engine::{Failure, Trouble},
    sandbox::Sandbox,
};

/// How to start an agent and what to ask of it.
pub struct Ask<'a> {
    pub command: &'a [String],
    /// The agent's own name for how freely it may act, if it has one.
    pub mode: Option<&'a str>,
    pub prompt: String,
    pub limit: Duration,
    /// How long it may take to answer at all.
    pub start: Duration,
    /// What it may cost, in millionths of a US dollar. It ends when the agent says that it has used this much, so what
    /// it asked its model for since then comes on top. Only the model's own side could refuse that.
    pub budget: Option<u64>,
    pub stop: &'a AtomicBool,
}

/// What the agent said and used. Filled in as it comes, so a session that fails still counts.
#[derive(Debug, Default)]
pub struct Heard {
    /// The agent's own name and version.
    pub program: Option<String>,
    /// Its last message.
    pub text: String,
    pub tokens: Option<Tokens>,
    /// In millionths of a US dollar.
    pub cost: Option<u64>,
}

/// Runs one session to its end.
pub fn ask(sandbox: &Sandbox<'_>, ask: &Ask<'_>) -> (Heard, Result<(), Failure>) {
    let heard = Arc::new(Mutex::new(Heard::default()));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
    let result = runtime
        .map_err(|error| stopped(format!("no runtime: {error}")))
        .and_then(|runtime| runtime.block_on(watch(sandbox, ask, &heard)));
    let heard = std::mem::take(&mut *lock(&heard));
    (heard, result)
}

/// Ends the session if it takes too long, has used its money or Shipru is stopping. Leaving here kills the agent.
async fn watch(sandbox: &Sandbox<'_>, ask: &Ask<'_>, heard: &Arc<Mutex<Heard>>) -> Result<(), Failure> {
    let stopping = async {
        while !ask.stop.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    let spent = async {
        let used_up = || {
            ask.budget
                .is_some_and(|budget| lock(heard).cost.is_some_and(|cost| cost >= budget))
        };
        while !used_up() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    tokio::select! {
        result = talk(sandbox, ask, heard) => result,
        () = tokio::time::sleep(ask.limit) => {
            Err(stopped(format!("the agent was still working after {} minutes", ask.limit.as_secs() / 60)))
        }
        () = spent => Err(Failure {
            fault: Fault::Ours(Ours::Spent),
            detail: "the session was ended because the agent has used what it may spend in a day".into(),
        }),
        () = stopping => Err(Failure {
            fault: Fault::Ours(Ours::Interrupted),
            detail: "Shipru was stopped during the session".into(),
        }),
    }
}

async fn talk(sandbox: &Sandbox<'_>, ask: &Ask<'_>, heard: &Arc<Mutex<Heard>>) -> Result<(), Failure> {
    let Some((program, args)) = ask.command.split_first() else {
        return Err(stopped("the agent has no command".into()));
    };
    let mut command = Command::new(program);
    command.args(args);
    let mut child = sandbox.start(command)?;
    let (Some(input), Some(output), Some(mut errors)) = (child.take_stdin(), child.take_stdout(), child.take_stderr())
    else {
        return Err(stopped("the agent could not be reached".into()));
    };

    let listener = Arc::clone(heard);
    let session = Client
        .v1()
        .on_receive_notification(
            async move |update: SessionNotification, _| {
                lock(&listener).note(update.update);
                Ok(())
            },
            on_receive_notification!(),
        )
        .on_receive_request(
            // The sandbox already allows all that the agent may do. What it has to ask for, it doesn't get.
            async move |asked: RequestPermissionRequest, responder, _| {
                let no = |option: &PermissionOption| option.kind == PermissionOptionKind::RejectOnce;
                // Without a plain no to choose, only ending its turn is left.
                let answer = asked
                    .options
                    .into_iter()
                    .find(no)
                    .map_or(RequestPermissionOutcome::Cancelled, |no| {
                        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(no.option_id))
                    });
                responder.respond(RequestPermissionResponse::new(answer))
            },
            on_receive_request!(),
        )
        .connect_with(
            ByteStreams::new(input.compat_write(), output.compat()),
            async |agent: ConnectionTo<Agent>| {
                let hello = agent
                    .send_request(InitializeRequest::new(ProtocolVersion::V1))
                    .block_task();
                let hello = tokio::time::timeout(ask.start, hello)
                    .await
                    .map_err(|_| Error::new(ErrorCode::INTERNAL_ERROR, "it did not answer"))??;
                lock(heard).program = hello.agent_info.map(|info| format!("{} {}", info.name, info.version));
                let session = agent
                    .send_request(NewSessionRequest::new(sandbox.code))
                    .block_task()
                    .await?
                    .session_id;
                if let Some(mode) = ask.mode {
                    let mode = SetSessionModeRequest::new(session.clone(), mode.to_owned());
                    agent.send_request(mode).block_task().await?;
                }
                // Agents report tokens in a field the protocol has not settled yet, so this one is read as plain JSON.
                let prompt = PromptRequest::new(session, vec![ContentBlock::from(ask.prompt.clone())]);
                agent
                    .send_request(UntypedMessage::new("session/prompt", prompt)?)
                    .block_task()
                    .await
            },
        );

    // The agent's own complaints are the best clue when it fails to start.
    let mut complaints = Vec::new();
    let listen = async {
        let mut buffer = [0; 4096];
        while let Ok(length @ 1..) = errors.read(&mut buffer).await {
            complaints.extend_from_slice(&buffer[..length]);
            let extra = complaints.len().saturating_sub(4096);
            complaints.drain(..extra);
        }
        std::future::pending::<()>().await;
    };
    let answer = tokio::select! {
        answer = session => answer,
        () = listen => return Err(stopped("the agent could not be reached".into())),
    };
    let answer = answer.map_err(|error| {
        let what = match error.code {
            ErrorCode::AUTH_REQUIRED => Ours::Credential,
            _ if unpaid(&error) => Ours::Unpaid,
            _ => Ours::AgentStopped,
        };
        // The log gets only the names and numbers it gives, because its sentences may repeat the task or a key.
        let program = lock(heard).program.clone();
        let named = error.data.as_ref().map(named).unwrap_or_default();
        warn!(
            agent = program,
            code = i32::from(error.code),
            named = named.join(" "),
            "the agent failed"
        );
        let complaints = String::from_utf8_lossy(&complaints);
        Failure {
            fault: Fault::Ours(what),
            detail: format!(
                "the agent failed: {}{}\n{}",
                error.message,
                error.data.map(|data| format!(" {data}")).unwrap_or_default(),
                complaints.trim()
            ),
        }
    })?;

    let turn: Turn =
        serde_json::from_value(answer).map_err(|_| stopped("the agent ended without saying how".into()))?;
    lock(heard).tokens = turn.usage.map(Usage::tokens);
    match turn.stop_reason {
        StopReason::EndTurn => Ok(()),
        StopReason::MaxTokens | StopReason::MaxTurnRequests => Err(stopped("the agent reached its own limit".into())),
        StopReason::Refusal => Err(stopped("the agent refused the task".into())),
        _ => Err(stopped("the agent gave up".into())),
    }
}

impl Heard {
    fn note(&mut self, update: SessionUpdate) {
        match update {
            SessionUpdate::AgentMessageChunk(chunk) => {
                if let ContentBlock::Text(text) = chunk.content {
                    self.text.push_str(&text.text);
                }
            }
            // What comes after a tool call is a new message.
            SessionUpdate::ToolCall(_) => self.text.clear(),
            SessionUpdate::UsageUpdate(usage) => {
                let dollars = usage.cost.filter(|cost| cost.currency == "USD").map(|cost| cost.amount);
                #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "checked to fit")]
                if let Some(amount) = dollars.filter(|amount| (0.0..1e9).contains(amount)) {
                    self.cost = Some((amount * 1e6).round() as u64);
                }
            }
            _ => {}
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Turn {
    stop_reason: StopReason,
    usage: Option<Usage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Usage {
    total_tokens: u64,
    output_tokens: u64,
    cached_read_tokens: Option<u64>,
}

impl Usage {
    /// Agents differ on whether input includes what came from the cache. The total always does.
    fn tokens(self) -> Tokens {
        Tokens {
            input: self.total_tokens.saturating_sub(self.output_tokens),
            output: self.output_tokens,
            cached: self.cached_read_tokens.unwrap_or(0),
        }
    }
}

/// Whether the model wants money before it goes on. The protocol has no code for that, so only the words of the provider
/// or the name that the agent gave it say so.
fn unpaid(error: &Error) -> bool {
    const SIGNS: [&str; 8] = [
        "insufficient balance",
        "insufficient credit",
        "insufficient_quota",
        "credit balance",
        "payment required",
        "usage limit",
        "usagelimitexceeded",
        "spendlimitexceeded",
    ];
    let names = error.data.as_ref().map(named).unwrap_or_default();
    let said = format!("{} {}", error.message, names.join(" ")).to_lowercase();
    said.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == "402")
        || SIGNS.iter().any(|sign| said.contains(sign))
}

/// The names and numbers in what came with an error, such as `usageLimitExceeded` or an HTTP status.
fn named(data: &Value) -> Vec<String> {
    let name = |text: &str| {
        let plain = text.len() <= 40 && text.chars().all(|c| c.is_ascii_alphabetic() || c == '_');
        plain.then(|| text.to_owned())
    };
    match data {
        Value::String(text) => name(text).into_iter().collect(),
        Value::Number(number) => vec![number.to_string()],
        Value::Array(all) => all.iter().flat_map(named).collect(),
        Value::Object(all) => all
            .iter()
            .flat_map(|(key, value)| name(key).into_iter().chain(named(value)))
            .collect(),
        Value::Null | Value::Bool(_) => Vec::new(),
    }
}

fn stopped(detail: String) -> Failure {
    Trouble {
        what: Ours::AgentStopped,
        detail,
    }
    .into()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::named;

    #[test]
    fn a_log_that_hides_why_an_agent_failed_or_shows_a_key() {
        let data = json!({
            "message": "Your key sk-1234 is out of credit",
            "codexErrorInfo": { "responseStreamDisconnected": { "httpStatusCode": 429 } },
            "key": "sk-1234",
        });
        let mut said = named(&data);
        said.sort();
        assert_eq!(
            said,
            [
                "429",
                "codexErrorInfo",
                "httpStatusCode",
                "key",
                "message",
                "responseStreamDisconnected"
            ]
        );
    }
}
