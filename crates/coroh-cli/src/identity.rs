//! Identities, saved rooms and known peers, kept under the config dir
//! (`$COROH_CONFIG_DIR`, else `$XDG_CONFIG_HOME/coroh`, else
//! `~/.config/coroh`). See docs/identity.md.
//!
//! - `identities/<name>.key`: an identity's secret key (hex, 0600). It only
//!   signs; connections get a fresh endpoint key each session.
//! - `identities.toml`: `default = "<name>"` (used without `--as`), and a
//!   table per identity: `name` (display name) and `kind` (person or bot).
//! - `rooms/<name>.key`: a saved room's endpoint key, so its ticket stays the
//!   same across sessions (`coroh host --room NAME`).
//! - `peers.toml`: known peers, a table per label: `[alice] id = "<hex>"`
//!   (an identity id), optional `kind`. A label grants nothing by itself
//!   (`coroh host --allow LABEL` does, for one session).
//!
//! The TOML files are edited in place (`toml_edit`): comments and fields
//! coroh doesn't know yet (say `groups = [...]`) survive every rewrite.

use std::fs::File;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use coroh_proto::crypto::SigningKey;
use coroh_proto::{IdentityId, Kind};
use coroh_room::valid_label;
use toml_edit::{DocumentMut, Item, Table, value};

use crate::keyfile;

const PEERS_HEADER: &str = "\
# coroh known peers: your labels for other people's and bots' identities
# (`coroh peer add`, or `/peer add` in a session). A label grants nothing by
# itself; `coroh host --allow LABEL` lets a peer in without asking, for that
# session. kind = \"bot\" or \"person\" overrides what the peer says it is.
";

const IDENTITIES_HEADER: &str = "\
# coroh identities (keys are in identities/). default = the one used without
# --as. Per identity: name = the display name others see; kind = \"person\"
# or \"bot\".
";

/// Headers written by earlier versions, cleared on rewrite.
const OLD_HEADERS: &[&str] = &[
    "\
# coroh known peers: your labels for peer ids (`coroh peer add`, or
# `/peer add` in a session). A label grants nothing by itself;
# `coroh host --allow LABEL` lets a peer in without asking, for that session.
",
    "\
# coroh identities: settings per identity (keys are in identities/).
# name = the display name others see.
",
];

/// `peers.toml` format: 2 = ids are identities. Files without it hold
/// endpoint ids from before identities, which never match anyone now.
const PEERS_VERSION: i64 = 2;

pub fn config_dir() -> Result<PathBuf> {
    if let Some(d) = std::env::var_os("COROH_CONFIG_DIR") {
        return Ok(PathBuf::from(d));
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .context("can't find a config dir: set HOME or XDG_CONFIG_HOME")?;
    Ok(base.join("coroh"))
}

fn check_name(name: &str) -> Result<()> {
    if !valid_label(name) {
        bail!("{name:?}: a name is 1-32 letters, digits, '.', '_' or '-'");
    }
    Ok(())
}

fn check_display(display: &str) -> Result<String> {
    let display = display.trim();
    if display.is_empty() || display.chars().count() > 32 || display.chars().any(char::is_control) {
        bail!("a display name is 1-32 characters, no control characters");
    }
    Ok(display.to_string())
}

pub fn parse_kind(s: &str) -> Option<Kind> {
    match s {
        "person" => Some(Kind::Person),
        "bot" => Some(Kind::Bot),
        _ => None,
    }
}

/// What `coroh id ls`, `peer ls` and the like print for an id.
pub fn hex_id(id: &IdentityId) -> String {
    hex::encode(id.0)
}

fn load_signing_key(path: &Path) -> Result<SigningKey> {
    Ok(SigningKey::from_bytes(&keyfile::load_or_create(path)?.to_bytes()))
}

// ---- identities ---------------------------------------------------------

pub struct Identity {
    pub name: String,
    pub key: SigningKey,
    pub kind: Kind,
    /// The display name others see: the saved one, else the identity name.
    pub display: String,
}

impl Identity {
    pub fn id(&self) -> IdentityId {
        self.key.identity()
    }
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Identity({} {})", self.name, self.id())
    }
}

fn identities_dir(dir: &Path) -> PathBuf {
    dir.join("identities")
}

fn key_path(dir: &Path, name: &str) -> PathBuf {
    identities_dir(dir).join(format!("{name}.key"))
}

fn identities_toml(dir: &Path) -> PathBuf {
    dir.join("identities.toml")
}

/// The names of the `.key` files in `dir`, without loading them.
fn key_names(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".key").map(str::to_string))
        .filter(|n| valid_label(n))
        .collect();
    out.sort_by_key(|n| n.to_lowercase());
    out
}

