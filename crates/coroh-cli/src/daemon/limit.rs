//! The size warning (protocol v15): one setting of this daemon's person for
//! the room, held in memory and back at its default when the room ends.
//!
//! It governs what THIS side takes in (a fetch, a clone, a taken offer) and
//! what new files THIS side's snapshot of uncommitted work carries. A sender
//! never refuses for its receiver. A transfer that passes a threshold stops,
//! keeps nothing and answers [`Over`]: the size, the threshold and how to go
//! on ([`PROCEED`]). Raising it or turning it off
//! (`POST /v1/limit`) needs the key the share or the join was made with,
//! which only the person's own controls send; going back to the default
//! needs the token only. What a transfer may do is read when it starts.
//!
//! Whatever it says, the bounds that protect the process stay (parsing,
//! depth, memory, the 64 MiB of one snapshotted file), and so does the
//! check of the free disk.

use std::sync::{Arc, Mutex};

use coroh_git::clone::{CloneLimits, TreeOver, TreeSize};
use coroh_git::limits::PACK_OBJECTS_HARD;
use coroh_git::{IngestLimits, NewFiles};
use serde_json::{Value, json};

use super::feed::{Feed, event};
use super::store::{count_text, size_text};

/// Largest size a person can raise the warning to (1 PiB).
pub(crate) const RAISED_MAX: u64 = 1 << 50;

/// How to go on after a transfer stopped at the warning, without the first
/// sentence that says what was kept (nothing).
const PROCEED: &str = "To go ahead, the person at this end runs /coroh limit <size> (for example /coroh limit 4g) or /coroh limit off, or presses Allow bigger in the coroh pane; then ask again. A tool cannot change it.";

/// Where a person's size warning stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Limit {
    #[default]
    Default,
    /// Sizes up to this many bytes, and any count.
    Raised(u64),
    Off,
}

impl Limit {
    /// The threshold in bytes whose default is `default`: never below it.
    pub fn bytes(self, default: u64) -> Option<u64> {
        match self {
            Limit::Default => Some(default),
            Limit::Raised(n) => Some(n.max(default)),
            Limit::Off => None,
        }
    }

    /// A threshold that is not in bytes (a count, a wall clock): it holds
    /// at the default only.
    pub fn count<T>(self, default: T) -> Option<T> {
        (self == Limit::Default).then_some(default)
    }

    /// What a received pack may be; `d` holds the defaults.
    pub fn ingest(self, d: &IngestLimits) -> IngestLimits {
        IngestLimits {
            max_objects: d.max_objects.and_then(|n| self.count(n)),
            max_bytes: d.max_bytes.and_then(|n| self.bytes(n)),
            wall_clock: d.wall_clock.and_then(|w| self.count(w)),
            ..d.clone()
        }
    }

    /// What a clone may write out.
    pub fn clone_tree(self, d: &CloneLimits) -> CloneLimits {
        CloneLimits {
            tree_files: d.tree_files.and_then(|n| self.count(n)),
            tree_folders: d.tree_folders.and_then(|n| self.count(n)),
            tree_bytes: d.tree_bytes.and_then(|n| self.bytes(n)),
            checkout_wall_clock: d.checkout_wall_clock.and_then(|w| self.count(w)),
            ..d.clone()
        }
    }

    /// The new files a snapshot takes in.
    pub fn new_files(self, d: &NewFiles) -> NewFiles {
        let most = coroh_git::limits::TRACKED_FILE_BYTES;
        NewFiles { one: self.bytes(d.one).unwrap_or(most).min(most), total: d.total.and_then(|n| self.bytes(n)) }
    }

    /// `limit` in `/v1/state`, the `limit` event and the route's answer:
    /// `{mode, bytes?}`.
    pub fn json(self) -> Value {
        match self {
            Limit::Default => json!({ "mode": "default" }),
            Limit::Raised(n) => json!({ "mode": "raised", "bytes": n }),
            Limit::Off => json!({ "mode": "off" }),
        }
    }
}

/// The daemon's one setting.
pub(crate) struct SizeWarning {
    feed: Arc<Feed>,
    now: Mutex<Limit>,
}

impl SizeWarning {
    pub fn new(feed: Arc<Feed>) -> Arc<SizeWarning> {
        Arc::new(SizeWarning { feed, now: Mutex::default() })
    }

