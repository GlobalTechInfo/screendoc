//! Schema fixtures: a third-party reader's view of the public format.
//!
//! These parse committed fixture files (no screendoc internals needed)
//! and pin the compatibility rules from `docs/event-schema.md`: legacy
//! sessions without a version are v1, unknown event types and fields are
//! tolerated, and every documented event type parses.

use sdoc_core::event::{EVENT_SCHEMA_VERSION, Event, Meta};
use sdoc_core::markers::MarkerRecord;
use sdoc_core::schema::is_supported;

const EVENTS_V1: &str = include_str!("fixtures/events-v1.jsonl");
const EVENTS_UNKNOWN: &str = include_str!("fixtures/events-v1-unknown.jsonl");
const MARKERS_V1: &str = include_str!("fixtures/markers-v1.jsonl");
const META_LEGACY: &str = include_str!("fixtures/meta-legacy.json");
const META_V1: &str = include_str!("fixtures/meta-v1.json");

#[test]
fn documented_sample_parses_without_internals() {
    let events: Vec<Event> = EVENTS_V1.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(events.len(), 7);
    assert!(matches!(events[0], Event::SessionStart { .. }));
    assert!(matches!(events[1], Event::Command { seq: 1, .. }));
    assert!(matches!(events[2], Event::Chapter { .. }));
    assert!(matches!(events[3], Event::Resize { .. }));
    assert!(matches!(events[5], Event::Bookmark { .. }), "bookmark wire format is pinned");
    assert!(matches!(events[6], Event::SessionEnd { .. }));
    // Timestamps are non-decreasing in the sample.
    let times: Vec<u64> = events.iter().map(|e| e.at_ms()).collect();
    assert!(times.windows(2).all(|w| w[0] <= w[1]), "{times:?}");

    let markers: Vec<MarkerRecord> =
        MARKERS_V1.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(markers.len(), 3);
}

#[test]
fn unknown_events_and_fields_do_not_break_readers() {
    let events: Vec<Event> =
        EVENTS_UNKNOWN.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(events.len(), 3);
    assert!(matches!(events[1], Event::Unknown), "unknown types are skipped, not fatal");
    // A known event with an extra field still parses.
    assert!(matches!(events[2], Event::Command { seq: 1, .. }));
}

#[test]
fn legacy_and_current_metadata_both_read() {
    let legacy: Meta = serde_json::from_str(META_LEGACY).unwrap();
    assert_eq!(legacy.schema_version(), 1, "missing version means v1");
    assert!(is_supported(legacy.schema_version()));

    let current: Meta = serde_json::from_str(META_V1).unwrap();
    assert_eq!(current.schema_version(), EVENT_SCHEMA_VERSION);
    assert!(is_supported(current.schema_version()));
    assert_eq!(current.state(), sdoc_core::Lifecycle::Finalized);
}
