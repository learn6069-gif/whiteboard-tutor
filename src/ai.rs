//! Blocking client for OpenAI-compatible text chat completions and text-to-speech.
//! Every call is meant to run on a worker thread.

use crate::config::Config;
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// A chat message. Content is plain text only: this app never uploads images.
#[derive(Clone, Debug)]
pub struct Msg {
    pub role: &'static str,
    pub text: String,
}

impl Msg {
    pub fn system(t: impl Into<String>) -> Self {
        Msg { role: "system", text: t.into() }
    }
    pub fn user_text(t: impl Into<String>) -> Self {
        Msg { role: "user", text: t.into() }
    }
    pub fn assistant(t: impl Into<String>) -> Self {
        Msg { role: "assistant", text: t.into() }
    }
}

fn client(timeout: Duration) -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(20))
        .build()?)
}

pub fn build_chat_body(cfg: &Config, msgs: &[Msg], json_mode: bool) -> Value {
    let messages: Vec<Value> = msgs.iter().map(|m| json!({"role": m.role, "content": m.text})).collect();
    let mut body = json!({"model": cfg.chat_model, "messages": messages});
    if json_mode && cfg.json_mode {
        body["response_format"] = json!({"type": "json_object"});
    }
    body
}

fn api_error(status: reqwest::StatusCode, text: &str) -> anyhow::Error {
    let msg = serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .or_else(|| v.pointer("/error"))
                .or_else(|| v.pointer("/message"))
                .and_then(|m| m.as_str().map(str::to_string))
        })
        .unwrap_or_else(|| text.chars().take(300).collect());
    let hint = match status.as_u16() {
        503 if msg.to_ascii_lowercase().contains("safety screening") => {
            " (your API provider's safety checker is down; retry later, or use another provider or a local model such as Ollama)"
        }
        401 | 403 => " (check your API key in Settings)",
        404 => " (check the base URL and model name in Settings)",
        429 => " (rate limited or out of quota)",
        502..=504 => " (the server is temporarily unavailable — wait a moment and try again)",
        _ => "",
    };
    anyhow!("API error {}: {}{}", status.as_u16(), msg, hint)
}

pub fn parse_chat_response(text: &str) -> Result<String> {
    let v: Value = serde_json::from_str(text).map_err(|_| anyhow!("unexpected reply from server: {}", text.chars().take(200).collect::<String>()))?;
    let content = v.pointer("/choices/0/message/content");
    match content {
        Some(Value::String(s)) => Ok(s.clone()),
        // Some servers return content parts.
        Some(Value::Array(a)) => Ok(a
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("")),
        _ => bail!("the model returned no content"),
    }
}