/// Whether `name` is a saved identity, by its exact name: on a file system
/// that ignores case, `WORK.key` opens `work.key`, which is not `WORK`.
fn has_key(dir: &Path, name: &str) -> bool {
    key_names(&identities_dir(dir)).iter().any(|k| k == name)
}

/// Bring an older config dir up to date (once; cheap when there's nothing
/// to do):
/// - the single `key` file from before identities becomes an identity named
///   after `$USER`, the default;
/// - without a default, an identity called `default` (from a pre-release
///   build) or the only identity becomes it.
fn migrate(dir: &Path) -> Result<()> {
    let legacy = dir.join("key");
    if legacy.exists() {
        let mut name = suggested_name();
        if key_path(dir, &name).exists() {
            name = format!("{name}-old");
        }
        let to = key_path(dir, &name);
        create_private_dir(&identities_dir(dir))?;
        std::fs::rename(&legacy, &to).with_context(|| format!("moving {} to {}", legacy.display(), to.display()))?;
        if default_in(dir)?.is_none() {
            write_default(dir, &name)?;
        }
        eprintln!("coroh: your key is now the identity {name}");
    }
    if default_in(dir)?.is_none() {
        let names = key_names(&identities_dir(dir));
        let pick = if names.iter().any(|n| n == "default") {
            Some("default".to_string())
        } else if let [only] = names.as_slice() {
            Some(only.clone())
        } else {
            None
        };
        if let Some(n) = pick {
            write_default(dir, &n)?;
        }
    }
    Ok(())
}

/// The saved default, if it names an identity that exists.
fn default_in(dir: &Path) -> Result<Option<String>> {
    let doc = read_toml(&identities_toml(dir))?;
    Ok(doc
        .get("default")
        .and_then(|v| v.as_str())
        .filter(|n| valid_label(n) && has_key(dir, n))
        .map(str::to_string))
}

fn write_default(dir: &Path, name: &str) -> Result<()> {
    edit_toml(&identities_toml(dir), IDENTITIES_HEADER, |doc| {
        doc.insert("default", value(name));
        Ok(())
    })
}

/// The identity used without `--as` (`coroh id default`).
pub fn default_name() -> Result<Option<String>> {
    let dir = config_dir()?;
    migrate(&dir)?;
    default_in(&dir)
}

pub fn set_default(name: &str) -> Result<()> {
    load(name)?;
    write_default(&config_dir()?, name)
}

/// Load identity `name`; it must exist.
pub fn load(name: &str) -> Result<Identity> {
    check_name(name)?;
    let dir = config_dir()?;
    migrate(&dir)?;
    if !has_key(&dir, name) {
        bail!("{}", not_found(Store::Identities, name, &key_names(&identities_dir(&dir))));
    }
    let key = load_signing_key(&key_path(&dir, name))?;
    let doc = read_toml(&identities_toml(&dir))?;
    let t = doc.get(name);
    let display = t.and_then(|t| t.get("name")).and_then(|v| v.as_str()).unwrap_or(name).to_string();
    let kind = t.and_then(|t| t.get("kind")).and_then(|v| v.as_str()).and_then(parse_kind).unwrap_or_default();
    Ok(Identity { name: name.to_string(), key, kind, display })
}

/// Make a new identity. The first one becomes the default.
pub fn create(name: &str, display: Option<&str>, kind: Kind) -> Result<Identity> {
    check_name(name)?;
    let display = display.map(check_display).transpose()?;
    let dir = config_dir()?;
    migrate(&dir)?;
    let path = key_path(&dir, name);
    if path.exists() {
        bail!("there is already an identity called {name}");
    }
    create_private_dir(&identities_dir(&dir))?;
    keyfile::load_or_create(&path)?;
    let first = default_in(&dir)?.is_none();
    edit_toml(&identities_toml(&dir), IDENTITIES_HEADER, |doc| {
        if first {
            doc.insert("default", value(name));
        }
        // A leftover table from a removed identity of the same name goes.
        doc.remove(name);
        let mut t = Table::new();
        if let Some(d) = &display {
            t.insert("name", value(d.as_str()));
        }
        if kind != Kind::Person {
            t.insert("kind", value(kind.as_str()));
        }
        if !t.is_empty() {
            doc.insert(name, Item::Table(t));
        }
        Ok(())
    })?;
    load(name)
}

/// Every identity, by name.
pub fn list() -> Result<Vec<Identity>> {
    let dir = config_dir()?;
    migrate(&dir)?;
    key_names(&identities_dir(&dir)).iter().map(|n| load(n)).collect()
}

