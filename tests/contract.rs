//! The ingest/v1 types: invalid values cannot be built, and what serializes fits the schema.
use serde_json::json;
use spendbranch::contract::*;
use std::{fs, path::Path};
use uuid::Uuid;

fn schema() -> jsonschema::Validator {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("schema/ingest-v1.json");
    jsonschema::validator_for(&serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap())
        .unwrap()
}

fn observation() -> UsageObservation {
    UsageObservation {
        source: Source::Codex,
        external_session_id: ExternalId::new("sess_1").unwrap(),
        external_event_id: ExternalId::new("resp_1").unwrap(),
        occurred_at: Iso::parse("2026-01-01T10:00:00-03:00").unwrap(),
        model: Model::new("gpt-test-1").unwrap(),
        agent_role: AgentRole::Main,
        counters: UsageCounters {
            input_tokens: Count::new(1).unwrap(),
            output_tokens: Count::UNKNOWN,
            cache_read_tokens: Count::new(0).unwrap(),
            cache_write_tokens: Count::new(0).unwrap(),
            reasoning_tokens: Count::new(0).unwrap(),
            cache_write_1h_tokens: None,
            web_search_requests: None,
        },
        origin: CounterOrigin::ReportedDelta,
        parser_version: ParserVersion::new("codex/v2").unwrap(),
        source_version: None,
        payer_account_ref: None,
        payer_evidence: None,
        billing_mode: None,
        speed: None,
        inference_region: None,
        repository: Repository::new("github.com/acme/portal"),
        branch: Branch::new("feat/x"),
    }
}

#[test]
fn text_types_enforce_their_patterns() {
    let long = |n: usize| "a".repeat(n);
    assert!(ExternalId::new("a:b_c-1").is_some());
    assert!(ExternalId::new(&long(128)).is_some());
    for bad in ["", "has space", "dot.dot", "ünï", &long(129)] {
        assert!(ExternalId::new(bad).is_none(), "{bad:?}");
    }
    assert!(Model::new("<synthetic>").is_some() && Model::new("gpt-5.1").is_some());
    assert!(Model::new("bad model!").is_none() && Model::new(&long(65)).is_none());
    assert!(SourceVersion::new("2.1.300+build-1").is_some() && SourceVersion::new("1/2").is_none());
    assert!(AccountRef::new("org_1:a.b").is_some() && AccountRef::new("a b").is_none());
    for ok in [
        "claude-code/v3",
        "codex/v3",
        "claude-code-otlp/v2",
        "a/v9999",
    ] {
        assert!(ParserVersion::new(ok).is_some(), "{ok}");
    }
    for bad in [
        "codex",
        "Codex/v1",
        "codex/v",
        "codex/v22345",
        "codex/1",
        "/v1",
    ] {
        assert!(ParserVersion::new(bad).is_none(), "{bad}");
    }
}

#[test]
fn repository_pattern() {
    for ok in [
        "github.com/acme/portal",
        "gitlab.example.com/g/sub/app",
        "host:2222/Own/Repo_1.x~",
    ] {
        assert!(Repository::new(ok).is_some(), "{ok}");
    }
    for bad in [
        "github.com/acme",
        "github.com",
        "GitHub.com/a/b",
        "host:123456/a/b",
        "host:/a/b",
        "a//b/c",
        "h/a/b c",
    ] {
        assert!(Repository::new(bad).is_none(), "{bad}");
    }
    assert!(Repository::new(&format!("h/{}/b", "a".repeat(200))).is_none());
}

#[test]
fn branch_rejects_whitespace_control_and_invisible_characters() {
    for ok in [
        "main",
        "feature/with-slash",
        "fix#123",
        "ação",
        "🚀-launch",
        &"a".repeat(255),
        &"🚀".repeat(255),
    ] {
        assert!(Branch::new(ok).is_some(), "{ok}");
    }
    for bad in [
        "",
        "has space",
        "tab\there",
        "new\nline",
        "nul\0",
        "\u{200B}zero-width",
        "bidi\u{202E}x",
        "bom\u{FEFF}",
        "soft\u{AD}hyphen",
        "nbsp\u{A0}x",
        "\u{2028}",
        &"a".repeat(256),
        &"🚀".repeat(256),
    ] {
        assert!(Branch::new(bad).is_none(), "{bad:?}");
        assert!(Branch::checked_out(bad).is_none(), "{bad:?}");
    }
}