/// Wait, but give up early if the student pressed Stop.
fn pause(seconds: u64, cancel: &AtomicBool) -> Result<()> {
    for _ in 0..seconds * 10 {
        if cancel.load(Ordering::Relaxed) {
            bail!("stopped");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Stream an OpenAI-compatible chat completion. `on_delta` is called as each text
/// fragment arrives; the returned string is the exact concatenation of those fragments.
/// A temporarily unavailable server (502/503/504) is retried before anything is streamed.
pub fn chat_stream<F>(cfg: &Config, msgs: &[Msg], json_mode: bool, cancel: &AtomicBool, mut on_delta: F) -> Result<String>
where
    F: FnMut(&str),
{
    if !cfg.is_ready() {
        bail!("no API key set — open Settings and add one");
    }
    let url = format!("{}/chat/completions", cfg.base_url.trim().trim_end_matches('/'));
    let mut json_mode = json_mode && cfg.json_mode;
    let key = cfg.effective_key();
    let delays = [2u64, 5, 10];
    let mut attempt = 0;
    let resp = loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("stopped");
        }
        let mut body = build_chat_body(cfg, msgs, json_mode);
        body["stream"] = Value::Bool(true);
        let mut req = client(Duration::from_secs(240))?.post(&url).json(&body);
        if !key.is_empty() {
            req = req.bearer_auth(&key);
        }
        let resp = req.send().map_err(|e| anyhow!("could not reach the API: {e}"))?;
        let status = resp.status();
        if status.is_success() {
            break resp;
        }
        let text = resp.text().unwrap_or_default();
        if matches!(status.as_u16(), 502..=504) && attempt < delays.len() {
            pause(delays[attempt], cancel)?;
            attempt += 1;
            continue;
        }
        if json_mode && status.as_u16() == 400 && text.contains("response_format") {
            json_mode = false;
            continue;
        }
        // Some OpenAI-compatible servers do not implement SSE. Fall back to a
        // normal completion only when the server explicitly rejects streaming.
        if status.as_u16() == 400 && text.to_ascii_lowercase().contains("stream") {
            let whole = chat_once(cfg, msgs, json_mode)?;
            on_delta(&whole);
            return Ok(whole);
        }
        return Err(api_error(status, &text));
    };
    let content_type = resp.headers().get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    if !content_type.contains("text/event-stream") {
        let text = resp.text()?;
        let whole = parse_chat_response(&text)?;
        if !whole.is_empty() { on_delta(&whole); }
        return Ok(whole);
    }

    let mut reader = BufReader::new(resp);
    let mut line = String::new();
    let mut output = String::new();
    loop {
        if cancel.load(Ordering::Relaxed) { bail!("stopped"); }
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 { break; }
        let data = line.trim_end_matches(|c| c == '\r' || c == '\n');
        let Some(payload) = data.strip_prefix("data:") else { continue };
        let payload = payload.trim();
        if payload == "[DONE]" { break; }
        if payload.is_empty() { continue; }
        let value: Value = match serde_json::from_str(payload) {
            Ok(v) => v,
            Err(_) => continue, // Ignore keep-alives or malformed intermediary frames.
        };
        if let Some(message) = value.pointer("/error/message").and_then(Value::as_str) {
            bail!("streaming API error: {message}");
        }
        let delta = value.pointer("/choices/0/delta/content");
        let fragment = match delta {
            Some(Value::String(t)) => t.clone(),
            Some(Value::Array(parts)) => parts.iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<String>(),
            _ => String::new(),
        };
        if !fragment.is_empty() {
            output.push_str(&fragment);
            on_delta(&fragment);
        }
    }
    if output.is_empty() { bail!("the model returned no streamed content"); }
    Ok(output)
}

pub fn chat(cfg: &Config, msgs: &[Msg], json_mode: bool) -> Result<String> {
    let delays = [3u64, 8, 15];
    let mut attempt = 0;
    loop {
        match chat_once(cfg, msgs, json_mode) {
            Err(e) if attempt < delays.len() && is_transient(&e.to_string()) => {
                std::thread::sleep(Duration::from_secs(delays[attempt]));
                attempt += 1;
            }
            other => return other,
        }
    }
}

fn is_transient(msg: &str) -> bool {
    ["API error 502", "API error 503", "API error 504"].iter().any(|p| msg.starts_with(p))
}

/// One chat-completion round trip.
fn chat_once(cfg: &Config, msgs: &[Msg], json_mode: bool) -> Result<String> {
    if !cfg.is_ready() {
        bail!("no API key set — open Settings and add one");
    }
    let url = format!("{}/chat/completions", cfg.base_url.trim().trim_end_matches('/'));
    let body = build_chat_body(cfg, msgs, json_mode);
    let key = cfg.effective_key();
    let mut req = client(Duration::from_secs(240))?.post(url).json(&body);
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }
    let resp = req.send().map_err(|e| anyhow!("could not reach the API: {e}"))?;
    let status = resp.status();
    let text = resp.text()?;
    if !status.is_success() {
        // Some servers reject response_format; retry once without it.
        if json_mode && cfg.json_mode && status.as_u16() == 400 && text.contains("response_format") {
            let mut c2 = cfg.clone();
            c2.json_mode = false;
            return chat_once(&c2, msgs, false);
        }
        return Err(api_error(status, &text));
    }
    parse_chat_response(&text)
}

/// Pull model ids out of a `GET /models` reply (OpenAI-style `data[].id`, also tolerates `models[].name`).
pub fn parse_models_response(text: &str) -> Result<Vec<String>> {
    let v: Value = serde_json::from_str(text).map_err(|_| anyhow!("unexpected reply from server: {}", text.chars().take(200).collect::<String>()))?;
    let arr = v
        .get("data")
        .or_else(|| v.get("models"))
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("the server did not return a model list"))?;
    let mut ids: Vec<String> = arr
        .iter()
        .filter_map(|m| m.get("id").or_else(|| m.get("name")).and_then(Value::as_str).map(str::to_string))
        .collect();
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        bail!("the server returned an empty model list");
    }
    Ok(ids)
}

/// Ask the server which models it offers (`GET {base_url}/models`).
pub fn list_models(cfg: &Config) -> Result<Vec<String>> {
    if !cfg.is_ready() {
        bail!("no API key set — add one first");
    }
    let url = format!("{}/models", cfg.base_url.trim().trim_end_matches('/'));
    let key = cfg.effective_key();
    let mut req = client(Duration::from_secs(30))?.get(url);
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }
    let resp = req.send().map_err(|e| anyhow!("could not reach the API: {e}"))?;
    let status = resp.status();
    let text = resp.text()?;
    if !status.is_success() {
        return Err(api_error(status, &text));
    }
    parse_models_response(&text)
}

