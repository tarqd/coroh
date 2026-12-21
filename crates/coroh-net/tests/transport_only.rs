//! iroh carries every byte between machines. Two checks guard it:
//!
//! - `transport_only` scans coroh's own sources: the `src` trees of the
//!   crates that ship in the binary (not coroh-testkit, not any `tests/`
//!   directory, not files named `*_tests.rs`, each of which must be
//!   compiled only under `#[cfg(test)]`). No scanned file may name a socket
//!   type, except the two local ends of port forwarding (a loopback connect
//!   on the host, a loopback listener on the guest), and no file may reach
//!   for a raw socket (socket2, libc, nix). The two local ends may name no
//!   address other than a loopback literal, no host name, and no way of
//!   building an address but `SocketAddr::new` on a `LOCALHOST` constant;
//!   every connect and bind in them takes `loopback(family, port)` (or a
//!   loopback literal), and `loopback` is defined once, in the host's.
//! - `lockfile_has_no_http_client_besides_irohs` covers dependencies:
//!   every HTTP client crate in `Cargo.lock` is there for iroh, and coroh's
//!   own HTTP library (hyper, for the daemon's Unix socket) has no TCP
//!   connector enabled. No shipping crate depends directly on a raw-socket
//!   crate (socket2, nix).

use std::path::{Path, PathBuf};

/// The crates whose sources ship in the `coroh` binary.
const SHIPPING: [&str; 5] = ["coroh-proto", "coroh-net", "coroh-room", "coroh-git", "coroh-cli"];
/// Types that open a socket or resolve a name.
const SOCKET_TYPES: [&str; 5] = ["TcpListener", "TcpStream", "TcpSocket", "UdpSocket", "ToSocketAddrs"];
/// The only files that may name a socket type (paths under `crates/`).
const LOCAL_ENDS: [&str; 2] = ["coroh-cli/src/host/forward.rs", "coroh-cli/src/daemon/forward_guest.rs"];
/// Ways of opening a socket around the socket types, in any scanned file.
const RAW_SOCKETS: [&str; 6] = ["socket2", "Socket::new", "libc::socket", "libc::connect", "libc::bind", "nix::sys::socket"];
/// Raw-socket crates no shipping crate may depend on directly.
const RAW_SOCKET_CRATES: [&str; 2] = ["socket2", "nix"];
/// Ways of naming an address, a name lookup, or a non-loopback constant
/// that a local end must not use.
const NOT_LOOPBACK: [&str; 17] = [
    "Ipv4Addr::new",
    "Ipv6Addr::new",
    "Ipv4Addr::from",
    "Ipv6Addr::from",
    "IpAddr::from",
    "IpAddr::V4(",
    "IpAddr::V6(",
    "SocketAddr::from",
    "SocketAddr::V4(",
    "SocketAddr::V6(",
    "SocketAddrV4::",
    "SocketAddrV6::",
    "UNSPECIFIED",
    "BROADCAST",
    "lookup_host",
    "from_std",
    "from_raw_fd",
];
/// The calls that open a connection or a listener; in a local end each
/// takes `loopback(..)` or a loopback literal.
const OPENS: [&str; 3] = ["connect", "connect_timeout", "bind"];
/// What an [`OPENS`] call's argument may start with.
const OPEN_ARGS: [&str; 3] = ["loopback(", "\"127.0.0.1:", "\"[::1]:"];
/// The one definition of `loopback`, in the host's local end.
const LOOPBACK_FN: &str = "fn loopback(family: Family, port: u16) -> SocketAddr";

fn crates_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|x| x == "rs") {
            out.push(path);
        }
    }
}

/// Whether `word` occurs in `text` as a whole identifier.
fn has_ident(text: &str, word: &str) -> bool {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(word).any(|(i, _)| {
        !text[..i].chars().next_back().is_some_and(ident) && !text[i + word.len()..].chars().next().is_some_and(ident)
    })
}