#[test]
fn a_detached_head_is_not_a_branch_for_the_readers_but_an_old_row_that_says_it_is_still_sent() {
    assert!(Branch::checked_out("HEAD").is_none());
    assert_eq!(Branch::checked_out("main"), Branch::new("main"));
    assert!(serde_json::from_str::<Branch>("\"HEAD\"").is_ok());
}

#[test]
fn counters_are_capped_and_unknown_is_null() {
    assert!(Count::new(MAX_TOKENS_PER_COUNTER).is_some());
    assert!(Count::new(MAX_TOKENS_PER_COUNTER + 1).is_none());
    assert_eq!(serde_json::to_value(Count::UNKNOWN).unwrap(), json!(null));
    assert_eq!(
        serde_json::to_value(Count::new(0).unwrap()).unwrap(),
        json!(0)
    );
}

#[test]
fn timestamps_are_millisecond_utc_text() {
    let t = Iso::parse("2026-01-01T10:00:01.123456-03:00").unwrap();
    assert_eq!(t.to_string(), "2026-01-01T13:00:01.123Z");
    assert_eq!(
        Iso::from_millis(0).unwrap().to_string(),
        "1970-01-01T00:00:00.000Z"
    );
    for bad in [
        "",
        "not a date",
        "2026-01-01",
        "2026-01-01T10:00:00",
        "2026-13-01T00:00:00Z",
    ] {
        assert!(Iso::parse(bad).is_none(), "{bad}");
    }
    assert!(Iso::from_millis(-1).is_none());
}

#[test]
fn an_observation_fits_the_schema_and_keeps_optional_fields_out() {
    let value = serde_json::to_value(observation()).unwrap();
    let batch = json!({"contractVersion": "ingest/v1", "installationId": Uuid::new_v4().to_string(), "observations": [value.clone()]});
    assert!(schema().is_valid(&batch), "{value}");
    assert_eq!(value["occurredAt"], "2026-01-01T13:00:00.000Z");
    assert_eq!(value["counterOrigin"], "reported_delta");
    assert!(value.get("baseEventId").is_none() && value.get("sourceVersion").is_none());
    assert!(value["counters"].get("cacheWrite1hTokens").is_none());
}

#[test]
fn a_derived_counter_carries_its_base_event() {
    let mut o = observation();
    o.origin = CounterOrigin::DerivedFromCumulative {
        base_event_id: ExternalId::new("base_1").unwrap(),
    };
    let value = serde_json::to_value(&o).unwrap();
    assert_eq!(
        (
            value["counterOrigin"].as_str(),
            value["baseEventId"].as_str()
        ),
        (Some("derived_from_cumulative"), Some("base_1"))
    );
    let batch = json!({"contractVersion": "ingest/v1", "installationId": Uuid::new_v4().to_string(), "observations": [value]});
    assert!(schema().is_valid(&batch));
}

#[test]
fn coverage_needs_ordered_times_and_a_reason_only_when_unavailable() {
    let (a, b) = (
        Iso::from_millis(1_000).unwrap(),
        Iso::from_millis(2_000).unwrap(),
    );
    assert!(CoverageReport::new(Source::Codex, b, a, CoverageState::Observed).is_none());
    assert!(CoverageReport::new(Source::Codex, a, a, CoverageState::Observed).is_none());
    let gap = CoverageReport::new(
        Source::ClaudeCode,
        a,
        b,
        CoverageState::Unavailable {
            reason: GapReason::BufferFull,
        },
    )
    .unwrap();
    let seen = CoverageReport::new(Source::Codex, a, b, CoverageState::Observed).unwrap();
    let (g, s) = (
        serde_json::to_value(&gap).unwrap(),
        serde_json::to_value(&seen).unwrap(),
    );
    assert_eq!(
        (g["state"].as_str(), g["reason"].as_str()),
        (Some("unavailable"), Some("buffer_full"))
    );
    assert!(s.get("reason").is_none());
    let batch = json!({"contractVersion": "ingest/v1", "installationId": Uuid::new_v4().to_string(), "observations": [], "coverage": [g, s]});
    assert!(schema().is_valid(&batch));
}