/// Delete an identity. The default goes only when it's the last one.
pub fn remove(name: &str) -> Result<()> {
    load(name)?;
    let dir = config_dir()?;
    let is_default = default_in(&dir)?.as_deref() == Some(name);
    if is_default && key_names(&identities_dir(&dir)).len() > 1 {
        bail!(
            "{name} is your default identity\n\nhint: Pick another default first: coroh id default <name>"
        );
    }
    let path = key_path(&dir, name);
    std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
    edit_toml(&identities_toml(&dir), IDENTITIES_HEADER, |doc| {
        doc.remove(name);
        if is_default {
            doc.remove("default");
        }
        Ok(())
    })
}

pub fn set_display_name(name: &str, display: &str) -> Result<()> {
    load(name)?;
    let display = check_display(display)?;
    edit_toml(&identities_toml(&config_dir()?), IDENTITIES_HEADER, |doc| {
        table(doc, name)?.insert("name", value(display));
        Ok(())
    })
}

/// Who you are for `coroh host` / `coroh join`: `--key FILE`, else `--as`,
/// else the default; with none saved, ask on a terminal (and stop with a
/// hint without one).
pub fn resolve(as_: Option<&str>, key: Option<&Path>) -> Result<Identity> {
    if let Some(path) = key {
        let key = load_signing_key(path)?;
        let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("key").to_string();
        return Ok(Identity { display: std::env::var("USER").unwrap_or_else(|_| name.clone()), name, key, kind: Kind::Person });
    }
    if let Some(n) = as_ {
        return load(n);
    }
    match default_name()? {
        Some(n) => load(&n),
        None if !list()?.is_empty() => bail!(
            "you don't have a default identity\n\nhint: Pick one: coroh id default <name>\nhint: Or say which: --as <name>"
        ),
        None => first_run(),
    }
}

/// Why [`pick`] has no identity.
#[derive(Debug)]
pub enum PickError {
    /// `as_` names no saved identity.
    Unknown,
    /// No `as_`, and there is no default to use (none saved, or none picked).
    NoDefault(anyhow::Error),
    /// It exists (or the store does) but could not be read.
    Failed(anyhow::Error),
}

/// The identity a daemon role runs as: `as_`, else the default. Never asks
/// on a terminal and never creates one (unlike [`resolve`]).
pub fn pick(as_: Option<&str>) -> std::result::Result<Identity, PickError> {
    let dir = || -> std::result::Result<PathBuf, PickError> {
        let dir = config_dir().map_err(PickError::Failed)?;
        migrate(&dir).map_err(PickError::Failed)?;
        Ok(dir)
    };
    match as_ {
        Some(n) => {
            if check_name(n).is_err() {
                return Err(PickError::Unknown);
            }
            if !has_key(&dir()?, n) {
                return Err(PickError::Unknown);
            }
            load(n).map_err(PickError::Failed)
        }
        None => {
            let dir = dir()?;
            let n = default_in(&dir)
                .map_err(PickError::Failed)?
                .ok_or_else(|| PickError::NoDefault(anyhow::anyhow!("no default identity")))?;
            load(&n).map_err(|e| if has_key(&dir, &n) { PickError::Failed(e) } else { PickError::NoDefault(e) })
        }
    }
}

/// No identity yet: make one, asking on a terminal.
fn first_run() -> Result<Identity> {
    use std::io::IsTerminal;
    if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        bail!("you don't have an identity yet\n\nhint: Create it: coroh id new <name> --name \"<display name>\"");
    }
    eprintln!("You don't have an identity yet. Others see it when you host or join.\n");
    let suggested = suggested_name();
    let name = loop {
        let n = ask("Identity name", &suggested)?;
        if valid_label(&n) {
            break n;
        }
        eprintln!("A name is 1-32 letters, digits, '.', '_' or '-'.");
    };
    let suggested = suggested_display(&name);
    let display = loop {
        match check_display(&ask("Display name", &suggested)?) {
            Ok(d) => break d,
            Err(e) => eprintln!("{}.", capitalize(&e.to_string())),
        }
    };
    let id = create(&name, Some(&display), Kind::Person)?;
    eprintln!("\nCreated identity {name} (your default).\n");
    Ok(id)
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// `label [default]: `, read a line; Enter takes the default.
fn ask(label: &str, default: &str) -> Result<String> {
    use std::io::{BufRead, Write};
    eprint!("{label} [{default}]: ");
    std::io::stderr().flush()?;
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line)? == 0 {
        bail!("cancelled");
    }
    let line = line.trim();
    Ok(if line.is_empty() { default.to_string() } else { line.to_string() })
}

/// `$USER` as a valid identity name.
fn suggested_name() -> String {
    let user = std::env::var("USER").unwrap_or_default();
    label_from(&user)
}

fn label_from(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '-' })
        .take(32)
        .collect();
    let cleaned = cleaned.trim_matches('-');
    if valid_label(cleaned) { cleaned.to_string() } else { "me".to_string() }
}