/// Whether `path` occurs in `text` not as the tail of a longer identifier
/// (`Socket::new`, not `ClaudeSocket::new`).
fn starts_ident(text: &str, path: &str) -> bool {
    text.match_indices(path).any(|(i, _)| !text[..i].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_'))
}

/// IP address literals in `text`: dotted quads, and IPv6 forms in quotes or
/// brackets (a run of hex digits, colons and dots with at least two colons).
fn address_literals(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < b.len() {
        // Dotted quad: four runs of digits joined by dots, not inside a
        // longer number or identifier.
        if b[i].is_ascii_digit() && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'.' || b[i - 1] == b'_')) {
            let mut j = i;
            let mut parts = 0;
            loop {
                let start = j;
                while j < b.len() && b[j].is_ascii_digit() {
                    j += 1;
                }
                if j == start {
                    break;
                }
                parts += 1;
                if parts < 4 && j + 1 < b.len() && b[j] == b'.' && b[j + 1].is_ascii_digit() {
                    j += 1;
                } else {
                    break;
                }
            }
            if parts == 4 && !(j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'.')) {
                found.push(text[i..j].to_string());
                i = j;
                continue;
            }
        }
        if b[i] == b'"' || b[i] == b'[' {
            let close = if b[i] == b'"' { b'"' } else { b']' };
            let mut j = i + 1;
            while j < b.len() && (b[j].is_ascii_hexdigit() || b[j] == b':' || b[j] == b'.') {
                j += 1;
            }
            let run = &text[i + 1..j];
            if j < b.len() && b[j] == close && run.matches(':').count() >= 2 {
                found.push(run.to_string());
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    found
}

/// `text` without its comments (`//` to the end of the line, outside
/// string literals), and its string literals' contents, in order.
fn code_and_strings(text: &str) -> (String, Vec<String>) {
    let mut code = String::with_capacity(text.len());
    let mut strings = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        code.push('\n');
                        break;
                    }
                }
            }
            // A char literal: '"' must not open a string.
            '\'' => {
                code.push(c);
                let mut ahead = chars.clone();
                let lit: String = ahead.by_ref().take(3).collect();
                if lit.starts_with("\"'") {
                    code.push_str("\"'");
                    chars.nth(1);
                } else if lit.starts_with("\\\"'") {
                    code.push_str("\\\"'");
                    chars.nth(2);
                }
            }
            '"' => {
                let mut lit = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => {
                            lit.push(c);
                            if let Some(n) = chars.next() {
                                lit.push(n);
                            }
                        }
                        '"' => break,
                        _ => lit.push(c),
                    }
                }
                code.push('"');
                code.push_str(&lit);
                code.push('"');
                strings.push(lit);
            }
            _ => code.push(c),
        }
    }
    (code, strings)
}

/// Whether a string literal in a local end could name an address that is
/// not a loopback literal: a host name (`localhost`, `example.com:80`), or
/// anything with a port or a placeholder after a colon.
fn names_an_endpoint(lit: &str) -> bool {
    let fine = ["127.0.0.1", "::1"];
    let port = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    if fine.contains(&lit)
        || lit.strip_prefix("127.0.0.1:").is_some_and(port)
        || lit.strip_prefix("[::1]:").is_some_and(port)
    {
        return false;
    }
    let b = lit.as_bytes();
    lit.to_ascii_lowercase().contains("localhost")
        || b.windows(2).any(|w| w[0] == b':' && (w[1].is_ascii_digit() || w[1] == b'{'))
}

/// The argument text after each `name(` call of `name` (a path or method
/// call: preceded by `::` or `.`) in `code`.
fn call_args<'a>(code: &'a str, name: &str) -> Vec<&'a str> {
    let call = format!("{name}(");
    code.match_indices(&call)
        .filter(|(i, _)| code[..*i].ends_with("::") || code[..*i].ends_with('.'))
        .map(|(i, _)| code[i + call.len()..].trim_start())
        .collect()
}