#[test]
fn a_batch_respects_its_limits_and_the_schema() {
    let id = Uuid::new_v4();
    assert!(IngestBatch::new(id, vec![], vec![]).is_none(), "empty");
    assert!(
        IngestBatch::new(id, vec![observation(); MAX_BATCH_OBSERVATIONS + 1], vec![]).is_none()
    );
    let gap = CoverageReport::new(
        Source::Codex,
        Iso::from_millis(1).unwrap(),
        Iso::from_millis(2).unwrap(),
        CoverageState::Observed,
    )
    .unwrap();
    assert!(IngestBatch::new(id, vec![], vec![gap.clone(); MAX_BATCH_COVERAGE + 1]).is_none());
    assert!(
        IngestBatch::new(Uuid::from_u128(0x1234), vec![observation()], vec![]).is_none(),
        "not a standard uuid"
    );

    let full = IngestBatch::new(
        id,
        vec![observation(); MAX_BATCH_OBSERVATIONS],
        vec![gap; MAX_BATCH_COVERAGE],
    )
    .unwrap();
    let value = serde_json::to_value(&full).unwrap();
    assert!(schema().is_valid(&value));
    let only_coverage = IngestBatch::new(
        Uuid::nil(),
        vec![],
        vec![
            CoverageReport::new(
                Source::Codex,
                Iso::from_millis(1).unwrap(),
                Iso::from_millis(2).unwrap(),
                CoverageState::Observed,
            )
            .unwrap(),
        ],
    )
    .unwrap();
    assert!(schema().is_valid(&serde_json::to_value(only_coverage).unwrap()));
}

#[test]
fn a_batch_put_together_from_encoded_parts_is_the_same_bytes_as_serializing_it() {
    let id = Uuid::new_v4();
    let mut other = observation();
    other.external_event_id = ExternalId::new("resp_2").unwrap();
    let observations = [observation(), other];
    let report = |state| {
        CoverageReport::new(
            Source::Codex,
            Iso::from_millis(1).unwrap(),
            Iso::from_millis(2).unwrap(),
            state,
        )
        .unwrap()
    };
    let coverage = [
        report(CoverageState::Observed),
        report(CoverageState::Unavailable {
            reason: GapReason::AdapterError,
        }),
    ];
    let encoded: Vec<_> = observations.iter().map(Encoded::new).collect();
    let encoded_coverage: Vec<_> = coverage.iter().map(Encoded::new).collect();
    for (n, c) in [(2, 2), (2, 0), (0, 2), (1, 1)] {
        let want = serde_json::to_vec(
            &IngestBatch::new(id, observations[..n].to_vec(), coverage[..c].to_vec()).unwrap(),
        )
        .unwrap();
        assert_eq!(
            IngestBatch::encoded_len(id, &encoded[..n], &encoded_coverage[..c]),
            Some(want.len()),
            "{n} {c}"
        );
        let got = IngestBatch::encode(id, &encoded[..n], &encoded_coverage[..c]).unwrap();
        assert_eq!(
            String::from_utf8(got).unwrap(),
            String::from_utf8(want).unwrap()
        );
    }
    // the same limits as building one
    assert_eq!(
        IngestBatch::encode(id, &encoded[..0], &encoded_coverage[..0]),
        None
    );
    assert_eq!(
        IngestBatch::encoded_len(Uuid::from_u128(0x1234), &encoded, &encoded_coverage),
        None
    );
    let many = vec![encoded[0].clone(); MAX_BATCH_OBSERVATIONS + 1];
    assert_eq!(IngestBatch::encode(id, &many, &encoded_coverage), None);
}