/// A display name to offer: `git config user.name`, else the OS full name,
/// else the identity name.
fn suggested_display(name: &str) -> String {
    let run = |cmd: &str, args: &[&str]| -> Option<String> {
        let out = std::process::Command::new(cmd).args(args).stderr(std::process::Stdio::null()).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let user = std::env::var("USER").unwrap_or_default();
    let os_name = || {
        if cfg!(target_os = "macos") {
            run("id", &["-F"])
        } else {
            // passwd: name:pw:uid:gid:GECOS:home:shell; GECOS starts with the full name.
            run("getent", &["passwd", &user])
                .and_then(|l| l.split(':').nth(4).map(|g| g.split(',').next().unwrap_or("").to_string()))
        }
    };
    [run("git", &["config", "--get", "user.name"]), os_name()]
        .into_iter()
        .flatten()
        .map(|n| n.chars().filter(|c| !c.is_control()).take(32).collect::<String>().trim().to_string())
        .find(|n| !n.is_empty())
        .unwrap_or_else(|| name.to_string())
}

// ---- not found ----------------------------------------------------------

#[derive(Clone, Copy)]
enum Store {
    Identities,
    Rooms,
}

impl Store {
    fn noun(self) -> &'static str {
        match self {
            Store::Identities => "identities",
            Store::Rooms => "rooms",
        }
    }
    fn cmd(self) -> &'static str {
        match self {
            Store::Identities => "id",
            Store::Rooms => "room",
        }
    }
}

/// Similar names listed when one isn't found.
const SIMILAR_SHOWN: usize = 3;

/// "X isn't one of your identities", the similar ones, and hints.
fn not_found(store: Store, name: &str, names: &[String]) -> String {
    let (noun, cmd) = (store.noun(), store.cmd());
    let near = similar(name, names);
    let mut msg = format!("{name} isn't one of your {noun}.");
    if !near.is_empty() {
        msg.push_str(" Similar:");
        for n in near.iter().take(SIMILAR_SHOWN) {
            msg.push_str(&format!("\n  {n}"));
        }
        let more = near.len().saturating_sub(SIMILAR_SHOWN);
        if more > 0 {
            msg.push_str(&format!("\n  …and {more} more"));
        }
    }
    msg.push('\n');
    // Nothing saved yet: nothing to list.
    if !names.is_empty() {
        msg.push_str(&format!("\nhint: List all saved {noun}: coroh {cmd} ls"));
    }
    msg.push_str(&format!("\nhint: Create it: coroh {cmd} new {name}"));
    msg
}

/// The names in `names` close enough to `typed` to be a typo of it (at
/// most 2 edits, and fewer than half the name's length), nearest first,
/// then alphabetically.
fn similar<'a>(typed: &str, names: &'a [String]) -> Vec<&'a str> {
    let typed = typed.to_lowercase();
    let mut near: Vec<(usize, &str)> = names
        .iter()
        .map(|n| (edit_distance(&typed, &n.to_lowercase()), n.as_str()))
        .filter(|(d, n)| *d <= 2 && *d * 2 < n.chars().count())
        .collect();
    near.sort_by_key(|(d, n)| (*d, n.to_lowercase()));
    near.into_iter().map(|(_, n)| n).collect()
}

/// Levenshtein distance, counting a swap of two neighbours as one edit.
fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

// ---- rooms --------------------------------------------------------------

#[derive(Debug)]
pub struct SavedRoom {
    pub name: String,
    pub key: iroh::SecretKey,
    pub key_path: PathBuf,
}

fn rooms_dir(dir: &Path) -> PathBuf {
    dir.join("rooms")
}

pub fn room_load(name: &str) -> Result<SavedRoom> {
    check_name(name)?;
    let dir = rooms_dir(&config_dir()?);
    let key_path = dir.join(format!("{name}.key"));
    if !key_path.exists() {
        bail!("{}", not_found(Store::Rooms, name, &key_names(&dir)));
    }
    Ok(SavedRoom { name: name.to_string(), key: keyfile::load_or_create(&key_path)?, key_path })
}

pub fn room_create(name: &str) -> Result<SavedRoom> {
    check_name(name)?;
    let dir = rooms_dir(&config_dir()?);
    if dir.join(format!("{name}.key")).exists() {
        bail!("there is already a room called {name}");
    }
    create_private_dir(&dir)?;
    keyfile::load_or_create(&dir.join(format!("{name}.key")))?;
    room_load(name)
}

pub fn room_list() -> Result<Vec<SavedRoom>> {
    let dir = rooms_dir(&config_dir()?);
    key_names(&dir).iter().map(|n| room_load(n)).collect()
}

