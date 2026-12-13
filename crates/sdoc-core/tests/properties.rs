//! Property-based tests for event and session invariants (proptest).
//!
//! These complement the example-based tests: for arbitrary inputs they assert
//! structural invariants (round-trips, idempotence, chunk invariance) that
//! hold for every value, and shrink counterexamples when they do not.

use proptest::prelude::*;
use sdoc_core::{
    CastWriter, ChapterSource, Event, MarkerReader, Mode, Session, SessionKey, Size,
    cast_read::parse_cast_text, encryption::FileKind, encryption::RecordLog, strip_ansi,
};

/// Arbitrary terminal sizes (never zero: a terminal has at least one cell).
fn arb_size() -> impl Strategy<Value = Size> {
    (1u16..300, 1u16..120).prop_map(|(cols, rows)| Size { cols, rows })
}

/// Arbitrary events, every variant covered.
fn arb_event() -> impl Strategy<Value = Event> {
    prop_oneof![
        (any::<u64>(), prop::option::of(any::<String>()), arb_size())
            .prop_map(|(at_ms, shell, size)| Event::SessionStart { at_ms, shell, size }),
        (any::<u64>(), any::<u64>(), any::<i32>(), any::<String>()).prop_map(
            |(at_ms, seq, exit_code, command)| Event::Command { at_ms, seq, exit_code, command }
        ),
        (
            any::<u64>(),
            any::<String>(),
            prop_oneof![Just(ChapterSource::Auto), Just(ChapterSource::Manual)]
        )
            .prop_map(|(at_ms, title, source)| Event::Chapter { at_ms, title, source }),
        (any::<u64>(), arb_size()).prop_map(|(at_ms, size)| Event::Resize { at_ms, size }),
        (any::<u64>(), any::<String>())
            .prop_map(|(at_ms, reason)| Event::SessionEnd { at_ms, reason }),
        (any::<u64>(), any::<String>()).prop_map(|(at_ms, title)| Event::Bookmark { at_ms, title }),
        Just(Event::Unknown),
    ]
}