// ---- reading the contract back (the buffer is JSON text in state.db)

fn fixture_observations() -> Vec<serde_json::Value> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut all = Vec::new();
    for tool in ["claude-code", "codex", "otlp"] {
        for dir in fs::read_dir(root.join(tool)).unwrap() {
            let expected: serde_json::Value = serde_json::from_str(
                &fs::read_to_string(dir.unwrap().path().join("expected.json")).unwrap(),
            )
            .unwrap();
            all.extend(expected["observations"].as_array().unwrap().iter().cloned());
        }
    }
    all
}

#[test]
fn every_fixture_observation_reads_back_and_writes_out_identically() {
    let all = fixture_observations();
    assert!(all.len() >= 30, "the corpus shrank: {}", all.len());
    for original in all {
        let read: UsageObservation =
            serde_json::from_value(original.clone()).unwrap_or_else(|e| panic!("{e}: {original}"));
        assert_eq!(serde_json::to_value(&read).unwrap(), original, "lossless");
    }
}

#[test]
fn a_tampered_observation_is_refused_and_its_text_is_never_echoed() {
    let good = serde_json::to_value(observation()).unwrap();
    let with = |key: &str, value: serde_json::Value| {
        let mut o = good.clone();
        o[key] = value;
        serde_json::from_value::<UsageObservation>(o)
    };
    assert!(with("externalEventId", json!("has space")).is_err());
    assert!(with("model", json!("x".repeat(65))).is_err());
    assert!(with("occurredAt", json!("yesterday")).is_err());
    assert!(with("agentRole", json!("owner")).is_err());
    assert!(with("source", json!("gemini")).is_err());
    assert!(with("branch", json!("a b")).is_err());
    assert!(
        with("surprise", json!(1)).is_err(),
        "unknown keys are refused, like the schema does"
    );
    let mut over = good.clone();
    over["counters"]["inputTokens"] = json!(MAX_TOKENS_PER_COUNTER + 1);
    assert!(serde_json::from_value::<UsageObservation>(over).is_err());
    let mut extra = good.clone();
    extra["counters"]["extraTokens"] = json!(1);
    assert!(serde_json::from_value::<UsageObservation>(extra).is_err());

    let secret = "SECRET_VALUE_THAT_MUST_NOT_LEAK";
    let err = with("model", json!(format!("{secret}!!")))
        .unwrap_err()
        .to_string();
    assert!(!err.contains(secret), "{err}");
}

#[test]
fn the_base_event_and_the_origin_must_come_together() {
    let good = serde_json::to_value(observation()).unwrap();
    let mut derived_alone = good.clone();
    derived_alone["counterOrigin"] = json!("derived_from_cumulative");
    assert!(serde_json::from_value::<UsageObservation>(derived_alone).is_err());
    let mut base_alone = good.clone();
    base_alone["baseEventId"] = json!("base_1");
    assert!(serde_json::from_value::<UsageObservation>(base_alone).is_err());
    let mut both = good;
    both["counterOrigin"] = json!("derived_from_cumulative");
    both["baseEventId"] = json!("base_1");
    let read: UsageObservation = serde_json::from_value(both).unwrap();
    assert!(matches!(
        read.origin,
        CounterOrigin::DerivedFromCumulative { .. }
    ));
}

#[test]
fn a_null_counter_stays_present_and_a_missing_one_stays_missing() {
    let mut o = serde_json::to_value(observation()).unwrap();
    o["counters"]["cacheWrite1hTokens"] = json!(null);
    let read: UsageObservation = serde_json::from_value(o.clone()).unwrap();
    assert_eq!(read.counters.cache_write_1h_tokens, Some(Count::UNKNOWN));
    assert_eq!(read.counters.web_search_requests, None);
    assert_eq!(serde_json::to_value(&read).unwrap(), o);
}