/// What is wrong with one scanned file (`rel` is its path under `crates/`).
fn violations(rel: &str, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for t in RAW_SOCKETS {
        if starts_ident(text, t) {
            out.push(format!("{rel}: names {t} (a raw socket)"));
        }
    }
    if !LOCAL_ENDS.contains(&rel) {
        for t in SOCKET_TYPES {
            if has_ident(text, t) {
                out.push(format!("{rel}: names {t}; only the two local ends ({LOCAL_ENDS:?}) may"));
            }
        }
        if text.contains("fn loopback(") {
            out.push(format!("{rel}: defines loopback; only {} may", LOCAL_ENDS[0]));
        }
        return out;
    }
    if has_ident(text, "ToSocketAddrs") {
        out.push(format!("{rel}: names ToSocketAddrs (a name lookup)"));
    }
    let (code, strings) = code_and_strings(text);
    for t in NOT_LOOPBACK {
        if code.contains(t) {
            out.push(format!("{rel}: names {t}"));
        }
    }
    for lit in address_literals(text) {
        if lit != "127.0.0.1" && lit != "::1" {
            out.push(format!("{rel}: names the address {lit}, not a loopback literal"));
        }
    }
    for lit in &strings {
        if names_an_endpoint(lit) {
            out.push(format!("{rel}: the string {lit:?} names a host or a port, not a loopback literal"));
        }
    }
    for (i, _) in code.match_indices("SocketAddr::new(") {
        let arg = code[i + "SocketAddr::new(".len()..].trim_start();
        if !arg.starts_with("Ipv4Addr::LOCALHOST") && !arg.starts_with("Ipv6Addr::LOCALHOST") {
            out.push(format!("{rel}: SocketAddr::new on something other than a LOCALHOST constant"));
        }
    }
    for name in OPENS {
        for arg in call_args(&code, name) {
            if !OPEN_ARGS.iter().any(|ok| arg.starts_with(ok)) {
                let shown: String = arg.chars().take(40).collect();
                out.push(format!("{rel}: {name}({shown}..) takes something other than loopback(..)"));
            }
        }
    }
    let defines = code.matches("fn loopback(").count();
    if rel == LOCAL_ENDS[0] {
        if defines != 1 || !code.contains(LOOPBACK_FN) {
            out.push(format!("{rel}: must define `{LOOPBACK_FN}` exactly once"));
        }
    } else if defines != 0 {
        out.push(format!("{rel}: defines loopback; only {} may", LOCAL_ENDS[0]));
    }
    out
}

/// A `*_tests.rs` file is skipped by the scan, so each place a scanned file
/// brings one in (`#[path = "..._tests.rs"]`, `mod ..._tests;`, or
/// `include!`) must compile it only under `#[cfg(test)]`, the attribute
/// line right before it.
fn test_module_violations(rel: &str, text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let brings = (line.starts_with("#[path") && line.contains("_tests.rs"))
            || (line.starts_with("mod ") && line.trim_end_matches(';').ends_with("_tests") && line.ends_with(';'))
            || (line.starts_with("pub") && line.contains(" mod ") && line.trim_end_matches(';').ends_with("_tests") && line.ends_with(';'));
        if line.contains("include!") && line.contains("_tests.rs") {
            out.push(format!("{rel}:{}: includes a *_tests.rs file's text", i + 1));
        }
        if !brings {
            continue;
        }
        // Skip attribute lines between `#[cfg(test)]` and the `mod`.
        let mut j = i;
        let mut ok = false;
        while j > 0 {
            j -= 1;
            let prev = lines[j];
            if prev == "#[cfg(test)]" {
                ok = true;
                break;
            }
            if !(prev.starts_with("#[") || prev.is_empty()) {
                break;
            }
        }
        if !ok {
            out.push(format!("{rel}:{}: brings in a *_tests.rs file without #[cfg(test)] right before it", i + 1));
        }
    }
    out
}

#[test]
fn transport_only() {
    let crates = crates_dir();
    let mut scanned = 0;
    let mut bad = Vec::new();
    for krate in SHIPPING {
        let mut files = Vec::new();
        rust_files(&crates.join(krate).join("src"), &mut files);
        for path in files {
            let name = path.file_name().unwrap().to_string_lossy();
            if name.ends_with("_tests.rs") {
                continue;
            }
            let rel = path.strip_prefix(&crates).unwrap().to_string_lossy().replace('\\', "/");
            let text = std::fs::read_to_string(&path).unwrap();
            bad.extend(violations(&rel, &text));
            bad.extend(test_module_violations(&rel, &text));
            scanned += 1;
        }
    }
    assert!(scanned > 40, "scanned only {scanned} files: is the walk right?");
    // The host's local end is there (else its rules check nothing).
    assert!(crates.join(LOCAL_ENDS[0]).exists(), "{} is gone: update LOCAL_ENDS", LOCAL_ENDS[0]);
    assert!(bad.is_empty(), "transport_only:\n{}", bad.join("\n"));
}