    pub fn get(&self) -> Limit {
        *self.now.lock().unwrap()
    }

    /// Set it, with a `limit` event if that changed it. The caller has
    /// checked that the person asked.
    pub fn set(&self, to: Limit) {
        let mut now = self.now.lock().unwrap();
        if std::mem::replace(&mut *now, to) != to {
            // Under the lock, so the last event is what holds.
            self.feed.push(event("limit", to.json()));
        }
    }

    /// The room ended.
    pub fn reset(&self) {
        self.set(Limit::Default);
    }
}

/// A transfer that stopped at the warning, or at the bound on objects that
/// no warning moves: what of it, how much, and where that stood. Numbers
/// only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Over {
    /// More than [`PACK_OBJECTS_HARD`], in a fetch or in an offer.
    HardObjects { offer: Option<u32>, objects: u32 },
    /// Known from the header, before a byte of the pack is read.
    PackObjects { objects: u32, threshold: u32 },
    /// `size` had arrived.
    PackBytes { size: u64, objects: u32, threshold: u64 },
    /// `size` of this pack had arrived, on top of `kept` in this room.
    RoomBytes { size: u64, kept: u64, threshold: u64 },
    /// What a clone would write out.
    Tree { over: TreeOver, size: TreeSize, threshold: u64 },
    OfferCommits { offer: u32, commits: u32, threshold: u32 },
    OfferObjects { offer: u32, objects: u32, threshold: u32 },
    OfferBytes { offer: u32, size: u64, threshold: u64 },
    /// As [`Over::RoomBytes`], of the offers taken.
    OffersKept { offer: u32, size: u64, kept: u64, threshold: u64 },
}

/// The error code of an [`Over`] the person can let through.
const OVER_LIMIT: &str = "over_limit";

impl Over {
    /// The stop of a pack of `objects`, whatever the warning says.
    pub fn hard(offer: Option<u32>, objects: u32) -> Option<Over> {
        (objects > PACK_OBJECTS_HARD).then_some(Over::HardObjects { offer, objects })
    }

