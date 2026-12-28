//! Runs the provider code against a small local server.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use serde_json::Value;
use waypack::project::Message;
use waypack::provider::{Outcome, list_models, stream_chat};
use waypack::settings::{Protocol, Provider};

/// Answers one request with `response` and returns what was received.
fn serve(response: String) -> (String, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            let n = stream.read(&mut buffer).unwrap();
            request.extend_from_slice(&buffer[..n]);
            let text = String::from_utf8_lossy(&request).to_lowercase();
            if let Some((head, _)) = text.split_once("\r\n\r\n") {
                let length = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .map_or(0, |v| v.trim().parse::<usize>().unwrap());
                if request.len() >= head.len() + 4 + length {
                    break;
                }
            }
            assert!(n > 0, "request ended early");
        }
        // Small pieces, so characters and events are split across reads.
        for piece in response.as_bytes().chunks(7) {
            if stream
                .write_all(piece)
                .and_then(|()| stream.flush())
                .is_err()
            {
                break;
            }
        }
        String::from_utf8(request).unwrap()
    });
    (address, handle)
}

fn http(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{body}"
    )
}

fn provider(id: &str, base_url: String) -> Provider {
    let mut provider = Provider::built_in()
        .into_iter()
        .find(|p| p.id == id)
        .unwrap();
    provider.base_url = base_url;
    provider
}

fn ask(provider: &Provider) -> (Result<Outcome, String>, String) {
    let messages = [
        Message::user("Hi"),
        Message::assistant("Hello", "Grok (xAI)", "grok"),
        Message::assistant("", "OpenAI", "failed"),
        Message::user("Again"),
    ];
    let mut text = String::new();
    let result = stream_chat(
        provider,
        Some("secret"),
        "SYSTEM",
        &messages,
        &AtomicBool::new(false),
        |t| text.push_str(t),
    );
    (result, text)
}

fn json_body(request: &str) -> Value {
    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
}

const CHAT_STREAM: &str = concat!(
    ": keep-alive\n\n",
    "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":null,\"reasoning_content\":\"hmm\"}}]}\n\n",
    "data: {\"choices\":[{\"delta\":{\"content\":\"Blåbær \"}}]}\r\n\r\n",
    "data: {\"choices\":[{\"delta\":{\"content\":\"🫐\"},\"finish_reason\":null}]}\n\n",
    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: {\"choices\":[],\"usage\":{\"total_tokens\":9}}\n\n",
    "data: [DONE]\n\n",
);

#[test]
fn chat_completions_providers_stream() {
    for id in ["openai", "deepseek", "xai"] {
        let (url, server) = serve(http("200 OK", CHAT_STREAM));
        let provider = provider(id, format!("{url}/v1/"));
        let (result, text) = ask(&provider);
        assert_eq!(result, Ok(Outcome::Complete));
        assert_eq!(text, "Blåbær 🫐");

        let request = server.join().unwrap();
        assert!(request.starts_with("POST /v1/chat/completions HTTP/1.1"));
        assert!(request.contains("Bearer secret"));
        let body = json_body(&request);
        assert_eq!(body["model"], provider.model.as_str());
        let roles: Vec<_> = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, ["system", "user", "assistant", "user"]);
    }
}

#[test]
fn anthropic_streams() {
    let stream = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"content\":[],\"stop_reason\":null}}\n\n",
        "event: ping\ndata: {\"type\":\"ping\"}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"hmm\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello\"}}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"max_tokens\"}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );
    let (url, server) = serve(http("200 OK", stream));
    let provider = provider("anthropic", url);
    assert_eq!(provider.protocol, Protocol::AnthropicMessages);
    let (result, text) = ask(&provider);
    assert_eq!(text, "Hello");
    assert!(matches!(result, Ok(Outcome::Incomplete(m)) if m.contains("length limit")));

    let request = server.join().unwrap();
    assert!(request.starts_with("POST /messages "));
    assert!(request.contains("x-api-key: secret"));
    assert!(request.contains("anthropic-version: "));
    let body = json_body(&request);
    assert_eq!(body["system"], "SYSTEM");
    assert_eq!(body["messages"][0]["role"], "user");
}

#[test]
fn failures_are_explained() {
    let cases = [
        (
            http("401 Unauthorized", "{\"error\":{\"message\":\"Bad key\"}}"),
            "Bad key. Check the API key",
        ),
        (
            http("429 Too Many Requests", "{\"error\":\"slow down\"}"),
            "slow down",
        ),
        (http("500 Oops", "<html>"), "error 500."),
        (
            http(
                "200 OK",
                "data: {\"error\":{\"message\":\"Overloaded\"}}\n\n",
            ),
            "Overloaded",
        ),
        (
            http(
                "200 OK",
                "data: {\"choices\":[{\"delta\":{\"content\":\"par\"}}]}\n\n",
            ),
            "before the reply was finished",
        ),
    ];
    for (response, expected) in cases {
        let (url, server) = serve(response);
        let error = ask(&provider("openai", url)).0.unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert!(!error.contains("secret"), "{error}");
        server.join().unwrap();
    }
}

#[test]
fn redirects_never_carry_the_key_elsewhere() {
    let (url, server) = serve(
        "HTTP/1.1 307 Temporary Redirect\r\nlocation: http://127.0.0.1:9/\r\ncontent-length: 0\r\n\r\n"
            .into(),
    );
    let error = ask(&provider("anthropic", url)).0.unwrap_err();
    assert!(error.contains("307"), "{error}");
    server.join().unwrap();
}

#[test]
fn keys_are_not_sent_unencrypted() {
    let error = ask(&provider("openai", "http://192.0.2.1/v1".into()))
        .0
        .unwrap_err();
    assert!(error.contains("expose your API key"), "{error}");
    let error = ask(&provider("openai", "http://localhost.example.com".into()))
        .0
        .unwrap_err();
    assert!(error.contains("expose your API key"), "{error}");
}

#[test]
fn a_reply_can_be_stopped() {
    let (url, server) = serve(http("200 OK", CHAT_STREAM));
    let stop = AtomicBool::new(false);
    let mut text = String::new();
    let result = stream_chat(
        &provider("openai", url),
        Some("secret"),
        "",
        &[Message::user("Hi")],
        &stop,
        |t| {
            text.push_str(t);
            stop.store(true, Ordering::Relaxed);
        },
    );
    assert_eq!(result, Ok(Outcome::Incomplete("Stopped.".into())));
    assert_eq!(text, "Blåbær ");
    server.join().unwrap();
}

#[test]
fn models_are_listed() {
    let body = r#"{"data":[{"id":"b"},{"id":"a"},{"id":"b"}]}"#;
    let (url, server) = serve(http("200 OK", body));
    let models = list_models(&provider("deepseek", url), Some("secret")).unwrap();
    assert_eq!(models, ["a", "b"]);
    assert!(server.join().unwrap().starts_with("GET /models "));
}

#[test]
fn local_providers_need_no_key() {
    let (url, server) = serve(http("200 OK", r#"{"data":[{"id":"llama"}]}"#));
    let mut local = Provider::custom("custom-1".into());
    local.base_url = url;
    assert_eq!(list_models(&local, None).unwrap(), ["llama"]);
    assert!(
        !server
            .join()
            .unwrap()
            .to_lowercase()
            .contains("authorization")
    );

    let error = list_models(&provider("openai", local.base_url), None).unwrap_err();
    assert!(error.contains("API key in Settings"), "{error}");
}
