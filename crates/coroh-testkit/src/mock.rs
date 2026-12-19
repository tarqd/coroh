//! A stand-in for the Anthropic Messages API, so the real `claude` binary can
//! run in tests with a dummy key (`ANTHROPIC_BASE_URL` points here).
//!
//! Plain HTTP/1.1 on 127.0.0.1, one thread per connection, `Connection:
//! close` on every reply. `POST /v1/messages` answers from a script (a
//! closure over the request); streaming requests get SSE, others JSON.
//! Anything else gets a harmless empty answer. Every request is recorded.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// What the "model" says.
#[derive(Clone, Debug)]
pub enum Reply {
    Text(String),
    /// Ask to run a tool; Claude runs it and sends the result next turn.
    ToolUse { name: String, input: Value },
}

#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub body: Value,
}

impl Request {
    pub fn is_messages(&self) -> bool {
        self.method == "POST" && self.path.starts_with("/v1/messages") && !self.path.contains("count_tokens")
    }

    /// Text of the last `user` turn (the request also carries `system` role
    /// entries among the messages; those are skipped).
    pub fn last_user_text(&self) -> String {
        let Some(m) = self.body["messages"].as_array().and_then(|ms| ms.iter().rev().find(|m| m["role"] == "user")) else {
            return String::new();
        };
        content_text(&m["content"])
    }

    /// Whether the last user turn carries a tool result.
    pub fn has_tool_result(&self) -> bool {
        self.body["messages"]
            .as_array()
            .and_then(|ms| ms.iter().rev().find(|m| m["role"] == "user"))
            .and_then(|m| m["content"].as_array())
            .is_some_and(|c| c.iter().any(|b| b["type"] == "tool_result"))
    }

    pub fn wants_stream(&self) -> bool {
        self.body["stream"].as_bool().unwrap_or(false)
    }

    /// Requests with tools are the main conversation; side requests (titles,
    /// summaries) come without.
    pub fn has_tools(&self) -> bool {
        self.body["tools"].as_array().is_some_and(|t| !t.is_empty())
    }
}