    pub fn code(self) -> &'static str {
        match self {
            Over::HardObjects { .. } => "too_many_objects",
            _ => OVER_LIMIT,
        }
    }

    /// `{what, size, threshold, known}` and the other numbers of its
    /// sentence. `known`: `size` is all there is, not what had arrived.
    fn json(self) -> Value {
        match self {
            Over::HardObjects { offer, objects } => {
                let mut v = json!({ "what": "hard_objects", "size": objects, "threshold": PACK_OBJECTS_HARD, "known": true });
                if let Some(offer) = offer {
                    v["offer"] = json!(offer);
                }
                v
            }
            Over::PackObjects { objects, threshold } => {
                json!({ "what": "pack_objects", "size": objects, "threshold": threshold, "known": true })
            }
            Over::PackBytes { size, objects, threshold } => {
                json!({ "what": "pack_bytes", "size": size, "threshold": threshold, "known": false, "objects": objects })
            }
            Over::RoomBytes { size, kept, threshold } => {
                json!({ "what": "room_bytes", "size": size, "threshold": threshold, "known": false, "kept": kept })
            }
            Over::Tree { over, size, threshold } => {
                let (what, n) = match over {
                    TreeOver::Bytes => ("tree_bytes", size.bytes),
                    TreeOver::Files => ("tree_files", size.files),
                    TreeOver::Folders => ("tree_folders", size.folders),
                };
                json!({
                    "what": what, "size": n, "threshold": threshold, "known": true,
                    "bytes": size.bytes, "files": size.files, "folders": size.folders,
                })
            }
            Over::OfferCommits { offer, commits, threshold } => {
                json!({ "what": "offer_commits", "size": commits, "threshold": threshold, "known": true, "offer": offer })
            }
            Over::OfferObjects { offer, objects, threshold } => {
                json!({ "what": "offer_objects", "size": objects, "threshold": threshold, "known": true, "offer": offer })
            }
            Over::OfferBytes { offer, size, threshold } => {
                json!({ "what": "offer_bytes", "size": size, "threshold": threshold, "known": false, "offer": offer })
            }
            Over::OffersKept { offer, size, kept, threshold } => {
                json!({
                    "what": "offers_kept_bytes", "size": size, "threshold": threshold, "known": false,
                    "offer": offer, "kept": kept,
                })
            }
        }
    }

    /// Its sentence, fit for a model: numbers and our own words.
    pub fn message(self) -> String {
        let n = |n: u32| count_text(n as usize);
        let what = match self {
            Over::HardObjects { offer, objects } => {
                let what = offer.map_or("not fetched: the pack".into(), |id| format!("not taken: offer {id}"));
                return format!(
                    "{what} has {} objects, and coroh takes in at most {} at once. Nothing was kept. No size warning stopped it: /coroh limit cannot change that.",
                    n(objects),
                    n(PACK_OBJECTS_HARD)
                );
            }
            Over::PackObjects { objects, threshold } => format!(
                "not fetched: the pack has {} objects and your size warning is at {} objects.",
                n(objects),
                n(threshold)
            ),
            Over::PackBytes { size, objects, threshold } => format!(
                "stopped at {}: the pack is larger than your size warning ({}); it has {} objects and its whole size is known only when it has arrived.",
                size_text(size),
                size_text(threshold),
                n(objects)
            ),
            Over::RoomBytes { size, kept, threshold } => format!(
                "stopped: with this pack ({} so far) the code fetched in this room would pass your size warning ({}; {} kept so far).",
                size_text(size),
                size_text(threshold),
                size_text(kept)
            ),
            Over::Tree { over, size, threshold } => format!(
                "not copied: the files would take {} ({} files, {} folders) and your size warning is at {}.",
                size_text(size.bytes),
                count_text(size.files as usize),
                count_text(size.folders as usize),
                match over {
                    TreeOver::Bytes => size_text(threshold),
                    TreeOver::Files => format!("{} files", count_text(threshold as usize)),
                    TreeOver::Folders => format!("{} folders", count_text(threshold as usize)),
                }
            ),
            Over::OfferCommits { offer, commits, threshold } => format!(
                "not taken: offer {offer} has {} commits and your size warning is at {} commits.",
                n(commits),
                n(threshold)
            ),
            Over::OfferObjects { offer, objects, threshold } => format!(
                "not taken: offer {offer} has {} objects and your size warning is at {} objects.",
                n(objects),
                n(threshold)
            ),
            Over::OfferBytes { offer, size, threshold } => format!(
                "stopped at {}: offer {offer} is larger than your size warning ({}).",
                size_text(size),
                size_text(threshold)
            ),
            Over::OffersKept { offer, size, kept, threshold } => format!(
                "stopped: with offer {offer} ({} so far) the work kept in this room would pass your size warning ({}; {} kept so far).",
                size_text(size),
                size_text(threshold),
                size_text(kept)
            ),
        };
        format!("{what} Nothing was kept. {PROCEED}")
    }
}

/// The sentence of a transfer that ran into its wall clock, which holds at
/// the default only; `timeout` is its fixed sentence, without a full stop.
pub(crate) fn wall_clock_message(timeout: &str) -> String {
    format!("{timeout}. Transfers have ten minutes while the size warning is at its defaults. {PROCEED}")
}