pub fn room_remove(name: &str) -> Result<()> {
    let r = room_load(name)?;
    std::fs::remove_file(&r.key_path).with_context(|| format!("removing {}", r.key_path.display()))?;
    let _ = std::fs::remove_file(r.key_path.with_extension("lock"));
    Ok(())
}

/// Hold a saved room for one hosting session: two hosts on the same key
/// would fight over one address. The lock goes with the returned file.
pub fn lock_for_hosting(key_path: &Path, what: &str) -> Result<File> {
    use std::io::Write;
    let lock_path = key_path.with_extension("lock");
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("opening {}", lock_path.display()))?;
    if f.try_lock().is_err() {
        let pid = std::fs::read_to_string(&lock_path).unwrap_or_default();
        let pid = pid.trim();
        let by = if pid.is_empty() { String::new() } else { format!(" (pid {pid})") };
        bail!("{what} is already being hosted{by}: one session per room");
    }
    f.set_len(0)?;
    write!(f, "{}", std::process::id())?;
    Ok(f)
}

// ---- known peers --------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownPeer {
    pub label: String,
    pub id: IdentityId,
    /// The host's say on person or bot, over the peer's own.
    pub kind: Option<Kind>,
}

fn peers_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("peers.toml"))
}

pub fn parse_identity_id(hex_id: &str) -> Option<IdentityId> {
    let bytes = hex::decode(hex_id.trim()).ok()?;
    Some(IdentityId(<[u8; 32]>::try_from(bytes.as_slice()).ok()?))
}

fn peer_tables(doc: &DocumentMut) -> impl Iterator<Item = (&str, &Table)> {
    doc.iter().filter_map(|(l, i)| Some((l, i.as_table()?)))
}

pub fn peers() -> Result<Vec<KnownPeer>> {
    let path = peers_path()?;
    let mut doc = read_toml(&path)?;
    if doc.get("version").is_none() && peer_tables(&doc).next().is_some() {
        // From before identities: endpoint ids, which change every session
        // now and so match no one. Drop them, once, and say so.
        let old: Vec<String> = peer_tables(&doc).map(|(l, _)| l.to_string()).collect();
        edit_toml(&path, PEERS_HEADER, |d| {
            for l in &old {
                d.remove(l);
            }
            d.insert("version", value(PEERS_VERSION));
            Ok(())
        })?;
        eprintln!(
            "coroh: known peers saved by an older version were dropped: {}. They were saved by \
             connection, which changes every session now.\nhint: Add them again: /peer add in a session, \
             or coroh peer add <label> <id>",
            old.join(", ")
        );
        doc = read_toml(&path)?;
    }
    let mut out = Vec::new();
    for (label, t) in peer_tables(&doc) {
        let Some(id) = t.get("id").and_then(|v| v.as_str()) else {
            bail!("{}: [{label}] has no id", path.display());
        };
        let Some(id) = parse_identity_id(id) else {
            bail!("{}: [{label}] id isn't an identity id (64 hex)", path.display());
        };
        let kind = match t.get("kind").and_then(|v| v.as_str()) {
            None => None,
            Some(k) => Some(parse_kind(k).with_context(|| {
                format!("{}: [{label}] kind is \"person\" or \"bot\", not {k:?}", path.display())
            })?),
        };
        out.push(KnownPeer { label: label.to_string(), id, kind });
    }
    Ok(out)
}

/// Save `id` as `label`. An id already known under another label moves to
/// this one, keeping its other fields. A label already used by another id
/// is an error, unless `replace`: then `id` takes over the label (and its
/// other fields), since a person has one key.
pub fn add_peer(label: &str, id: IdentityId, replace: bool) -> Result<()> {
    check_name(label)?;
    if label == "version" {
        bail!("\"version\" can't be a label");
    }
    peers()?; // drops pre-identity entries first
    let id_hex = hex_id(&id);
    edit_toml(&peers_path()?, PEERS_HEADER, |doc| {
        doc.insert("version", value(PEERS_VERSION));
        let taken = peer_tables(doc)
            .find(|(l, t)| l.eq_ignore_ascii_case(label) && t.get("id").and_then(|v| v.as_str()) != Some(&id_hex))
            .map(|(l, _)| l.to_string());
        if let Some(taken) = &taken
            && !replace
        {
            bail!(
                "{taken} is already a known peer with a different key\n\n\
                 hint: Add them with a different label: coroh peer add <label> <id>\n\
                 hint: Or, if {taken} told you their key changed: coroh peer add {taken} <id> --replace"
            );
        }
        let old = peer_tables(doc)
            .find(|(_, t)| t.get("id").and_then(|v| v.as_str()) == Some(&id_hex))
            .map(|(l, _)| l.to_string());
        // Replacing: start from the label's own table (its settings stay);
        // this key's old label, if any, goes.
        let from = if replace && taken.is_some() { taken.as_deref() } else { old.as_deref() };
        let mut t = match from {
            Some(from) => doc.remove(from).and_then(|i| i.into_table().ok()).unwrap_or_default(),
            None => Table::new(),
        };
        if let Some(old) = old.as_deref()
            && Some(old) != from
        {
            doc.remove(old);
        }
        t.insert("id", value(&id_hex));
        doc.insert(label, Item::Table(t));
        Ok(())
    })
}