fn content_text(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| match b["type"].as_str() {
                Some("text") => b["text"].as_str().map(str::to_owned),
                Some("tool_result") => Some(content_text(&b["content"])),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

type Script = dyn Fn(&Request) -> Reply + Send + Sync;

pub struct MockApi {
    url: String,
    log: Arc<Mutex<Vec<Request>>>,
}

impl MockApi {
    /// Start serving; `script` picks the reply to each messages request.
    pub fn start(script: impl Fn(&Request) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock api");
        let url = format!("http://{}", listener.local_addr().expect("addr"));
        let log = Arc::new(Mutex::new(Vec::new()));
        let script: Arc<Script> = Arc::new(script);
        let l = log.clone();
        std::thread::Builder::new()
            .name("mock-api".into())
            .spawn(move || {
                for conn in listener.incoming().flatten() {
                    let (log, script) = (l.clone(), script.clone());
                    std::thread::spawn(move || {
                        let _ = serve(conn, &log, &*script);
                    });
                }
            })
            .expect("mock thread");
        Self { url, log }
    }

    /// `ANTHROPIC_BASE_URL`.
    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn requests(&self) -> Vec<Request> {
        self.log.lock().unwrap().clone()
    }

    /// The first recorded messages request matching `pred`, waiting up to
    /// `timeout`.
    pub fn wait_for(&self, timeout: Duration, pred: impl Fn(&Request) -> bool) -> Option<Request> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(r) = self.requests().into_iter().find(|r| r.is_messages() && pred(r)) {
                return Some(r);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn serve(conn: TcpStream, log: &Mutex<Vec<Request>>, script: &Script) -> std::io::Result<()> {
    conn.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut r = BufReader::new(conn.try_clone()?);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let (mut len, mut chunked) = (0usize, false);
    loop {
        let mut h = String::new();
        if r.read_line(&mut h)? == 0 || h == "\r\n" || h == "\n" {
            break;
        }
        let (k, v) = h.split_once(':').unwrap_or((&h, ""));
        match k.trim().to_ascii_lowercase().as_str() {
            "content-length" => len = v.trim().parse().unwrap_or(0),
            "transfer-encoding" => chunked = v.to_ascii_lowercase().contains("chunked"),
            _ => {}
        }
    }
    let mut body = Vec::new();
    if chunked {
        loop {
            let mut sz = String::new();
            r.read_line(&mut sz)?;
            let n = usize::from_str_radix(sz.trim().split(';').next().unwrap_or("0"), 16).unwrap_or(0);
            let mut chunk = vec![0; n + 2];
            r.read_exact(&mut chunk)?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
    } else {
        body.resize(len, 0);
        r.read_exact(&mut body)?;
    }
    let req = Request { method, path, body: serde_json::from_slice(&body).unwrap_or(Value::Null) };
    log.lock().unwrap().push(req.clone());

    let mut w = conn;
    if !req.is_messages() {
        let b = if req.path.contains("count_tokens") { json!({"input_tokens": 10}) } else { json!({"data": [], "has_more": false}) };
        return respond_json(&mut w, &b);
    }
    let reply = script(&req);
    let model = req.body["model"].as_str().unwrap_or("claude-mock").to_owned();
    if !req.wants_stream() {
        let content = match &reply {
            Reply::Text(t) => json!([{"type": "text", "text": t}]),
            Reply::ToolUse { name, input } => json!([{"type": "tool_use", "id": "toolu_mock", "name": name, "input": input}]),
        };
        let stop = if matches!(reply, Reply::ToolUse { .. }) { "tool_use" } else { "end_turn" };
        return respond_json(
            &mut w,
            &json!({"id": "msg_mock", "type": "message", "role": "assistant", "model": model, "content": content,
                    "stop_reason": stop, "stop_sequence": null, "usage": {"input_tokens": 1, "output_tokens": 1}}),
        );
    }
    write!(w, "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\nconnection: close\r\n\r\n")?;
    let mut ev = |name: &str, data: Value| write!(w, "event: {name}\ndata: {data}\n\n");
    ev(
        "message_start",
        json!({"type": "message_start", "message": {"id": "msg_mock", "type": "message", "role": "assistant", "model": model,
               "content": [], "stop_reason": null, "stop_sequence": null, "usage": {"input_tokens": 1, "output_tokens": 1}}}),
    )?;
    let stop = match &reply {
        Reply::Text(t) => {
            ev("content_block_start", json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}))?;
            ev("content_block_delta", json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": t}}))?;
            "end_turn"
        }
        Reply::ToolUse { name, input } => {
            ev(
                "content_block_start",
                json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "toolu_mock", "name": name, "input": {}}}),
            )?;
            ev(
                "content_block_delta",
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": input.to_string()}}),
            )?;
            "tool_use"
        }
    };
    ev("content_block_stop", json!({"type": "content_block_stop", "index": 0}))?;
    ev("message_delta", json!({"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": null}, "usage": {"output_tokens": 3}}))?;
    ev("message_stop", json!({"type": "message_stop"}))?;
    w.flush()
}

fn respond_json(w: &mut TcpStream, v: &Value) -> std::io::Result<()> {
    let b = v.to_string();
    write!(w, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{b}", b.len())?;
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One HTTP/1.1 request to the mock; the whole response as text.
    fn post(url: &str, path: &str, body: &Value) -> String {
        let addr = url.trim_start_matches("http://");
        let mut s = TcpStream::connect(addr).unwrap();
        let b = body.to_string();
        write!(s, "POST {path} HTTP/1.1\r\nhost: {addr}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}", b.len()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn answers_json_and_sse() {
        let mock = MockApi::start(|r| Reply::Text(format!("you said {}", r.last_user_text())));
        let ask = |stream| json!({"model": "m", "stream": stream, "messages": [{"role": "user", "content": [{"type": "text", "text": "ping"}]}]});

        let plain = post(mock.url(), "/v1/messages", &ask(false));
        assert!(plain.starts_with("HTTP/1.1 200 OK\r\n") && plain.contains("application/json"), "{plain}");
        let v: Value = serde_json::from_str(plain.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(v["content"][0]["text"], "you said ping");
        assert_eq!(v["stop_reason"], "end_turn");

        let sse = post(mock.url(), "/v1/messages?beta=true", &ask(true));
        assert!(sse.contains("text/event-stream"), "{sse}");
        assert!(sse.contains(r#""text":"you said ping""#), "{sse}");
        assert!(sse.trim_end().ends_with(r#"data: {"type":"message_stop"}"#), "{sse}");

        let count = post(mock.url(), "/v1/messages/count_tokens", &ask(false));
        assert!(count.ends_with(r#"{"input_tokens":10}"#), "{count}");

        let reqs = mock.requests();
        assert_eq!(reqs.len(), 3);
        assert_eq!(reqs.iter().filter(|r| r.is_messages()).count(), 2);
        assert!(mock.wait_for(Duration::from_secs(1), |r| r.wants_stream()).is_some());
    }
}
