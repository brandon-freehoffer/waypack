//! Talks to model providers: streaming chat and listing models.

use std::io::{self, BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use ureq::tls::{RootCerts, TlsConfig};
use ureq::{Agent, Body, http::Response};

use crate::project::{Message, Role};
use crate::prompt::history;
use crate::settings::{Protocol, Provider};

const ANTHROPIC_VERSION: &str = "2026-10-21";
/// Anthropic requires a limit. This leaves room for long, reasoned replies.
const ANTHROPIC_MAX_TOKENS: u32 = 32_000;

/// How a reply ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Complete,
    /// The text so far is usable but not whole. Holds the reason.
    Incomplete(String),
}

/// Sends the conversation and calls `on_text` with each piece of the reply.
pub fn stream_chat(
    provider: &Provider,
    key: Option<&str>,
    system: &str,
    messages: &[Message],
    stop: &AtomicBool,
    mut on_text: impl FnMut(&str),
) -> Result<Outcome, String> {
    if provider.model.trim().is_empty() {
        return Err("Choose a model first.".to_owned());
    }
    let url = endpoint(
        provider,
        match provider.protocol {
            Protocol::ChatCompletions => "chat/completions",
            Protocol::AnthropicMessages => "messages",
        },
    )?;
    let agent = agent(&url);
    let mut request = agent.post(&url);
    for (name, value) in auth_headers(provider, key, &url)? {
        request = request.header(name, value);
    }
    let response = request
        .send_json(request_body(provider, system, messages))
        .map_err(|e| connection_error(provider, &e))?;
    let response = check_status(provider, response)?;

    let mut decoder = Decoder::new(provider.protocol);
    let mut reader = BufReader::new(response.into_body().into_reader());
    let result = read_events(&mut reader, |data| {
        if stop.load(Ordering::Relaxed) {
            return Ok(false);
        }
        if let Some(text) = decoder.event(data)? {
            on_text(&text);
        }
        Ok(!decoder.finished)
    });
    if stop.load(Ordering::Relaxed) {
        return Ok(Outcome::Incomplete("Stopped.".to_owned()));
    }
    match result {
        Err(ReadError::Provider(message)) => Err(format!("{}: {message}", provider.name)),
        Err(ReadError::Io(e)) if !decoder.answered() => {
            Err(format!("Lost the connection to {}: {e}", provider.name))
        }
        _ if !decoder.answered() => Err(format!(
            "{} closed the connection before the reply was finished.",
            provider.name
        )),
        _ => Ok(decoder.outcome()),
    }
}