/// Set the host's say on whether a known peer is a person or a bot.
pub fn set_peer_kind(label: &str, kind: Kind) -> Result<()> {
    edit_toml(&peers_path()?, PEERS_HEADER, |doc| {
        let Some(key) = peer_tables(doc).map(|(l, _)| l.to_string()).find(|l| l.eq_ignore_ascii_case(label)) else {
            bail!("no known peer called {label}");
        };
        table(doc, &key)?.insert("kind", value(kind.as_str()));
        Ok(())
    })
}

pub fn remove_peer(label: &str) -> Result<()> {
    peers()?;
    edit_toml(&peers_path()?, PEERS_HEADER, |doc| {
        let Some(key) = peer_tables(doc).map(|(l, _)| l.to_string()).find(|l| l.eq_ignore_ascii_case(label)) else {
            bail!("no known peer called {label}");
        };
        doc.remove(&key);
        Ok(())
    })
}

/// A peer named on the command line: a known peer's label or a raw id.
pub fn resolve_peer(spec: &str, known: &[KnownPeer]) -> Result<IdentityId> {
    if let Some(p) = known.iter().find(|p| p.label.eq_ignore_ascii_case(spec)) {
        return Ok(p.id);
    }
    if let Some(id) = parse_identity_id(spec) {
        return Ok(id);
    }
    bail!("{spec}: not a known peer (`coroh peer ls`) or an identity id")
}

/// `--allow-from-file`: one peer per line (label or id); `#` comments.
/// Anything after the peer is a `key=value` property; none are supported
/// yet, and an unknown one is an error rather than silently ignored.
pub fn parse_allow_file(text: &str, known: &[KnownPeer]) -> Result<Vec<IdentityId>> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        let mut words = line.split_whitespace();
        let Some(spec) = words.next() else { continue };
        if let Some(prop) = words.next() {
            bail!("line {}: {prop}: peer properties aren't supported yet", n + 1);
        }
        out.push(resolve_peer(spec, known).with_context(|| format!("line {}", n + 1))?);
    }
    Ok(out)
}

// ---- toml ---------------------------------------------------------------