/// The scanner itself, on made-up files.
#[test]
fn transport_only_scanner_catches_what_it_should() {
    let elsewhere = "coroh-cli/src/daemon/mod.rs";
    assert_eq!(violations(elsewhere, "use tokio::net::UnixStream;\nlet s = UnixStream::connect(p);").len(), 0);
    for t in SOCKET_TYPES {
        assert_eq!(violations(elsewhere, &format!("use tokio::net::{t};")).len(), 1, "{t}");
        assert_eq!(violations(elsewhere, &format!("fn f(_: std::net::{t}) {{}}")).len(), 1, "{t}");
    }
    assert_eq!(violations(elsewhere, "struct MyTcpStreamish;").len(), 0, "not the identifier");
    // The test files' own scope: `*_tests.rs` are skipped by the walk, not
    // here; a local end may name socket types and loopback literals only.
    let host = LOCAL_ENDS[0];
    let fine = r#"
        use tokio::net::{TcpSocket, TcpStream};
        let a = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port);
        let b = SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port);
        let c: SocketAddr = "127.0.0.1:3000".parse()?;
        let d: SocketAddr = "[::1]:3000".parse()?;
        let ip: IpAddr = "::1".parse()?;
        let v = "1.2.3"; let w = 10.5;
        let q = '"';
        let text = "forwarded port: nothing answered"; // TcpStream::connect(anything) in a comment
        pub(crate) fn loopback(family: Family, port: u16) -> SocketAddr { a }
        let tcp = TcpStream::connect(loopback(family, port)).await?;
        let l = TcpListener::bind( loopback(Family::V6, 0)).await?;
        let s = socket.bind("127.0.0.1:0")?;
    "#;
    assert_eq!(violations(host, fine), Vec::<String>::new());
    // The guest's end may call `loopback` but not define it.
    let guest = LOCAL_ENDS[1];
    assert_eq!(violations(guest, "let l = TcpListener::bind(loopback(Family::V4, port)).await?;"), Vec::<String>::new());
    assert!(!violations(guest, "fn loopback(family: Family, port: u16) -> SocketAddr { x }").is_empty());
    assert!(!violations(elsewhere, "fn loopback(family: Family, port: u16) -> SocketAddr { x }").is_empty());
    // The host's end must define it, once, with that signature.
    let without = fine.replace("fn loopback(family: Family, port: u16) -> SocketAddr", "fn other()");
    assert!(!violations(host, &without).is_empty());
    let looser = fine.replace("fn loopback(family: Family, port: u16)", "fn loopback(a: SocketAddr)");
    assert!(!violations(host, &looser).is_empty());
    for bad in [
        r#"TcpStream::connect("0.0.0.0:3000")"#,
        r#"TcpStream::connect("10.0.0.1:3000")"#,
        r#"TcpStream::connect("[::]:3000")"#,
        r#"let ip: IpAddr = "::".parse()?;"#,
        r#"TcpStream::connect("[fe80::1]:3000")"#,
        r#"TcpStream::connect(("localhost", 3000))"#,
        "SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), 0)",
        "SocketAddr::new(Ipv6Addr::UNSPECIFIED.into(), 0)",
        "Ipv4Addr::new(192, 168, 0, 1)",
        "IpAddr::from([0, 0, 0, 0])",
        "tokio::net::lookup_host(name)",
        "fn f(a: impl ToSocketAddrs) {}",
        // Host names and ports in strings.
        r#"TcpStream::connect(format!("localhost:{port}"))"#,
        r#"let a = "LocalHost";"#,
        r#"TcpStream::connect("example.com:80")"#,
        r#"let a = format!("{host}:{port}");"#,
        // Other ways of building an address.
        "SocketAddr::from(([10, 0, 0, 1], p))",
        "SocketAddrV4::new(ip, p)",
        "SocketAddrV6::new(ip, p, 0, 0)",
        "SocketAddr::new(ip, port)",
        "IpAddr::V4(ip)",
        // An address from elsewhere.
        "TcpStream::connect(addr).await",
        "let s = TcpStream::connect(\n    addr).await",
        "TcpSocket::new_v4()?.connect(addr).await",
        "std::net::TcpStream::connect_timeout(&addr, d)",
        "TcpListener::bind(addr).await",
        "TcpStream::from_std(s)",
        // Raw sockets.
        "let s = socket2::Socket::new(Domain::IPV4, Type::STREAM, None)?;",
        "let fd = unsafe { libc::socket(2, 1, 0) };",
        "use nix::sys::socket::connect;",
    ] {
        assert!(!violations(host, bad).is_empty(), "{bad}");
    }
    // Raw sockets anywhere.
    for bad in ["use socket2::Socket;", "libc::connect(fd, a, n)", "nix::sys::socket::socket(..)", "Socket::new(d, t, None)"] {
        assert!(!violations(elsewhere, bad).is_empty(), "{bad}");
    }
    assert_eq!(violations(elsewhere, "let s = ClaudeSocket::new(target);"), Vec::<String>::new());
}