proptest! {
    /// Every event survives JSON exactly (the persisted format).
    #[test]
    fn event_json_roundtrip(ev in arb_event()) {
        let text = serde_json::to_string(&ev).expect("serialize");
        let back: Event = serde_json::from_str(&text).expect("deserialize");
        prop_assert_eq!(back, ev);
    }

    /// Unknown fields never break a reader (forward compatibility).
    #[test]
    fn unknown_fields_are_tolerated(ev in arb_event()) {
        let mut v = serde_json::to_value(&ev).expect("serialize");
        if let Some(obj) = v.as_object_mut() {
            obj.insert("future_field".into(), serde_json::json!({"x": 1}));
        }
        let back: Event = serde_json::from_value(v).expect("extra fields are ignored");
        prop_assert_eq!(back, ev);
    }

    /// The cast writer's output parses back to the same output events.
    ///
    /// Times are bounded to a day (far beyond any real session) because the
    /// cast format stores seconds as f64, which is not millisecond-exact for
    /// arbitrarily large values.
    #[test]
    fn cast_roundtrip(
        size in arb_size(),
        events in prop::collection::vec((0u64..86_400_000u64, any::<String>()), 0..20),
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("p.cast");
        let mut w = CastWriter::new(&path, size).expect("writer");
        for (ms, data) in &events {
            w.output(*ms, data).expect("write");
        }
        w.finish().expect("finish");
        let text = std::fs::read_to_string(&path).expect("read");
        let parsed = parse_cast_text(&text).expect("parse");
        let expected: Vec<(u64, &str)> = events
            .iter()
            .filter(|(_, d)| !d.is_empty())
            .map(|(ms, d)| (*ms, d.as_str()))
            .collect();
        let got: Vec<(u64, &str)> = parsed
            .events
            .iter()
            .filter(|e| e.ty == "o")
            .map(|e| ((e.t * 1000.0).round() as u64, e.data.as_str()))
            .collect();
        prop_assert_eq!(got, expected);
        prop_assert_eq!(parsed.cols, Some(size.cols));
        prop_assert_eq!(parsed.rows, Some(size.rows));
    }

    /// Marker demultiplexing does not depend on how the byte stream is
    /// chunked (the pty delivers arbitrary chunk boundaries).
    #[test]
    fn marker_demux_is_chunk_invariant(
        data in prop::collection::vec(any::<u8>(), 0..400),
        cuts in prop::collection::vec(0usize..400, 0..8),
    ) {
        let mut whole = MarkerReader::new();
        let (mut clean, mut marks) = whole.feed(&data);
        whole.flush(&mut clean);
        let _ = &mut marks;

        let mut sorted: Vec<usize> = cuts.into_iter().filter(|c| *c < data.len()).collect();
        sorted.sort_unstable();
        sorted.dedup();
        let mut reader = MarkerReader::new();
        let mut clean_chunked = Vec::new();
        let mut marks_chunked = Vec::new();
        let mut prev = 0;
        for cut in sorted.iter().copied().chain(std::iter::once(data.len())) {
            let (c, m) = reader.feed(&data[prev..cut]);
            clean_chunked.extend(c);
            marks_chunked.extend(m);
            prev = cut;
        }
        reader.flush(&mut clean_chunked);
        prop_assert_eq!(clean_chunked, clean);
        prop_assert_eq!(marks_chunked, marks);
    }

    /// Generated ids are always valid, and anything accepted is a single
    /// safe path component.
    #[test]
    fn accepted_session_ids_are_safe(s in any::<String>()) {
        prop_assert!(Session::validate_id(&sdoc_core::session::new_session_id()).is_ok());
        if Session::validate_id(&s).is_ok() {
            prop_assert!(!s.is_empty());
            prop_assert!(s != "." && s != "..");
            prop_assert!(!s.contains('/') && !s.contains('\\') && !s.contains('\0'));
        }
    }

    /// An encrypted record log reads back exactly what was appended.
    #[test]
    fn encrypted_log_roundtrip(
        seed in any::<[u8; 32]>(),
        records in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..64), 0..8),
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("l.enc");
        let key = SessionKey::from_bytes(seed);
        let mut log = RecordLog::create(&path, key.clone(), FileKind::Events).expect("create");
        let mut expected = Vec::new();
        for r in &records {
            log.append(r).expect("append");
            expected.extend_from_slice(r);
        }
        log.finish().expect("finish");
        let read = key.read_log(&path).expect("read");
        prop_assert_eq!(read.plaintext, expected.clone());
        prop_assert!(read.complete);
        prop_assert_eq!(read.records, records.len() as u64);
        // The bytes on disk never contain the plaintext of a non-empty record.
        let raw = std::fs::read(&path).expect("raw");
        if expected.len() > 8 {
            prop_assert!(!raw.windows(expected.len()).any(|w| w == expected.as_slice()));
        }
    }

    /// ANSI stripping is idempotent and leaves no escape byte.
    #[test]
    fn strip_ansi_is_idempotent(s in any::<String>()) {
        let once = strip_ansi(&s);
        let twice = strip_ansi(&once);
        prop_assert_eq!(&once, &twice);
        prop_assert!(!once.contains('\x1b'));
    }

    /// Comparing a session with itself is always identical (deterministic).
    #[test]
    fn self_comparison_is_identical(
        commands in prop::collection::vec(any::<String>(), 0..8),
    ) {
        let meta = sdoc_core::Meta {
            id: sdoc_core::session::new_session_id(),
            lifecycle: None,
            started_unix_ms: 0,
            shell: None,
            cwd: None,
            mode: Mode::Wrapper,
            video: true,
            pane_target: None,
            duration_ms: None,
            title: None,
            group: None,
            event_schema: None,
            git: None,
        };
        let s = Session::create(&meta).expect("create");
        for (i, c) in commands.iter().enumerate() {
            s.append_event(&Event::Command {
                at_ms: i as u64,
                seq: i as u64 + 1,
                exit_code: 0,
                command: c.clone(),
            })
            .expect("append");
        }
        let c = sdoc_core::compare::compare(
            &s,
            &s,
            &sdoc_core::CompareOptions::default(),
        )
        .expect("compare");
        prop_assert!(c.identical());
        s.remove().expect("remove");
    }
}
