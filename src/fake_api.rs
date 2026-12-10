//! A fake of Anthropic's Messages API on localhost, so a check can make the real Claude Code meet
//! what the API does only now and then, like a slow answer, offline and for free. Its Claude
//! follows one rule for each kind of request:
//!
//! - a turn whose last user message asks `Run <command> with Bash` gets a call of Bash with the
//!   command, and one that asks `Run <command> in the background with Bash` gets one that runs it
//!   in the background
//! - a turn whose last user message asks `<prompt> in a subagent` gets a call of `Agent` with
//!   the prompt, and one that asks `<prompt> in a background subagent` gets one that runs it in
//!   the background
//! - a subagent's turn, which offers `SubagentHandback`, whose last user message says `Reply ok`,
//!   alone or in a message sent to it, or holds a tool's result, gets a call of
//!   `SubagentHandback` with the report `ok`, which ends the subagent
//! - a turn whose last user message asks `Resume <agent id> with SendMessage` gets a call of
//!   `SendMessage` to the subagent, whose message says `Reply ok`
//! - a turn whose last user message asks `Stop <task id> with TaskStop` gets a call of `TaskStop`
//!   with the task's id
//! - a turn whose last user message says `Narrate ok` gets a thinking block signed with
//!   [`NARRATION_SIGNATURE`] that holds the narration `ok` and an empty line, as the API ends
//!   each summary with one, then the text `done`, since Claude Code asks again when a reply holds
//!   only thinking
//! - a turn whose last user message says `Reply ok`, holds a tool's result, Claude Code's
//!   notification that a background task ended, or a subagent's report, gets the text `ok`
//! - the question of the auto mode classifier, the one request that stops at `</severity>`, gets
//!   a severity of 5, which allows the call, after the delay the fake started with
//! - Claude Code's check of the connection, `HEAD /api/hello`, gets an empty answer
//!
//! Any other request fails the check. The answers follow the API's docs, and Claude Code is what
//! reads them, so a check fails once Claude Code stops accepting them.
//! Ref: <https://abseil.io/resources/swe-book/html/ch13.html#faking-id00043>, on preferring a fake to
//! stubs and mocks
//! Ref: <https://platform.claude.com/docs/en/build-with-claude/streaming>, on the events of a
//! streamed answer

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The signature of the fake's narrations: protobuf in base64 that holds only the mark of a
/// narration.
pub const NARRATION_SIGNATURE: &str = "Eg0KC0IJbmFycmF0aW9u";

/// The fake, which answers each request on a thread of its own. The thread that waits for
/// requests outlives the check, until the process ends.
pub struct FakeApi {
    /// The address to give Claude Code in `ANTHROPIC_BASE_URL`.
    pub url: String,
    errors: Receiver<String>,
}