/// Test files skipped by the scan must be compiled only under
/// `#[cfg(test)]`.
#[test]
fn transport_only_holds_test_files_to_cfg_test() {
    let rel = "coroh-cli/src/host/forward.rs";
    for fine in [
        "#[cfg(test)]\n#[path = \"forward_tests.rs\"]\nmod tests;\n",
        "#[cfg(test)]\nmod forward_tests;\n",
        "#[cfg(test)]\n#[allow(dead_code)]\n#[path = \"x_tests.rs\"]\nmod tests;\n",
        "#[path = \"other.rs\"]\nmod other;\n",
    ] {
        assert_eq!(test_module_violations(rel, fine), Vec::<String>::new(), "{fine}");
    }
    for bad in [
        "#[path = \"forward_tests.rs\"]\nmod tests;\n",
        "mod forward_tests;\n",
        "pub(crate) mod forward_tests;\n",
        "#[cfg(test)]\nfn f() {}\n#[path = \"x_tests.rs\"]\nmod x;\n",
        "include!(\"x_tests.rs\");\n",
    ] {
        assert!(!test_module_violations(rel, bad).is_empty(), "{bad}");
    }
}

// ---------------------------------------------------------------- dependencies

/// HTTP client crates (a client that opens its own connections).
const HTTP_CLIENTS: [&str; 13] = [
    "reqwest",
    "ureq",
    "isahc",
    "curl",
    "curl-sys",
    "surf",
    "attohttpc",
    "awc",
    "minreq",
    "http-req",
    "hyper-tls",
    "hyper-rustls",
    "hyper-openssl",
];

/// Packages that may depend on an HTTP client: iroh and its own parts
/// (relays, DNS over HTTPS, the port mapper), and HTTP clients themselves.
fn irohs(name: &str) -> bool {
    name.starts_with("iroh") || ["n0-dns-resolver", "portmapper", "igd-next"].contains(&name) || HTTP_CLIENTS.contains(&name)
}

/// `Cargo.lock`'s packages: each name with the names it depends on.
fn lock_packages(lock: &str) -> Vec<(String, Vec<String>)> {
    lock.split("[[package]]")
        .skip(1)
        .map(|block| {
            let name = block
                .lines()
                .find_map(|l| l.strip_prefix("name = \""))
                .and_then(|l| l.strip_suffix('"'))
                .expect("a package name")
                .to_string();
            let deps = block
                .split_once("dependencies = [")
                .map(|(_, rest)| rest.split_once(']').expect("a closed list").0)
                .unwrap_or("")
                .split('"')
                .skip(1)
                .step_by(2)
                .map(|d| d.split(' ').next().unwrap().to_string())
                .collect();
            (name, deps)
        })
        .collect()
}

/// What in `lock` (and in coroh-cli's manifest) breaks the rule.
fn dependency_violations(lock: &str, cli_manifest: &str) -> Vec<String> {
    let mut out = Vec::new();
    let packages = lock_packages(lock);
    for (name, deps) in &packages {
        for dep in deps {
            if HTTP_CLIENTS.contains(&dep.as_str()) && !irohs(name) {
                out.push(format!("{name} depends on the HTTP client {dep}"));
            }
            // hyper and hyper-util can be clients given a socket: only
            // iroh's parts and coroh-cli (its daemon's Unix socket) use them.
            if (dep == "hyper" || dep == "hyper-util") && !irohs(name) && !["coroh-cli", "hyper-util"].contains(&name.as_str()) {
                out.push(format!("{name} depends on {dep}"));
            }
        }
    }
    // No raw-socket crate as a direct dependency of coroh-cli (the other
    // shipping manifests are checked by `manifest_violations`).
    out.extend(manifest_violations("coroh-cli", cli_manifest));
    // coroh-cli's hyper has no connector of its own: hyper-util's
    // `client-legacy` (and `client`) would bring one that dials TCP.
    for line in cli_manifest.lines().filter(|l| l.trim_start().starts_with("hyper")) {
        if line.contains("\"client-legacy\"") || (line.trim_start().starts_with("hyper-util") && line.contains("\"client\"")) {
            out.push(format!("coroh-cli enables a TCP-dialing HTTP client: {}", line.trim()));
        }
    }
    for krate in SHIPPING {
        if !packages.iter().any(|(n, _)| n == krate) {
            out.push(format!("{krate} is not in Cargo.lock: is this the workspace's lockfile?"));
        }
    }
    out
}