#[test]
fn coverage_reads_back_and_keeps_its_rules() {
    let (a, b) = (
        Iso::from_millis(1_000).unwrap(),
        Iso::from_millis(2_000).unwrap(),
    );
    for report in [
        CoverageReport::new(Source::Codex, a, b, CoverageState::Observed).unwrap(),
        CoverageReport::new(
            Source::ClaudeCode,
            a,
            b,
            CoverageState::Unavailable {
                reason: GapReason::UnsupportedFormat,
            },
        )
        .unwrap(),
    ] {
        let value = serde_json::to_value(&report).unwrap();
        assert_eq!(
            serde_json::from_value::<CoverageReport>(value).unwrap(),
            report
        );
    }
    let base = json!({"source": "codex", "from": "1970-01-01T00:00:01.000Z", "to": "1970-01-01T00:00:02.000Z", "state": "observed"});
    assert!(serde_json::from_value::<CoverageReport>(base.clone()).is_ok());
    let mut reversed = base.clone();
    reversed["from"] = json!("1970-01-01T00:00:03.000Z");
    assert!(
        serde_json::from_value::<CoverageReport>(reversed).is_err(),
        "from must precede to"
    );
    let mut reason_on_observed = base.clone();
    reason_on_observed["reason"] = json!("buffer_full");
    assert!(serde_json::from_value::<CoverageReport>(reason_on_observed).is_err());
    let mut unavailable_without_reason = base.clone();
    unavailable_without_reason["state"] = json!("unavailable");
    assert!(serde_json::from_value::<CoverageReport>(unavailable_without_reason).is_err());
    let mut unknown_key = base;
    unknown_key["note"] = json!("x");
    assert!(serde_json::from_value::<CoverageReport>(unknown_key).is_err());
}

#[test]
fn a_gap_ending_at_any_time_is_always_well_formed() {
    for end in [0, 1, 999, 1_000, 1_001, 1_767_261_600_000] {
        let gap = CoverageReport::unavailable_ending(
            Source::Codex,
            Iso::from_millis(end).unwrap(),
            GapReason::AdapterError,
        );
        assert!(gap.from() < gap.to(), "end={end}");
        assert!(gap.to().millis() >= 1);
        let batch = json!({"contractVersion": "ingest/v1", "installationId": Uuid::new_v4().to_string(),
            "observations": [], "coverage": [serde_json::to_value(&gap).unwrap()]});
        assert!(schema().is_valid(&batch), "end={end}");
    }
}

#[test]
fn the_price_class_is_optional_and_only_takes_the_known_values() {
    let plain = serde_json::to_value(observation()).unwrap();
    assert!(plain.get("speed").is_none() && plain.get("inferenceRegion").is_none());

    let batch = |o: &serde_json::Value| {
        json!({"contractVersion": "ingest/v1", "installationId": Uuid::new_v4().to_string(),
            "observations": [o]})
    };
    for (key, known, unknown) in [
        ("speed", &["standard", "fast", "ultrafast"][..], "priority"),
        ("inferenceRegion", &["global", "us"][..], "eu"),
    ] {
        for value in known {
            let mut o = plain.clone();
            o[key] = json!(value);
            assert!(schema().is_valid(&batch(&o)), "{key}={value}");
            let read: UsageObservation =
                serde_json::from_value(o.clone()).unwrap_or_else(|e| panic!("{key}={value}: {e}"));
            assert_eq!(serde_json::to_value(&read).unwrap(), o, "lossless");
        }
        for bad in [json!(unknown), json!(null), json!(1)] {
            let mut o = plain.clone();
            o[key] = bad.clone();
            assert!(!schema().is_valid(&batch(&o)), "{key}={bad}");
        }
        let mut o = plain.clone();
        o[key] = json!(unknown);
        assert!(serde_json::from_value::<UsageObservation>(o).is_err());
    }
}
