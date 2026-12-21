//! coroh-git applies its own copies of the protocol's bounds (it doesn't
//! depend on coroh-proto). This is the one place both crates are visible:
//! each copy must equal the protocol's, so a change to one without the
//! other fails here.

use coroh_git::limits as git;
use coroh_proto::sync as proto;

#[test]
fn coroh_git_limits_equal_the_protocol_bounds() {
    assert_eq!(git::STATUS_ENTRIES, proto::STATUS_ENTRIES_MAX);
    assert_eq!(git::STATUS_BYTES, proto::STATUS_BYTES_MAX);
    assert_eq!(git::PATH_BYTES, proto::PATH_MAX);
    assert_eq!(git::NEW_FILE_BYTES, proto::NEW_FILE_MAX);
    assert_eq!(git::NEW_FILES_TOTAL_BYTES, proto::NEW_FILES_TOTAL_MAX);
    assert_eq!(git::DIFF_BYTES, proto::DIFF_TEXT_MAX);
    assert_eq!(git::HAVES, proto::HAVES_MAX);
    assert_eq!(git::INFO_ROOTS, proto::INFO_ROOTS_MAX);
    assert_eq!(git::INFO_ANCESTORS, proto::INFO_ANCESTORS_MAX);
    assert_eq!(git::INFO_WALK, proto::INFO_WALK_MAX);
    assert_eq!(git::PACK_OBJECTS, proto::PACK_OBJECTS_MAX);
    assert_eq!(git::PACK_BYTES, proto::PACK_BYTES_DEFAULT);
    assert_eq!(git::ALLOC_BYTES, proto::INGEST_ALLOC_MAX);
    assert_eq!(git::INGEST_WALL_CLOCK, proto::INGEST_WALL_CLOCK);
    assert_eq!(git::TREE_ENTRIES, proto::WALK_ENTRIES_MAX);
    assert_eq!(git::TREE_DEPTH, proto::TREE_DEPTH_MAX);
    assert_eq!(git::ENTRIES_PER_TREE, proto::TREE_ENTRIES_MAX);
    assert_eq!(git::GITMODULES_BYTES, proto::GITMODULES_MAX);
    assert_eq!(git::DISK_FLOOR, proto::DISK_FLOOR);
    assert_eq!(git::DISK_CHECK_EVERY, proto::DISK_CHECK_EVERY);
}

/// The bounds of one offered pack (protocol v11).
#[test]
fn coroh_git_offer_limits_equal_the_protocol_bounds() {
    use coroh_proto::offer;
    assert_eq!(git::OFFER_PACK_BYTES, offer::OFFER_PACK_BYTES);
    assert_eq!(git::OFFER_PACK_OBJECTS, offer::OFFER_PACK_OBJECTS);
    assert_eq!(git::OFFER_COMMITS, offer::OFFER_COMMITS_MAX);
}

/// coroh-git's own extra bounds sit inside the protocol's.
#[test]
fn coroh_git_extra_limits_fit_inside_the_protocol() {
    // One file's share of a full diff is coroh-git's alone.
    const { assert!(git::DIFF_FILE_BYTES <= proto::DIFF_TEXT_MAX) };
    const { assert!(git::LINK_TARGET_BYTES as usize <= proto::PATH_MAX) };
}
