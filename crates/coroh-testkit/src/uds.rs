//! A small blocking HTTP/1.1 client over a Unix socket, for talking to the
//! coroh daemon in tests: [`get`], [`post_json`], and [`stream`] for a
//! chunked response read line by line. One request per connection
//! (`Connection: close`). Enough HTTP for the daemon, not a general client.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};

/// A whole response.
#[derive(Debug)]
pub struct Response {
    pub status: u16,
    /// Header names lowercased.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The body as JSON (`Null` if it isn't).
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or(serde_json::Value::Null)
    }
}

/// `GET path` with these extra headers.
pub fn get(socket: &Path, path: &str, headers: &[(&str, &str)]) -> Result<Response> {
    request(socket, "GET", path, headers, None)
}

/// `POST path` with a JSON body.
pub fn post_json(
    socket: &Path,
    path: &str,
    headers: &[(&str, &str)],
    body: &serde_json::Value,
) -> Result<Response> {
    request(
        socket,
        "POST",
        path,
        headers,
        Some(body.to_string().as_bytes()),
    )
}

/// Any request with an optional body (sent with a Content-Length).
pub fn request(
    socket: &Path,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<Response> {
    let mut r = send(socket, method, path, headers, body)?;
    let mut body = Vec::new();
    match &r.framing {
        Framing::Length(n) => {
            body.resize(*n, 0);
            r.reader.read_exact(&mut body).context("reading the body")?;
        }
        Framing::Chunked => {
            while let Some(chunk) = read_chunk(&mut r.reader)? {
                body.extend_from_slice(&chunk);
            }
        }
        Framing::Close => {
            r.reader.read_to_end(&mut body)?;
        }
    }
    Ok(Response {
        status: r.status,
        headers: r.headers,
        body,
    })
}

/// Start a request whose response is read as lines while it arrives.
pub fn stream(socket: &Path, path: &str, headers: &[(&str, &str)]) -> Result<Stream> {
    let r = send(socket, "GET", path, headers, None)?;
    Ok(Stream {
        status: r.status,
        headers: r.headers,
        reader: r.reader,
        framing: r.framing,
        buf: Vec::new(),
        done: false,
    })
}

/// A response read line by line (chunked or not).
pub struct Stream {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    reader: BufReader<UnixStream>,
    framing: Framing,
    buf: Vec<u8>,
    done: bool,
}

impl Stream {
    /// The next line (without its `\n`), waiting at most `timeout`. `Ok(None)`
    /// at the end of the response; an error on timeout.
    pub fn next_line(&mut self, timeout: Duration) -> Result<Option<String>> {
        // macOS refuses this (EINVAL) once the peer has closed; reads then
        // don't block anyway.
        let _ = self.reader.get_ref().set_read_timeout(Some(timeout));
        loop {
            if let Some(i) = self.buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=i).collect();
                return Ok(Some(
                    String::from_utf8_lossy(&line[..line.len() - 1]).into_owned(),
                ));
            }
            if self.done {
                if self.buf.is_empty() {
                    return Ok(None);
                }
                let rest = std::mem::take(&mut self.buf);
                return Ok(Some(String::from_utf8_lossy(&rest).into_owned()));
            }
            match self.framing {
                Framing::Chunked => match read_chunk(&mut self.reader)? {
                    Some(c) => self.buf.extend_from_slice(&c),
                    None => self.done = true,
                },
                Framing::Length(ref mut left) => {
                    if *left == 0 {
                        self.done = true;
                        continue;
                    }
                    let mut b = vec![0; (*left).min(8192)];
                    let n = self.reader.read(&mut b)?;
                    if n == 0 {
                        self.done = true;
                    }
                    *left -= n;
                    self.buf.extend_from_slice(&b[..n]);
                }
                Framing::Close => {
                    let mut b = [0u8; 8192];
                    let n = self.reader.read(&mut b)?;
                    if n == 0 {
                        self.done = true;
                    }
                    self.buf.extend_from_slice(&b[..n]);
                }
            }
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

enum Framing {
    Length(usize),
    Chunked,
    Close,
}

struct Head {
    status: u16,
    headers: Vec<(String, String)>,
    reader: BufReader<UnixStream>,
    framing: Framing,
}

fn send(
    socket: &Path,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<Head> {
    let mut s = UnixStream::connect(socket)
        .with_context(|| format!("connecting to {}", socket.display()))?;
    s.set_read_timeout(Some(Duration::from_secs(60)))?;
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: coroh\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        ));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes())?;
    if let Some(b) = body {
        // A server may answer (e.g. 413) and close before reading it all:
        // read that answer rather than fail on the write.
        // If there is no answer either, reading fails below.
        let _ = s.write_all(b);
    }
    let mut reader = BufReader::new(s);
    let status_line = read_line(&mut reader)?;
    let mut parts = status_line.splitn(3, ' ');
    let (Some(version), Some(code)) = (parts.next(), parts.next()) else {
        bail!("bad status line {status_line:?}");
    };
    if !version.starts_with("HTTP/1.") {
        bail!("bad status line {status_line:?}");
    }
    let status: u16 = code
        .parse()
        .with_context(|| format!("bad status line {status_line:?}"))?;
    let mut headers = Vec::new();
    loop {
        let line = read_line(&mut reader)?;
        if line.is_empty() {
            break;
        }
        let Some((k, v)) = line.split_once(':') else {
            bail!("bad header {line:?}")
        };
        headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
    }
    let get = |n: &str| headers.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone());
    let framing = if get("transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        Framing::Chunked
    } else if let Some(n) = get("content-length") {
        Framing::Length(n.parse().context("bad content-length")?)
    } else {
        Framing::Close
    };
    Ok(Head {
        status,
        headers,
        reader,
        framing,
    })
}