/// Asks the provider which models the key can use.
pub fn list_models(provider: &Provider, key: Option<&str>) -> Result<Vec<String>, String> {
    let mut url = endpoint(provider, "models")?;
    if provider.protocol == Protocol::AnthropicMessages {
        url.push_str("?limit=1000");
    }
    let agent = agent(&url);
    let mut request = agent.get(&url);
    for (name, value) in auth_headers(provider, key, &url)? {
        request = request.header(name, value);
    }
    let response = request.call().map_err(|e| connection_error(provider, &e))?;
    let body: Value = check_status(provider, response)?
        .body_mut()
        .read_json()
        .map_err(|e| {
            format!(
                "{} sent a model list Waypack can't read: {e}",
                provider.name
            )
        })?;
    let mut models: Vec<String> = body["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["id"].as_str())
        .map(str::to_owned)
        .collect();
    if models.is_empty() {
        return Err(format!("{} returned no models.", provider.name));
    }
    models.sort();
    models.dedup();
    Ok(models)
}

pub fn request_body(provider: &Provider, system: &str, messages: &[Message]) -> Value {
    let mut turns: Vec<Value> = history(messages)
        .map(|m| {
            let role = match m.role {
                Role::User => "user",
                Role::Assistant => "assistant",
            };
            json!({ "role": role, "content": m.content })
        })
        .collect();
    let model = provider.model.trim();
    match provider.protocol {
        Protocol::ChatCompletions => {
            turns.insert(0, json!({ "role": "system", "content": system }));
            json!({ "model": model, "messages": turns, "stream": true })
        }
        Protocol::AnthropicMessages => json!({
            "model": model,
            "system": system,
            "messages": turns,
            "max_tokens": ANTHROPIC_MAX_TOKENS,
            "stream": true,
        }),
    }
}

fn endpoint(provider: &Provider, path: &str) -> Result<String, String> {
    let base = provider.base_url.trim().trim_end_matches('/');
    if !base.starts_with("https://") && !base.starts_with("http://") {
        return Err(format!(
            "The address for {} must start with https://.",
            provider.name
        ));
    }
    Ok(format!("{base}/{path}"))
}

fn auth_headers(
    provider: &Provider,
    key: Option<&str>,
    url: &str,
) -> Result<Vec<(&'static str, String)>, String> {
    let mut headers = Vec::new();
    if provider.protocol == Protocol::AnthropicMessages {
        headers.push(("anthropic-version", ANTHROPIC_VERSION.to_owned()));
    }
    let Some(key) = key else {
        if provider.is_built_in() {
            return Err(format!("Add your {} API key in Settings.", provider.name));
        }
        return Ok(headers);
    };
    if !url.starts_with("https://") && !is_loopback(url) {
        return Err(format!(
            "{} uses http://, which would expose your API key. Use https:// or remove the key.",
            provider.name
        ));
    }
    if key.chars().any(|c| !c.is_ascii_graphic()) {
        return Err(format!(
            "The API key for {} contains a space or an unexpected character. Paste it again.",
            provider.name
        ));
    }
    headers.push(match provider.protocol {
        Protocol::ChatCompletions => ("authorization", format!("Bearer {key}")),
        Protocol::AnthropicMessages => ("x-api-key", key.to_owned()),
    });
    Ok(headers)
}

fn is_loopback(url: &str) -> bool {
    url.parse::<ureq::http::Uri>().is_ok_and(|uri| {
        let host = uri.host().unwrap_or("").trim_matches(['[', ']']);
        host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

fn agent(url: &str) -> Agent {
    let mut config = Agent::config_builder()
        // Statuses are handled here, to show the provider's own message.
        .http_status_as_error(false)
        // Following a redirect could hand the key to another server.
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_connect(Some(Duration::from_secs(20)))
        // Reasoning models can stay silent for minutes before the first word.
        .timeout_per_read(Some(Duration::from_secs(600)))
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        );
    if is_loopback(url) {
        config = config.proxy(None);
    }
    config.build().into()
}

fn connection_error(provider: &Provider, error: &ureq::Error) -> String {
    format!("Could not reach {}: {error}", provider.name)
}

fn check_status(
    provider: &Provider,
    mut response: Response<Body>,
) -> Result<Response<Body>, String> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let mut text = String::new();
    let _ = response
        .body_mut()
        .as_reader()
        .take(64 * 1024)
        .read_to_string(&mut text);
    let detail = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| error_message(&v))
        .unwrap_or_else(|| match text.trim() {
            // A web page says nothing useful in an error message.
            page if page.starts_with('<') => String::new(),
            text => text.chars().take(300).collect(),
        });
    let hint = match status.as_u16() {
        401 | 403 => " Check the API key in Settings.",
        404 => " Check the model name and address.",
        413 => " The project may be too big for this model.",
        429 => " You may be out of credit or sending too fast.",
        300..=399 => " The address in Settings redirects somewhere else.",
        _ => "",
    };
    let detail = if detail.is_empty() {
        String::new()
    } else {
        format!(": {detail}")
    };
    Err(format!(
        "{} answered with error {}{detail}{}{hint}",
        provider.name,
        status.as_u16(),
        if detail.ends_with(['.', '!', '?']) {
            ""
        } else {
            "."
        }
    ))
}

/// Finds the message in the error shapes providers use.
fn error_message(value: &Value) -> Option<String> {
    let error = value.get("error").filter(|e| !e.is_null())?;
    error
        .as_str()
        .or_else(|| error["message"].as_str())
        .map(str::to_owned)
        .or_else(|| Some(error.to_string()))
}

#[derive(Debug)]
enum ReadError {
    Io(io::Error),
    Provider(String),
}

/// Reads server-sent events and calls `on_data` until it returns `false`.
fn read_events(
    reader: &mut impl BufRead,
    mut on_data: impl FnMut(&str) -> Result<bool, ReadError>,
) -> Result<(), ReadError> {
    let mut data = String::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line).map_err(ReadError::Io)?;
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\n', '\r']);
        if text.is_empty() {
            // A blank line, or the end of the stream, completes the event.
            if !data.is_empty() && !on_data(&data)? {
                return Ok(());
            }
            data.clear();
        } else if let Some(value) = text.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(value.strip_prefix(' ').unwrap_or(value));
        }
        if read == 0 {
            return Ok(());
        }
    }
}

struct Decoder {
    protocol: Protocol,
    /// The provider said the stream is over.
    finished: bool,
    stop_reason: Option<String>,
}

impl Decoder {
    fn new(protocol: Protocol) -> Self {
        Self {
            protocol,
            finished: false,
            stop_reason: None,
        }
    }

    fn event(&mut self, data: &str) -> Result<Option<String>, ReadError> {
        if data.trim() == "[DONE]" {
            self.finished = true;
            return Ok(None);
        }
        let value: Value = serde_json::from_str(data)
            .map_err(|e| ReadError::Provider(format!("sent a reply Waypack can't read ({e})")))?;
        if let Some(message) = error_message(&value) {
            return Err(ReadError::Provider(message));
        }
        let (text, reason) = match self.protocol {
            Protocol::ChatCompletions => {
                let choice = &value["choices"][0];
                (&choice["delta"]["content"], &choice["finish_reason"])
            }
            Protocol::AnthropicMessages => {
                self.finished = value["type"] == "message_stop";
                (&value["delta"]["text"], &value["delta"]["stop_reason"])
            }
        };
        if let Some(reason) = reason.as_str() {
            self.stop_reason = Some(reason.to_owned());
        }
        Ok(text.as_str().filter(|t| !t.is_empty()).map(str::to_owned))
    }

    /// Whether the reply reached its end, as opposed to the connection dying.
    fn answered(&self) -> bool {
        self.finished || self.stop_reason.is_some()
    }

    fn outcome(&self) -> Outcome {
        let notice = match self.stop_reason.as_deref() {
            Some("length" | "max_tokens" | "model_context_window_exceeded") => {
                "The reply was cut off because it reached the length limit."
            }
            Some("content_filter" | "refusal") => "The provider stopped this reply.",
            _ => return Outcome::Complete,
        };
        Outcome::Incomplete(notice.to_owned())
    }
}