/// Send a tiny prompt to the selected chat model to confirm it works.
pub fn test_model(cfg: &Config) -> Result<String> {
    let reply = chat(cfg, &[Msg::user_text("Reply with the single word: ok")], false)?;
    Ok(reply.trim().chars().take(80).collect())
}

/// Text-to-speech; returns mp3 bytes.
pub fn speak(cfg: &Config, text: &str) -> Result<Vec<u8>> {
    let (base, key) = cfg.tts_endpoint();
    if key.is_empty() && !cfg.is_local() {
        bail!("no API key set for speech");
    }
    let body = json!({
        "model": cfg.tts_model,
        "input": text,
        "voice": cfg.tts_voice,
        "response_format": "mp3",
        "speed": cfg.tts_speed.clamp(0.25, 4.0),
    });
    let mut req = client(Duration::from_secs(90))?.post(format!("{base}/audio/speech")).json(&body);
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }
    let resp = req.send().map_err(|e| anyhow!("could not reach the speech API: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(api_error(status, &resp.text().unwrap_or_default()));
    }
    Ok(resp.bytes()?.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// Tiny one-shot HTTP server that records the request and returns a canned response.
    fn mock(status: &str, body: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let status = status.to_string();
        let h = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 8192];
            loop {
                let n = s.read(&mut tmp).unwrap();
                buf.extend_from_slice(&tmp[..n]);
                let txt = String::from_utf8_lossy(&buf).to_string();
                if let Some(i) = txt.find("\r\n\r\n") {
                    let cl = txt[..i]
                        .lines()
                        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                        .unwrap_or(0);
                    if buf.len() >= i + 4 + cl {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            s.write_all(resp.as_bytes()).unwrap();
            String::from_utf8_lossy(&buf).to_string()
        });
        (format!("http://{addr}/v1"), h)
    }

    fn cfg(base: String) -> Config {
        Config { base_url: base, api_key: "sk-test".into(), ..Config::default() }
    }

    #[test]
    fn chat_sends_plain_text_only() {
        let (base, h) = mock("200 OK", r#"{"choices":[{"message":{"role":"assistant","content":"hello there"}}]}"#);
        let msgs = vec![Msg::system("sys"), Msg::user_text("what is this?")];
        let out = chat(&cfg(base), &msgs, true).unwrap();
        assert_eq!(out, "hello there");
        let req = h.join().unwrap();
        assert!(req.contains("POST /v1/chat/completions"));
        assert!(req.to_ascii_lowercase().contains("authorization: bearer sk-test"));
        assert!(req.contains(r#""content":"what is this?""#));
        assert!(!req.contains("image_url"));
        assert!(req.contains("json_object"));
    }

    #[test]
    fn stop_prevents_the_request() {
        let e = chat_stream(&cfg("http://127.0.0.1:1/v1".into()), &[Msg::user_text("hi")], false, &AtomicBool::new(true), |_| {});
        assert_eq!(e.unwrap_err().to_string(), "stopped");
    }

    #[test]
    fn api_errors_are_readable() {
        let (base, h) = mock("401 Unauthorized", r#"{"error":{"message":"Incorrect API key provided"}}"#);
        let e = chat(&cfg(base), &[Msg::user_text("hi")], false).unwrap_err().to_string();
        h.join().unwrap();
        assert!(e.contains("Incorrect API key") && e.contains("Settings"), "{e}");
    }

    #[test]
    fn tts_returns_bytes() {
        let (base, h) = mock("200 OK", "ID3fakeaudio");
        let out = speak(&cfg(base), "hello").unwrap();
        assert_eq!(out, b"ID3fakeaudio");
        assert!(h.join().unwrap().contains("POST /v1/audio/speech"));
    }

    #[test]
    fn models_are_listed_and_sorted() {
        let (base, h) = mock("200 OK", r#"{"data":[{"id":"gpt-4o"},{"id":"gpt-4o-mini"},{"id":"gpt-4o"}]}"#);
        let out = list_models(&cfg(base)).unwrap();
        assert_eq!(out, vec!["gpt-4o", "gpt-4o-mini"]);
        assert!(h.join().unwrap().contains("GET /v1/models"));
        assert!(parse_models_response("{}").is_err());
        assert_eq!(parse_models_response(r#"{"models":[{"name":"llama3.2-vision"}]}"#).unwrap(), vec!["llama3.2-vision"]);
    }

    #[test]
    fn content_parts_are_joined() {
        let t = r#"{"choices":[{"message":{"content":[{"type":"text","text":"a"},{"type":"text","text":"b"}]}}]}"#;
        assert_eq!(parse_chat_response(t).unwrap(), "ab");
        assert!(parse_chat_response("{}").is_err());
    }
}