impl FakeApi {
    /// Starts the fake on a free port, with the classifier answering after `classifier_delay`,
    /// and the slow reply ending once `release` exists.
    pub fn start(classifier_delay: Duration, release: PathBuf) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|error| format!("cannot start the fake API: {error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("cannot read the fake API's port: {error}"))?
            .port();
        let (sender, errors) = mpsc::channel();
        thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                let (sender, release) = (sender.clone(), release.clone());
                thread::spawn(move || answer(&stream, classifier_delay, &release, &sender));
            }
        });
        Ok(FakeApi {
            url: format!("http://127.0.0.1:{port}"),
            errors,
        })
    }

    /// Fails with each request that no rule covered.
    pub fn all_covered(&self) -> Result<(), String> {
        let errors: Vec<String> = self.errors.try_iter().collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

/// The count of the calls the fake made, which gives each call an id of its own across
/// requests, since a subagent's turn is a request of its own, whose calls Claude Code tells
/// apart from its parent's by their ids.
static CALLS: AtomicU64 = AtomicU64::new(0);

/// Answers the request on `stream` by its rule, or with an error that `errors` gets.
fn answer(stream: &TcpStream, classifier_delay: Duration, release: &Path, errors: &Sender<String>) {
    let result = read_request(stream).and_then(|(start, body)| {
        if start.starts_with("HEAD /api/hello ") {
            return write(stream, "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
        if !start.starts_with("POST /v1/messages") {
            return Err(format!("Claude Code sent {start}, which no rule of the fake covers"));
        }
        let request: Value = serde_json::from_slice(&body)
            .map_err(|error| format!("a call's body is no JSON: {error}"))?;
        let (blocks, stop_reason) = reply(&request, classifier_delay)?;
        let message = message(&blocks, stop_reason);
        if request["stream"] == true {
            write(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )?;
            for event in stream_events(&message, &blocks) {
                if event["type"] == "content_block_stop" && is_slow(&blocks) {
                    wait_for_release(release);
                }
                let name = event["type"].as_str().unwrap_or_default();
                write(stream, &format!("event: {name}\ndata: {event}\n\n"))?;
            }
            Ok(())
        } else {
            let body = message.to_string();
            write(
                stream,
                &format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ),
            )
        }
    });
    if let Err(error) = result {
        let _ = errors.send(error);
        let _ = write(
            stream,
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
    }
}

/// The content blocks of Claude's reply to `request`, by the rules of the module's doc, and
/// why Claude stopped.
fn reply(
    request: &Value,
    classifier_delay: Duration,
) -> Result<(Vec<Value>, &'static str), String> {
    let is_classifier = request["stop_sequences"]
        .as_array()
        .is_some_and(|stops| stops.contains(&json!("</severity>")));
    if is_classifier {
        thread::sleep(classifier_delay);
        return Ok((
            vec![json!({"type": "text", "text": "<severity>5"})],
            "stop_sequence",
        ));
    }
    let hands_back = request["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|tool| tool["name"] == "SubagentHandback"));
    let messages = request["messages"].as_array().cloned().unwrap_or_default();
    // Claude Code can add a system message after the user's
    let last = messages.iter().rfind(|message| message["role"] == "user");
    let blocks = match &last.map(|last| &last["content"]) {
        Some(Value::Array(blocks)) => blocks.clone(),
        Some(text @ Value::String(_)) => vec![json!({"type": "text", "text": text})],
        _ => Vec::new(),
    };
    let texts: Vec<&str> = blocks
        .iter()
        .filter_map(|block| block["text"].as_str())
        .collect();
    let request = |prefix: &str, suffix: &str| {
        (texts.iter()).find_map(|text| text.trim().strip_prefix(prefix)?.strip_suffix(suffix))
    };
    let id = format!("toolu_fake_{}", CALLS.fetch_add(1, Ordering::Relaxed));
    if let Some(agent) = request("Resume ", " with SendMessage") {
        let input = json!({"to": agent, "summary": "Reply ok", "message": "Reply ok"});
        let call = json!({"type": "tool_use", "id": id, "name": "SendMessage", "input": input});
        return Ok((vec![call], "tool_use"));
    }
    if let Some(task_id) = request("Stop ", " with TaskStop") {
        let call = json!({"type": "tool_use", "id": id, "name": "TaskStop", "input": {"task_id": task_id}});
        return Ok((vec![call], "tool_use"));
    }
    let subagent = (request("", " in a subagent").map(|prompt| (prompt, false)))
        .or_else(|| request("", " in a background subagent").map(|prompt| (prompt, true)));
    if let Some((prompt, is_backgrounded)) = subagent {
        let input = json!({
            "description": prompt,
            "prompt": prompt,
            "subagent_type": "general-purpose",
            "run_in_background": is_backgrounded,
        });
        let call = json!({"type": "tool_use", "id": id, "name": "Agent", "input": input});
        return Ok((vec![call], "tool_use"));
    }
    if let Some(command) = request("Run ", " with Bash") {
        let mut input = json!({"command": command, "description": format!("Run {command}")});
        if let Some(command) = command.strip_suffix(" in the background") {
            input = json!({
                "command": command,
                "description": format!("Run {command}"),
                "run_in_background": true,
            });
        }
        let call = json!({"type": "tool_use", "id": id, "name": "Bash", "input": input});
        return Ok((vec![call], "tool_use"));
    }
    // Claude Code joins messages that waited together into one, a line each
    let says = |words: &str| {
        (texts.iter()).any(|text| text.trim().lines().all(|line| line.trim() == words))
    };
    if says("Narrate ok") {
        let narration =
            json!({"type": "thinking", "thinking": "ok\n\n", "signature": NARRATION_SIGNATURE});
        let text = json!({"type": "text", "text": "done"});
        return Ok((vec![narration, text], "end_turn"));
    }
    if says("Reply slowly") {
        return Ok((
            vec![json!({"type": "text", "text": SLOW_REPLY})],
            "end_turn",
        ));
    }
    let says_ok = says("Reply ok");
    // A message sent to a subagent comes inside a block that names its sender
    let is_sent_ok = texts.iter().any(|text| text.contains("Reply ok"));
    let has_result = blocks.iter().any(|block| block["type"] == "tool_result");
    if hands_back && (is_sent_ok || has_result) {
        let call = json!({"type": "tool_use", "id": id, "name": "SubagentHandback", "input": {"message": "ok"}});
        return Ok((vec![call], "tool_use"));
    }
    let is_notification = texts
        .iter()
        .any(|text| text.contains("<task-notification>") || text.contains("<agent-message "));
    if says_ok || has_result || is_notification {
        return Ok((vec![json!({"type": "text", "text": "ok"})], "end_turn"));
    }
    Err(format!(
        "Claude Code made a call that no rule of the fake covers, after {texts:?}"
    ))
}

/// The text of the reply to `Reply slowly`, which the fake streams, then holds until the check
/// releases it, so the check can act while Claude writes.
pub const SLOW_REPLY: &str = "slowly";

/// Waits until `release` exists, or `SLOW_REPLY_LIMIT` passed, so a slow reply ends without a
/// release too, as when a check interrupts it or a person types `Reply slowly` to the fake
/// Claude Code.
pub fn wait_for_release(release: &Path) {
    let start = Instant::now();
    while !release.exists() && start.elapsed() < SLOW_REPLY_LIMIT {
        thread::sleep(Duration::from_millis(10));
    }
}
const SLOW_REPLY_LIMIT: Duration = Duration::from_secs(3);

/// Whether `blocks` are the reply to `Reply slowly`.
fn is_slow(blocks: &[Value]) -> bool {
    matches!(blocks, [block] if block["text"] == SLOW_REPLY)
}

/// The reply of `blocks`, with an id of its own, since Claude Code takes the blocks of replies
/// with the same id for one message.
fn message(blocks: &[Value], stop_reason: &str) -> Value {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    json!({
        "id": format!("msg_fake_{count}"),
        "type": "message",
        "role": "assistant",
        "model": "fake",
        "content": blocks,
        "stop_reason": stop_reason,
        "stop_sequence": null,
        "usage": {"input_tokens": 1, "output_tokens": 1},
    })
}

/// The events that stream `message`, whose content blocks are `blocks`. Closing the connection
/// ends the response.
fn stream_events(message: &Value, blocks: &[Value]) -> Vec<Value> {
    let mut empty = message.clone();
    empty["content"] = json!([]);
    empty["stop_reason"] = Value::Null;
    let blocks = (blocks.iter().enumerate()).flat_map(|(index, block)| block_events(index, block));
    [json!({"type": "message_start", "message": empty})]
        .into_iter()
        .chain(blocks)
        .chain([
            json!({
                "type": "message_delta",
                "delta": {"stop_reason": message["stop_reason"], "stop_sequence": null},
                "usage": {"output_tokens": 1},
            }),
            json!({"type": "message_stop"}),
        ])
        .collect()
}

/// The events that stream `block`, the content block at `index`: the block starts empty, and
/// its deltas fill it.
fn block_events(index: usize, block: &Value) -> Vec<Value> {
    let (start, deltas) = match block["type"].as_str() {
        Some("tool_use") => {
            let mut start = block.clone();
            start["input"] = json!({});
            let delta =
                json!({"type": "input_json_delta", "partial_json": block["input"].to_string()});
            (start, vec![delta])
        }
        Some("thinking") => (
            json!({"type": "thinking", "thinking": "", "signature": ""}),
            vec![
                json!({"type": "thinking_delta", "thinking": block["thinking"]}),
                json!({"type": "signature_delta", "signature": block["signature"]}),
            ],
        ),
        _ => (
            json!({"type": "text", "text": ""}),
            vec![json!({"type": "text_delta", "text": block["text"]})],
        ),
    };
    let deltas = (deltas.into_iter())
        .map(|delta| json!({"type": "content_block_delta", "index": index, "delta": delta}));
    [json!({"type": "content_block_start", "index": index, "content_block": start})]
        .into_iter()
        .chain(deltas)
        .chain([json!({"type": "content_block_stop", "index": index})])
        .collect()
}

/// The first line of the HTTP request on `stream`, like `POST /v1/messages HTTP/1.1`, and its
/// body.
fn read_request(stream: &TcpStream) -> Result<(String, Vec<u8>), String> {
    let mut reader = BufReader::new(stream);
    let mut start = String::new();
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|error| format!("cannot read a request: {error}"))?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if start.is_empty() {
            start = line.to_string();
        } else if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    reader
        .read_exact(&mut body)
        .map_err(|error| format!("cannot read a request's body: {error}"))?;
    Ok((start, body))
}

fn write(mut stream: &TcpStream, response: &str) -> Result<(), String> {
    stream
        .write_all(response.as_bytes())
        .map_err(|error| format!("cannot answer a request: {error}"))
}