/// One CRLF-terminated line, without the CRLF.
fn read_line(r: &mut impl BufRead) -> Result<String> {
    let mut line = String::new();
    if r.read_line(&mut line)? == 0 {
        bail!("connection closed mid-response");
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

/// The next chunk's data; `None` after the last (zero-size) chunk.
fn read_chunk(r: &mut impl BufRead) -> Result<Option<Vec<u8>>> {
    let size_line = read_line(r)?;
    let size_hex = size_line.split(';').next().unwrap_or("").trim();
    let size = usize::from_str_radix(size_hex, 16)
        .with_context(|| format!("bad chunk size {size_line:?}"))?;
    if size == 0 {
        // Trailers, then the blank line.
        while !read_line(r)?.is_empty() {}
        return Ok(None);
    }
    let mut data = vec![0; size];
    r.read_exact(&mut data)?;
    let mut crlf = [0u8; 2];
    r.read_exact(&mut crlf)?;
    if &crlf != b"\r\n" {
        bail!("chunk not followed by CRLF");
    }
    Ok(Some(data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    /// Serve one canned response per connection, after reading the request
    /// head (and recording it).
    fn server(
        responses: Vec<Vec<u8>>,
    ) -> (
        tempfile::TempDir,
        std::path::PathBuf,
        std::thread::JoinHandle<Vec<String>>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("s.sock");
        let l = UnixListener::bind(&sock).unwrap();
        let t = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for resp in responses {
                let (mut s, _) = l.accept().unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut head = String::new();
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                    if line == "\r\n" {
                        break;
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                head.push_str(&String::from_utf8(body).unwrap());
                seen.push(head);
                for piece in resp.split_inclusive(|b| *b == b'|') {
                    let piece = piece.strip_suffix(b"|").unwrap_or(piece);
                    s.write_all(piece).unwrap();
                    s.flush().unwrap();
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            seen
        });
        (dir, sock, t)
    }

    #[test]
    fn length_chunked_and_streamed_lines() {
        let (_dir, sock, t) = server(vec![
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}".to_vec(),
            b"HTTP/1.1 401 Unauthorized\r\ntransfer-encoding: chunked\r\n\r\n5\r\n{\"a\":\r\n2\r\n1}\r\n0\r\n\r\n".to_vec(),
            // A line split across chunks, sent in pieces ('|').
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n|6\r\none\ntw\r\n|4\r\no\nth\r\n|4\r\nree\n\r\n|0\r\n\r\n".to_vec(),
        ]);
        let r = post_json(
            &sock,
            "/v1/x",
            &[("x-coroh-token", "t0k")],
            &serde_json::json!({"k": 1}),
        )
        .unwrap();
        assert_eq!((r.status, r.json()["ok"].as_bool()), (200, Some(true)));
        assert_eq!(r.header("content-type"), Some("application/json"));
        let r = get(&sock, "/v1/y", &[]).unwrap();
        assert_eq!((r.status, r.text().as_str()), (401, "{\"a\":1}"));
        let mut s = stream(&sock, "/v1/feed", &[]).unwrap();
        assert_eq!(s.status, 200);
        let mut lines = Vec::new();
        while let Some(l) = s.next_line(Duration::from_secs(5)).unwrap() {
            lines.push(l);
        }
        assert_eq!(lines, ["one", "two", "three"]);
        let seen = t.join().unwrap();
        assert!(
            seen[0].starts_with("POST /v1/x HTTP/1.1\r\n"),
            "{}",
            seen[0]
        );
        assert!(
            seen[0].contains("x-coroh-token: t0k\r\n") && seen[0].ends_with("{\"k\":1}"),
            "{}",
            seen[0]
        );
        assert!(seen[2].starts_with("GET /v1/feed HTTP/1.1\r\n"));
    }

    #[test]
    fn next_line_times_out() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("s.sock");
        let l = UnixListener::bind(&sock).unwrap();
        let t = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
                .unwrap();
            std::thread::sleep(Duration::from_millis(500));
        });
        let mut s = stream(&sock, "/", &[]).unwrap();
        assert!(s.next_line(Duration::from_millis(100)).is_err());
        t.join().unwrap();
    }
}