fn read_toml(path: &Path) -> Result<DocumentMut> {
    match std::fs::read_to_string(path) {
        Ok(text) => text.parse().with_context(|| format!("reading {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(DocumentMut::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Read, change and write back a TOML file. coroh's header comment is kept
/// at the top: toml_edit hangs a file's leading comment on its first item,
/// so it would leave with that item (or move with it); it's cut out of the
/// text wherever it ended up and written at the top each time.
fn edit_toml(path: &Path, header: &str, f: impl FnOnce(&mut DocumentMut) -> Result<()>) -> Result<()> {
    let mut doc = read_toml(path)?;
    f(&mut doc)?;
    let mut body = doc.to_string();
    for h in std::iter::once(header).chain(OLD_HEADERS.iter().copied()) {
        body = body.replace(h, "");
    }
    let text = format!("{header}\n{}", body.trim_start_matches('\n'));
    create_private_dir(path.parent().expect("config files live in a dir"))?;
    let tmp = path.with_extension("toml.tmp");
    keyfile::write_private(&tmp, &text)?;
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

/// Create `dir` (and parents) readable only by the owner.
fn create_private_dir(dir: &Path) -> Result<()> {
    if dir.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn table<'a>(doc: &'a mut DocumentMut, name: &str) -> Result<&'a mut Table> {
    doc.entry(name)
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_mut()
        .with_context(|| format!("[{name}] isn't a table"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tests share the process env: each test that points
    /// `COROH_CONFIG_DIR` at its own temp dir holds this while it runs.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Tests share the process env: one test drives everything in its own
    /// config dir.
    #[test]
    fn identities_rooms_and_peers_round_trip() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: tests that touch the env hold `ENV_LOCK`.
        unsafe {
            std::env::set_var("COROH_CONFIG_DIR", dir.path());
            std::env::set_var("USER", "Tarq Q");
        }

        // The old single key file becomes an identity named after $USER,
        // and the default.
        let old = iroh::SecretKey::generate();
        keyfile::write_private(&dir.path().join("key"), &hex::encode(old.to_bytes())).unwrap();
        assert_eq!(default_name().unwrap().as_deref(), Some("Tarq-Q"));
        let me = load("Tarq-Q").unwrap();
        assert_eq!(me.id().0, *old.public().as_bytes());
        assert_eq!((me.display.as_str(), me.kind), ("Tarq-Q", Kind::Person));
        assert!(!dir.path().join("key").exists());
        assert_eq!(resolve(None, None).unwrap().name, "Tarq-Q");

        // More identities: only made on purpose; the default stays.
        let bot = create("ci-bot", Some("CI bot"), Kind::Bot).unwrap();
        assert_eq!((bot.display.as_str(), bot.kind), ("CI bot", Kind::Bot));
        assert!(create("ci-bot", None, Kind::Person).unwrap_err().to_string().contains("already"));
        assert_eq!(default_name().unwrap().as_deref(), Some("Tarq-Q"));
        assert_eq!(resolve(Some("ci-bot"), None).unwrap().id(), bot.id());
        // A typo isn't a new identity: it's an error that names the near one.
        let err = load("ci-bto").err().unwrap().to_string();
        let hints = |n: &str| format!("\n\nhint: List all saved identities: coroh id ls\nhint: Create it: coroh id new {n}");
        assert_eq!(err, format!("ci-bto isn't one of your identities. Similar:\n  ci-bot{}", hints("ci-bto")));
        assert_eq!(
            not_found(Store::Identities, "x", &[]),
            "x isn't one of your identities.\n\nhint: Create it: coroh id new x"
        );
        assert!(load("../x").is_err());
        let names: Vec<String> = list().unwrap().into_iter().map(|i| i.name).collect();
        assert_eq!(names, ["ci-bot", "Tarq-Q"]);

        // The default: switch it; it can't go while others exist.
        set_default("ci-bot").unwrap();
        assert_eq!(default_name().unwrap().as_deref(), Some("ci-bot"));
        assert!(remove("ci-bot").unwrap_err().to_string().contains("default first"));
        set_default("Tarq-Q").unwrap();
        set_display_name("Tarq-Q", "Tarq").unwrap();
        assert_eq!(load("Tarq-Q").unwrap().display, "Tarq");
        assert!(set_display_name("nope", "x").is_err());
        let text = std::fs::read_to_string(dir.path().join("identities.toml")).unwrap();
        assert!(text.starts_with(IDENTITIES_HEADER) && text.matches("# coroh identities").count() == 1, "{text}");

        // Several close names: nearest first, then alphabetical; past three,
        // a count.
        let names: Vec<String> =
            ["standups", "standup", "standupx", "standup-eu", "Standup2", "nightly"].map(String::from).to_vec();
        assert_eq!(similar("standupp", &names), ["standup", "Standup2", "standups", "standupx"]);
        assert_eq!(
            not_found(Store::Rooms, "standupp", &names),
            "standupp isn't one of your rooms. Similar:\n  standup\n  Standup2\n  standups\n  …and 1 more\n\n\
             hint: List all saved rooms: coroh room ls\nhint: Create it: coroh room new standupp"
        );

        // Rooms: keys kept, one host each.
        let r = room_create("standup").unwrap();
        assert_eq!(room_load("standup").unwrap().key.to_bytes(), r.key.to_bytes());
        assert!(room_load("stand-up").unwrap_err().to_string().contains("Similar:\n  standup"));
        let held = lock_for_hosting(&r.key_path, "room standup").unwrap();
        let err = lock_for_hosting(&r.key_path, "room standup").unwrap_err().to_string();
        assert!(err.contains("already being hosted") && err.contains(&std::process::id().to_string()), "{err}");
        drop(held);
        room_remove("standup").unwrap();
        assert!(room_list().unwrap().is_empty());

        // The last identity, default or not, can go.
        remove("ci-bot").unwrap();
        remove("Tarq-Q").unwrap();
        assert_eq!(default_name().unwrap(), None);
        assert!(list().unwrap().is_empty());
        // The first one made is the default.
        create("work", None, Kind::Person).unwrap();
        assert_eq!(default_name().unwrap().as_deref(), Some("work"));

        // Peers from before identities are dropped, once.
        let path = dir.path().join("peers.toml");
        std::fs::write(&path, format!("{}\n[old]\nid = \"{}\"\n", OLD_HEADERS[0], "ab".repeat(32))).unwrap();
        assert!(peers().unwrap().is_empty());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with(PEERS_HEADER) && text.contains("version = 2") && !text.contains("[old]"), "{text}");

        // Labels for identity ids; unknown fields and comments survive.
        let a = IdentityId([1; 32]);
        add_peer("alice", a, false).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("[alice]\n", "# my teammate\n[alice]\ngroups = [\"team\"]\nkind = \"bot\"\n"))
            .unwrap();
        assert!(add_peer("ALICE", IdentityId([2; 32]), false).unwrap_err().to_string().contains("already"));
        add_peer("al", a, false).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[al]") && !text.contains("[alice]") && text.contains("groups = [\"team\"]"), "{text}");
        assert_eq!(peers().unwrap(), vec![KnownPeer { label: "al".into(), id: a, kind: Some(Kind::Bot) }]);
        // A label holds one key: a new one is refused, with both ways out…
        let err = add_peer("al", IdentityId([5; 32]), false).unwrap_err().to_string();
        assert_eq!(
            err,
            "al is already a known peer with a different key\n\n\
             hint: Add them with a different label: coroh peer add <label> <id>\n\
             hint: Or, if al told you their key changed: coroh peer add al <id> --replace"
        );
        // …or replaces the old one on request, keeping the label's settings.
        add_peer("al", IdentityId([5; 32]), true).unwrap();
        assert_eq!(peers().unwrap(), vec![KnownPeer { label: "al".into(), id: IdentityId([5; 32]), kind: Some(Kind::Bot) }]);
        assert!(std::fs::read_to_string(&path).unwrap().contains("groups = [\"team\"]"));
        add_peer("al", a, true).unwrap();

        // Resolving: label (any case) or raw id.
        let known = peers().unwrap();
        assert_eq!(resolve_peer("AL", &known).unwrap(), a);
        assert_eq!(resolve_peer(&"03".repeat(32), &known).unwrap(), IdentityId([3; 32]));
        assert!(resolve_peer("bob", &known).is_err());
        let ids = parse_allow_file(&format!("# bots\nal\n\n  {} # raw\n", "03".repeat(32)), &known);
        assert_eq!(ids.unwrap(), vec![a, IdentityId([3; 32])]);
        assert!(parse_allow_file("al can=ask\n", &known).unwrap_err().to_string().contains("properties"));

        // The header stays on top whatever happens to the first table.
        add_peer("zed", IdentityId([4; 32]), false).unwrap();
        add_peer("al2", a, false).unwrap();
        remove_peer("zed").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with(PEERS_HEADER) && text.matches("# coroh known peers").count() == 1, "{text}");
        assert!(text.contains("# my teammate\n[al2]"), "{text}");
        remove_peer("AL2").unwrap();
        assert!(peers().unwrap().is_empty());
        assert!(remove_peer("al").is_err());

        // Prefill helpers.
        assert_eq!(label_from("tarq"), "tarq");
        assert_eq!(label_from("Jo Ann!"), "Jo-Ann");
        assert_eq!(label_from("!!!"), "me");
    }

    /// `pick` (a daemon role's identity) never asks and never makes one.
    #[test]
    fn pick_never_asks_or_creates() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: tests that touch the env hold `ENV_LOCK`.
        unsafe {
            std::env::set_var("COROH_CONFIG_DIR", dir.path());
        }
        // Nothing saved: no default, and nothing was made.
        assert!(matches!(pick(None), Err(PickError::NoDefault(_))));
        assert!(matches!(pick(Some("work")), Err(PickError::Unknown)));
        assert!(list().unwrap().is_empty());
        // A made one, by name; the first is the default.
        let work = create("work", None, Kind::Person).unwrap();
        let got = pick(Some("work")).unwrap();
        assert_eq!((got.name.as_str(), got.id()), ("work", work.id()));
        assert_eq!(pick(None).unwrap().name, "work");
        // Another: by name it is that one, the default stays.
        let second = create("second", None, Kind::Person).unwrap();
        assert_eq!(pick(Some("second")).unwrap().id(), second.id());
        assert_eq!(pick(None).unwrap().id(), work.id());
        // Unknown and invalid names.
        assert!(matches!(pick(Some("nobody")), Err(PickError::Unknown)));
        assert!(matches!(pick(Some("../x")), Err(PickError::Unknown)));
        // Names are exact: another casing is unknown, even where the file
        // system would open the key under it (and miss its kind and name).
        create("ci", Some("CI bot"), Kind::Bot).unwrap();
        assert!(matches!(pick(Some("CI")), Err(PickError::Unknown)));
        assert!(matches!(pick(Some("WORK")), Err(PickError::Unknown)));
        assert!(load("CI").is_err() && load("Second").is_err());
        let ci = pick(Some("ci")).unwrap();
        assert_eq!((ci.kind, ci.display.as_str()), (Kind::Bot, "CI bot"));
        // A key file that can't be read is a failure, not unknown.
        std::fs::write(key_path(dir.path(), "second"), "not a key").unwrap();
        assert!(matches!(pick(Some("second")), Err(PickError::Failed(_))));
    }
}