/// A shipping crate's manifest names a raw-socket crate.
fn manifest_violations(krate: &str, manifest: &str) -> Vec<String> {
    manifest
        .lines()
        .map(str::trim_start)
        .filter(|l| RAW_SOCKET_CRATES.iter().any(|c| l.starts_with(c) && l[c.len()..].trim_start().starts_with(['=', '.'])))
        .map(|l| format!("{krate} depends on a raw-socket crate: {l}"))
        .collect()
}

#[test]
fn no_shipping_crate_depends_on_a_raw_socket_crate() {
    let crates = crates_dir();
    let mut bad = Vec::new();
    for krate in SHIPPING {
        let manifest = std::fs::read_to_string(crates.join(krate).join("Cargo.toml")).unwrap();
        bad.extend(manifest_violations(krate, &manifest));
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    assert_eq!(manifest_violations("x", "socket2 = \"0.6\"\n").len(), 1);
    assert_eq!(manifest_violations("x", "socket2.workspace = true\n").len(), 1);
    assert_eq!(manifest_violations("x", "nix = { version = \"0.29\" }\n").len(), 1);
    assert_eq!(manifest_violations("x", "tokio = \"1\"\nsocket2-ish = \"1\"\n").len(), 0);
}

#[test]
fn lockfile_has_no_http_client_besides_irohs() {
    let crates = crates_dir();
    let lock = std::fs::read_to_string(crates.parent().unwrap().join("Cargo.lock")).unwrap();
    let cli = std::fs::read_to_string(crates.join("coroh-cli/Cargo.toml")).unwrap();
    // iroh's client is there (else the check checks nothing).
    assert!(lock_packages(&lock).iter().any(|(n, d)| n == "iroh" && d.iter().any(|d| d == "reqwest")));
    let bad = dependency_violations(&lock, &cli);
    assert!(bad.is_empty(), "lockfile:\n{}", bad.join("\n"));
}

/// The dependency check itself, on a made-up lockfile.
#[test]
fn lockfile_check_catches_a_second_client() {
    let shipping: String = SHIPPING.iter().map(|c| format!("[[package]]\nname = \"{c}\"\nversion = \"0.1.0\"\n\n")).collect();
    let ok = format!(
        "{shipping}[[package]]\nname = \"iroh\"\nversion = \"1.7.0\"\ndependencies = [\n \"reqwest\",\n \"hyper 1.0.0\",\n]\n\n[[package]]\nname = \"reqwest\"\nversion = \"0.13.5\"\ndependencies = [\n \"hyper-rustls\",\n]\n"
    );
    let cli = "hyper = { version = \"1\", features = [\"http1\", \"server\", \"client\"] }\nhyper-util = { version = \"0.1\", features = [\"tokio\"] }\n";
    assert_eq!(dependency_violations(&ok, cli), Vec::<String>::new());
    let ureq = format!("{ok}\n[[package]]\nname = \"coroh-cli-extra\"\nversion = \"0.1.0\"\ndependencies = [\n \"ureq\",\n]\n");
    assert_eq!(dependency_violations(&ureq, cli).len(), 1);
    let direct = format!("{ok}\n[[package]]\nname = \"coroh-net-x\"\nversion = \"0.1.0\"\ndependencies = [\n \"reqwest 0.13.5\",\n]\n");
    assert_eq!(dependency_violations(&direct, cli).len(), 1);
    let hyper = format!("{ok}\n[[package]]\nname = \"coroh-room-x\"\nversion = \"0.1.0\"\ndependencies = [\n \"hyper-util\",\n]\n");
    assert_eq!(dependency_violations(&hyper, cli).len(), 1);
    let legacy = "hyper-util = { version = \"0.1\", features = [\"tokio\", \"client-legacy\"] }\n";
    assert_eq!(dependency_violations(&ok, legacy).len(), 1);
}