/// `error` of a job or a refused start: `{code, message}`, an [`Over`]'s
/// numbers, and `wall_clock: true` for a `timeout` that only the default
/// makes (`late`, [`wall_clock_message`]).
pub(crate) fn failure_json(code: &str, message: &str, over: Option<Over>, late: bool) -> Value {
    let mut v = json!({ "code": code, "message": message });
    if late {
        v["wall_clock"] = json!(true);
    }
    if let Some(Value::Object(more)) = over.map(Over::json) {
        v.as_object_mut().expect("an object").extend(more);
    }
    v
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const MIB: u64 = 1024 * 1024;

    #[test]
    fn a_warning_is_only_ever_raised() {
        for (l, bytes, count) in [
            (Limit::Default, Some(100), Some(7)),
            (Limit::Raised(1), Some(100), None),
            (Limit::Raised(1000), Some(1000), None),
            (Limit::Off, None, None),
        ] {
            assert_eq!((l.bytes(100), l.count(7)), (bytes, count), "{l:?}");
        }

        let d = IngestLimits::default();
        let i = Limit::Default.ingest(&d);
        assert_eq!((i.max_objects, i.max_bytes, i.wall_clock), (Some(2_000_000), Some(512 * MIB), Some(Duration::from_secs(600))));
        let i = Limit::Raised(4096 * MIB).ingest(&d);
        assert_eq!((i.max_objects, i.max_bytes, i.wall_clock), (None, Some(4096 * MIB), None));
        let i = Limit::Off.ingest(&d);
        assert_eq!((i.max_objects, i.max_bytes, i.wall_clock), (None, None, None));
        assert_eq!(i.disk_floor, d.disk_floor, "the disk is checked all the same");

        let d = CloneLimits::default();
        let c = Limit::Raised(1).clone_tree(&d);
        assert_eq!((c.tree_bytes, c.tree_files, c.tree_folders, c.checkout_wall_clock), (d.tree_bytes, None, None, None));
        let c = Limit::Off.clone_tree(&d);
        assert_eq!((c.tree_bytes, c.disk_floor), (None, d.disk_floor));

        // One file of a snapshot is read whole: 64 MiB, whatever it says.
        let d = NewFiles::default();
        for (l, one, total) in [
            (Limit::Default, 8 * MIB, Some(64 * MIB)),
            (Limit::Raised(MIB), 8 * MIB, Some(64 * MIB)),
            (Limit::Raised(16 * MIB), 16 * MIB, Some(64 * MIB)),
            (Limit::Raised(500 * MIB), 64 * MIB, Some(500 * MIB)),
            (Limit::Off, 64 * MIB, None),
        ] {
            assert_eq!(l.new_files(&d), NewFiles { one, total }, "{l:?}");
        }
    }

    #[tokio::test]
    async fn a_change_is_one_event_and_the_room_ends_it() {
        let feed = Arc::new(Feed::new(super::super::feed::Limits::default()));
        let w = SizeWarning::new(feed.clone());
        w.reset();
        assert_eq!(feed.newest(), 0, "nothing changed");
        w.set(Limit::Raised(5));
        w.set(Limit::Raised(5));
        w.set(Limit::Off);
        assert_eq!(w.get(), Limit::Off);
        w.reset();
        assert_eq!((w.get(), feed.newest()), (Limit::Default, 3));
        let events: Value = serde_json::from_str(&feed.poll(Some(0), Duration::ZERO).await.0).unwrap();
        let of = |i: usize| (events["events"][i]["mode"].clone(), events["events"][i]["bytes"].clone());
        assert_eq!([of(0), of(1), of(2)], [(json!("raised"), json!(5)), (json!("off"), Value::Null), (json!("default"), Value::Null)]);
    }

    /// Plan §2's sentences, whole.
    #[test]
    fn over_the_warning_says_the_size_the_threshold_and_what_to_do() {
        const TAIL: &str = " Nothing was kept. To go ahead, the person at this end runs /coroh limit <size> (for example /coroh limit 4g) or /coroh limit off, or presses Allow bigger in the coroh pane; then ask again. A tool cannot change it.";
        let tree = TreeSize { files: 210_000, folders: 9, bytes: 3 * 1024 * MIB };
        let all = [
            (
                Over::PackObjects { objects: 2_400_000, threshold: 2_000_000 },
                "not fetched: the pack has 2,400,000 objects and your size warning is at 2,000,000 objects.",
                json!({ "what": "pack_objects", "size": 2_400_000, "threshold": 2_000_000, "known": true }),
            ),
            (
                Over::PackBytes { size: 513 * MIB, objects: 1200, threshold: 512 * MIB },
                "stopped at 513.0 MiB: the pack is larger than your size warning (512.0 MiB); it has 1,200 objects and its whole size is known only when it has arrived.",
                json!({ "what": "pack_bytes", "size": 513 * MIB, "threshold": 512 * MIB, "known": false, "objects": 1200 }),
            ),
            (
                Over::RoomBytes { size: MIB, kept: 1023 * MIB, threshold: 1024 * MIB },
                "stopped: with this pack (1.0 MiB so far) the code fetched in this room would pass your size warning (1.0 GiB; 1023.0 MiB kept so far).",
                json!({ "what": "room_bytes", "size": MIB, "threshold": 1024 * MIB, "known": false, "kept": 1023 * MIB }),
            ),
            (
                Over::Tree { over: TreeOver::Bytes, size: tree, threshold: 2048 * MIB },
                "not copied: the files would take 3.0 GiB (210,000 files, 9 folders) and your size warning is at 2.0 GiB.",
                json!({ "what": "tree_bytes", "size": 3072 * MIB, "threshold": 2048 * MIB, "known": true, "bytes": 3072 * MIB, "files": 210_000, "folders": 9 }),
            ),
            (
                Over::Tree { over: TreeOver::Files, size: tree, threshold: 200_000 },
                "not copied: the files would take 3.0 GiB (210,000 files, 9 folders) and your size warning is at 200,000 files.",
                json!({ "what": "tree_files", "size": 210_000, "threshold": 200_000, "known": true, "bytes": 3072 * MIB, "files": 210_000, "folders": 9 }),
            ),
            (
                Over::Tree { over: TreeOver::Folders, size: tree, threshold: 8 },
                "not copied: the files would take 3.0 GiB (210,000 files, 9 folders) and your size warning is at 8 folders.",
                json!({ "what": "tree_folders", "size": 9, "threshold": 8, "known": true, "bytes": 3072 * MIB, "files": 210_000, "folders": 9 }),
            ),
            (
                Over::OfferCommits { offer: 3, commits: 1001, threshold: 1000 },
                "not taken: offer 3 has 1,001 commits and your size warning is at 1,000 commits.",
                json!({ "what": "offer_commits", "size": 1001, "threshold": 1000, "known": true, "offer": 3 }),
            ),
            (
                Over::OfferObjects { offer: 3, objects: 200_001, threshold: 200_000 },
                "not taken: offer 3 has 200,001 objects and your size warning is at 200,000 objects.",
                json!({ "what": "offer_objects", "size": 200_001, "threshold": 200_000, "known": true, "offer": 3 }),
            ),
            (
                Over::OfferBytes { offer: 3, size: 257 * MIB, threshold: 256 * MIB },
                "stopped at 257.0 MiB: offer 3 is larger than your size warning (256.0 MiB).",
                json!({ "what": "offer_bytes", "size": 257 * MIB, "threshold": 256 * MIB, "known": false, "offer": 3 }),
            ),
            (
                Over::OffersKept { offer: 3, size: 0, kept: 1024 * MIB, threshold: 1024 * MIB },
                "stopped: with offer 3 (0 B so far) the work kept in this room would pass your size warning (1.0 GiB; 1.0 GiB kept so far).",
                json!({ "what": "offers_kept_bytes", "size": 0, "threshold": 1024 * MIB, "known": false, "offer": 3, "kept": 1024 * MIB }),
            ),
        ];
        for (over, sentence, numbers) in all {
            let m = over.message();
            assert_eq!(m, format!("{sentence}{TAIL}"));
            let mut want = numbers;
            want["code"] = json!("over_limit");
            want["message"] = json!(m);
            assert_eq!(failure_json(over.code(), &m, Some(over), false), want);
        }
        // The bound no warning moves: its own code, and nothing to raise.
        assert_eq!((Over::hard(None, PACK_OBJECTS_HARD), Over::hard(Some(3), PACK_OBJECTS_HARD)), (None, None));
        for (offer, start) in [(None, "not fetched: the pack"), (Some(3), "not taken: offer 3")] {
            let over = Over::hard(offer, 8_400_000).unwrap();
            let m = over.message();
            assert_eq!(m, format!("{start} has 8,400,000 objects, and coroh takes in at most 8,000,000 at once. Nothing was kept. No size warning stopped it: /coroh limit cannot change that."));
            let v = failure_json(over.code(), &m, Some(over), false);
            assert_eq!((&v["code"], &v["size"], &v["threshold"]), (&json!("too_many_objects"), &json!(8_400_000), &json!(8_000_000)));
            assert_eq!(v["offer"], json!(offer));
        }
        let late = wall_clock_message("too slow; nothing was kept");
        assert!(late.starts_with("too slow; nothing was kept. Transfers have ten minutes while the size warning is at its defaults. To go ahead, "), "{late}");
        assert_eq!(late.to_lowercase().matches("nothing was kept").count(), 1);
        assert_eq!(failure_json("busy", "x", None, false), json!({ "code": "busy", "message": "x" }));
        assert_eq!(failure_json("timeout", "x", None, true), json!({ "code": "timeout", "message": "x", "wall_clock": true }));
    }
}
