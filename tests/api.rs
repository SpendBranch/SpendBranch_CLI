//! What may be said to the server, and how its answers are read.
use spendbranch::api::{
    ApiFailure, CliStatus, PairingStarted, PollOutcome, Polled, ServerUrl, ServerUrlError,
    StatusView, UsageSum, UsageView, is_plain_code,
};

fn parse(text: &str) -> Result<ServerUrl, ServerUrlError> {
    ServerUrl::parse(text)
}

#[test]
fn remote_servers_need_https() {
    for ok in [
        "https://api.example.com",
        "https://api.example.com/",
        "https://api.example.com:8443",
        "HTTPS://Api.Example.com",
        "https://[2001:db8::1]:8443",
    ] {
        assert!(parse(ok).is_ok(), "{ok}");
    }
    for bad in [
        "http://api.example.com",
        "http://example.com:3000",
        "http://127.0.0.2:3000",
        "http://10.0.0.1",
        "http://[::2]",
        "http://localhost.example.com",
        "http://127.0.0.1.evil.com",
    ] {
        assert_eq!(parse(bad), Err(ServerUrlError::InsecureRemote), "{bad}");
    }
}

#[test]
fn plain_http_is_for_this_machine_only() {
    for ok in [
        "http://localhost:3000",
        "http://127.0.0.1:3000",
        "http://[::1]:3000",
        "http://LOCALHOST",
        "http://localhost/",
    ] {
        assert!(parse(ok).is_ok(), "{ok}");
        assert!(parse(ok).unwrap().is_loopback());
    }
}

#[test]
fn tricks_that_fool_a_host_check_are_malformed() {
    for bad in [
        "",
        "localhost:3000",
        "ftp://localhost",
        "file:///etc/passwd",
        "https://",
        "https:///x",
        "http://localhost@evil.com",
        "http://evil.com#@localhost",
        "http://evil.com\\@localhost",
        "http://localhost:3000/api",
        "https://h/path",
        "https://h//",
        "https://h?x=1",
        "https://h#f",
        "https://h:0",
        "https://h:65536",
        "https://h:80a",
        "https://h:",
        "https://a b.com",
        "https://exämple.com",
        "https://-a.com",
        "https://a..com",
        "https://a.com.",
        "https://[::1",
        "https://[]",
        "https://[xyz]",
        "https://u:p@h.com",
        " https://h.com",
        "https://h.com\n",
    ] {
        assert_eq!(parse(bad), Err(ServerUrlError::Malformed), "{bad:?}");
    }
}

#[test]
fn the_base_has_no_trailing_slash_or_default_port() {
    assert_eq!(
        parse("https://API.example.com/").unwrap().base(),
        "https://api.example.com"
    );
    assert_eq!(
        parse("https://api.example.com:443").unwrap().base(),
        "https://api.example.com"
    );
    assert_eq!(
        parse("http://localhost:80").unwrap().base(),
        "http://localhost"
    );
    assert_eq!(
        parse("http://localhost:3000").unwrap().base(),
        "http://localhost:3000"
    );
}

#[test]
fn links_must_lead_to_the_server_origin() {
    let server = parse("https://app.example.com").unwrap();
    for same in [
        "https://app.example.com/devices/pair",
        "https://APP.example.com:443/devices/pair?code=BCDF-GHJK",
        "https://app.example.com",
    ] {
        assert!(server.same_origin(same), "{same}");
    }
    for other in [
        "http://app.example.com/devices/pair",
        "https://app.example.com:8443/",
        "https://evil.com/",
        "https://app.example.com.evil.com/",
        "https://app.example.com@evil.com/",
        "javascript:alert(1)",
        "//app.example.com",
        "",
    ] {
        assert!(!server.same_origin(other), "{other}");
    }
}

fn started(edit: impl FnOnce(&mut PairingStarted)) -> Option<PairingStarted> {
    let mut p: PairingStarted = serde_json::from_str(
        r#"{"deviceCode":"abcDEF_-123","userCode":"BCDF-GHJK","verificationUri":"https://app.example.com/devices/pair",
            "verificationUriComplete":"https://app.example.com/devices/pair?code=BCDF-GHJK","expiresIn":600,"interval":5}"#,
    )
    .unwrap();
    edit(&mut p);
    p.checked(&parse("https://app.example.com").unwrap())
}

#[test]
fn a_good_pairing_answer_is_accepted() {
    assert!(started(|_| {}).is_some());
}

#[test]
fn a_bad_pairing_answer_is_refused() {
    assert!(
        started(|p| p.user_code = "BCDF-GHJA".into()).is_none(),
        "A is not in the alphabet"
    );
    assert!(started(|p| p.user_code = "BCDFGHJK".into()).is_none());
    assert!(started(|p| p.user_code = "\x1b[2JCDF-GH".into()).is_none());
    assert!(started(|p| p.device_code = "a b".into()).is_none());
    assert!(started(|p| p.device_code = String::new()).is_none());
    assert!(started(|p| p.expires_in = 0).is_none());
    assert!(started(|p| p.expires_in = 86_400).is_none());
    assert!(started(|p| p.interval = 0).is_none());
    assert!(started(|p| p.verification_uri = "https://evil.com/devices/pair".into()).is_none());
    assert!(started(|p| p.verification_uri_complete = "https://evil.com/?c=1".into()).is_none());
    assert!(started(|p| p.verification_uri_complete.push_str("\n--flag")).is_none());
}

#[test]
fn verification_links_cannot_carry_terminal_control_text() {
    // The link is printed: an escape sequence in its path could rewrite the screen.
    for tail in [
        "\x1b[2J",
        "\x1b]8;;http://evil\x07",
        "\u{202e}gpj",
        "\r",
        "\u{85}",
    ] {
        assert!(
            started(|p| p.verification_uri.push_str(tail)).is_none(),
            "uri {tail:?}"
        );
        assert!(
            started(|p| p.verification_uri_complete.push_str(tail)).is_none(),
            "complete {tail:?}"
        );
    }
    assert!(
        started(|p| p.verification_uri_complete =
            format!("https://app.example.com/{}", "a".repeat(3000)))
        .is_none()
    );
}

fn poll(json: &str) -> Option<Polled> {
    serde_json::from_str::<PollOutcome>(json).ok()?.checked()
}

#[test]
fn poll_answers_are_read_by_status() {
    assert_eq!(
        poll(r#"{"status":"authorization_pending"}"#),
        Some(Polled::Pending)
    );
    assert_eq!(poll(r#"{"status":"slow_down"}"#), Some(Polled::SlowDown));
    assert_eq!(poll(r#"{"status":"expired_token"}"#), Some(Polled::Expired));
    assert_eq!(poll(r#"{"status":"access_denied"}"#), Some(Polled::Denied));
    assert_eq!(poll(r#"{"status":"unheard_of"}"#), None);
    assert_eq!(poll(r#"{}"#), None);
    let Some(Polled::Approved(a)) = poll(
        r#"{"status":"approved","deviceId":"dev-1","expiresAt":"2027-02-01T00:00:00Z","organizationId":"org_1","organizationName":"Acme Inc."}"#,
    ) else {
        panic!("approved expected")
    };
    assert_eq!(a.device_id.as_str(), "dev-1");
    assert_eq!(a.organization_name, "Acme Inc.");
}

#[test]
fn an_approval_with_bad_data_is_refused() {
    let approved = |device: &str, at: &str, org: &str, name: &str| {
        poll(&format!(
            r#"{{"status":"approved","deviceId":"{device}","expiresAt":"{at}","organizationId":"{org}","organizationName":"{name}"}}"#
        ))
    };
    assert!(approved("dev-1", "2027-02-01T00:00:00Z", "org", "Acme").is_some());
    assert!(approved("a b", "2027-02-01T00:00:00Z", "org", "Acme").is_none());
    assert!(approved("dev-1", "next tuesday", "org", "Acme").is_none());
    assert!(approved("dev-1", "2027-02-01T00:00:00Z", "", "Acme").is_none());
    assert!(approved("dev-1", "2027-02-01T00:00:00Z", "org", "").is_none());
    // what the terminal would obey, or what flips the text direction
    assert!(approved("dev-1", "2027-02-01T00:00:00Z", "org", "Acme\\u001b[31m").is_none());
    assert!(approved("dev-1", "2027-02-01T00:00:00Z", "org", "Acme\\u202eevil").is_none());
    // the Arabic letter mark, other invisible format characters, line and paragraph separators
    for hidden in [
        "\\u061c", "\\u00ad", "\\u2060", "\\u180e", "\\u2028", "\\u2029",
    ] {
        let name = format!("Ac{hidden}me");
        assert!(
            approved("dev-1", "2027-02-01T00:00:00Z", "org", &name).is_none(),
            "{hidden}"
        );
    }
    assert!(
        approved(
            "dev-1",
            "2027-02-01T00:00:00Z",
            "org",
            "Açaí Ünïcode 株式会社"
        )
        .is_some()
    );
    assert!(approved("dev-1", "2027-02-01T00:00:00Z", "org", &"x".repeat(201)).is_none());
    // and a token is not part of the contract any more: nothing for it to be read into
    assert!(poll(r#"{"status":"approved","token":"sbd_x"}"#).is_none());
}

#[test]
fn failures_are_built_from_what_the_server_said() {
    let f = ApiFailure::from_response(
        429,
        br#"{"error":{"code":"RATE_LIMITED","message":"slow"}}"#,
        Some("60"),
        None,
    );
    assert_eq!(
        (
            f.status,
            f.code.as_str(),
            f.retry_after_secs,
            f.server_time_ms
        ),
        (429, "RATE_LIMITED", Some(60), None)
    );

    let f = ApiFailure::from_response(
        401,
        br#"{"error":{"code":"CLOCK_SKEW"}}"#,
        None,
        Some("1760000000000"),
    );
    assert_eq!(
        (f.code.as_str(), f.server_time_ms),
        ("CLOCK_SKEW", Some(1_760_000_000_000))
    );

    // not the documented shape, or a code that is not plain: INTERNAL, and the text is not kept
    for body in [
        &b""[..],
        b"<html>",
        br#"{"error":"x"}"#,
        br#"{"error":{"code":"\u001b[2J"}}"#,
        br#"{"error":{"code":"lower"}}"#,
    ] {
        assert_eq!(
            ApiFailure::from_response(500, body, None, None).code,
            "INTERNAL"
        );
    }
}

#[test]
fn retry_after_and_server_time_are_bounded() {
    let f = |ra: Option<&str>, st: Option<&str>| ApiFailure::from_response(429, b"", ra, st);
    assert_eq!(f(Some("0"), None).retry_after_secs, None);
    assert_eq!(f(Some("-5"), None).retry_after_secs, None);
    assert_eq!(f(Some("soon"), None).retry_after_secs, None);
    assert_eq!(
        f(Some("Wed, 21 Oct 2026 07:28:00 GMT"), None).retry_after_secs,
        None
    );
    assert_eq!(f(Some("99999999"), None).retry_after_secs, Some(86_400));
    assert_eq!(f(None, Some("abc")).server_time_ms, None);
    assert_eq!(f(None, Some("-1")).server_time_ms, None);
}

#[test]
fn plain_codes() {
    assert!(is_plain_code("CLOCK_SKEW"));
    assert!(!is_plain_code(""));
    assert!(!is_plain_code("a"));
    assert!(!is_plain_code(&"A".repeat(65)));
}

#[test]
fn failures_do_not_print_server_text() {
    let f = ApiFailure::from_response(
        400,
        br#"{"error":{"code":"VALIDATION_FAILED","message":"secret detail"}}"#,
        None,
        None,
    );
    assert!(!f.to_string().contains("secret detail"));
}

#[test]
fn a_release_has_only_the_https_server_it_was_built_with() {
    use spendbranch::api::default_server;
    let prod = Some("https://api.example.com");
    assert_eq!(default_server(true, prod), Some("http://localhost:5173"));
    assert_eq!(default_server(false, prod), prod);
    assert_eq!(
        default_server(false, None),
        None,
        "a release built without one pairs only with a server it is told"
    );
    for bad in ["http://api.example.com", "https://", "", "api.example.com"] {
        assert_eq!(default_server(false, Some(bad)), None, "{bad}");
    }
}

fn status_with(usage: &str) -> Option<StatusView> {
    let json = format!(
        r#"{{"organizationName":"Acme","memberName":null,"device":{{"label":"laptop","keyFingerprint":"a1b2-c3d4-e5f6-0718","createdAt":"2026-11-12T10:00:00Z","expiresAt":"2027-02-08T00:00:00Z"}},"sources":[],"collection":[]{usage}}}"#
    );
    serde_json::from_str::<CliStatus>(&json).unwrap().checked()
}

#[test]
fn the_usage_of_the_month_is_read_and_a_server_without_it_still_answers() {
    let view = status_with(
        r#","usage":{"month":"2026-11-01","sessions":3,"unpriced":1,"estimatedNanoUsd":"400000"}"#,
    )
    .unwrap();
    assert_eq!(
        view.usage,
        Some(UsageView {
            month: "2026-11-01".into(),
            sum: UsageSum {
                sessions: 3,
                unpriced: 1,
                estimated_nano_usd: 400_000
            },
            today: None
        })
    );
    assert_eq!(status_with("").unwrap().usage, None);
}

#[test]
fn today_is_read_apart_so_a_bad_one_never_costs_the_month() {
    let with = |today: &str| {
        status_with(&format!(
            r#","usage":{{"month":"2026-11-01","sessions":3,"unpriced":1,"estimatedNanoUsd":"400000"{today}}}"#
        ))
        .unwrap()
        .usage
        .unwrap()
    };
    let good = with(
        r#","today":{"day":"2026-11-12","sessions":2,"unpriced":1,"estimatedNanoUsd":"70000"}"#,
    );
    let today = good.today.unwrap();
    assert_eq!(
        (today.sessions, today.unpriced, today.estimated_nano_usd),
        (2, 1, 70_000)
    );
    for bad in [
        "",
        r#","today":null"#,
        r#","today":"x""#,
        r#","today":{}"#,
        r#","today":{"sessions":1,"unpriced":2,"estimatedNanoUsd":"1"}"#,
        r#","today":{"sessions":-1,"unpriced":0,"estimatedNanoUsd":"1"}"#,
        r#","today":{"sessions":1,"unpriced":0,"estimatedNanoUsd":1}"#,
        r#","today":{"sessions":1,"unpriced":0,"estimatedNanoUsd":"1.5"}"#,
    ] {
        let usage = with(bad);
        assert_eq!(usage.today, None, "{bad}");
        assert_eq!(usage.sum.sessions, 3, "{bad}");
    }
}

#[test]
fn the_estimate_says_today_then_the_month() {
    use spendbranch::cli::render::usage_lines;
    let sum = |(sessions, unpriced, estimated_nano_usd)| UsageSum {
        sessions,
        unpriced,
        estimated_nano_usd,
    };
    let usage = |today: Option<(u32, u32, u64)>, sessions| UsageView {
        month: "2026-11-01".into(),
        sum: sum((sessions, 0, 5_000_000_000)),
        today: today.map(sum),
    };
    let month = "US$ 5.0000 in 2026-11, 9 sessions";
    for (today, first) in [
        ((1, 0, 120_000_000), "US$ 0.1200 today, 1 session"),
        (
            (3, 1, 120_000_000),
            "at least US$ 0.1200 today, 1 of 3 sessions unpriced",
        ),
        ((0, 0, 0), "no sessions sent today yet"),
    ] {
        assert_eq!(usage_lines(&usage(Some(today), 9)), [first, month]);
    }
    assert_eq!(usage_lines(&usage(None, 9)), [month], "an older server");
    // A long line gives up words, never the count that says the sum is a floor.
    let mut many = usage(None, 1234);
    many.sum = sum((1234, 123, 12_345_123_400_000));
    assert_eq!(
        usage_lines(&many),
        ["at least US$ 12345.1234 in 2026-11, 123 of 1234 unpriced"]
    );
    assert_eq!(
        usage_lines(&usage(Some((0, 0, 0)), 0)),
        ["no sessions sent in 2026-11 yet"],
        "nothing at all is said once"
    );
}

#[test]
fn the_estimated_usage_is_decimal_text_beyond_two_to_the_53() {
    let view = status_with(
        r#","usage":{"month":"2026-11-01","sessions":1,"unpriced":0,"estimatedNanoUsd":"9007199254740993"}"#,
    )
    .unwrap();
    assert_eq!(
        view.usage.unwrap().sum.estimated_nano_usd,
        9_007_199_254_740_993
    );
}

#[test]
fn a_malformed_usage_refuses_the_answer() {
    for usage in [
        r#","usage":{"month":"2026-11-15","sessions":1,"unpriced":0,"estimatedNanoUsd":"1"}"#,
        r#","usage":{"month":"Nov 2026","sessions":1,"unpriced":0,"estimatedNanoUsd":"1"}"#,
        r#","usage":{"month":"2026-11-01","sessions":1,"unpriced":2,"estimatedNanoUsd":"1"}"#,
        r#","usage":{"month":"2026-11-01","sessions":-1,"unpriced":0,"estimatedNanoUsd":"1"}"#,
        r#","usage":{"month":"2026-11-01","sessions":1,"unpriced":0,"estimatedNanoUsd":"-1"}"#,
        r#","usage":{"month":"2026-11-01","sessions":1,"unpriced":0,"estimatedNanoUsd":"1.5"}"#,
        r#","usage":{"month":"2026-11-01","sessions":1,"unpriced":0,"estimatedNanoUsd":"+1"}"#,
        r#","usage":{"month":"2026-11-01","sessions":1,"unpriced":0,"estimatedNanoUsd":""}"#,
        r#","usage":{"month":"2026-11-01","sessions":1,"unpriced":0,"estimatedNanoUsd":"18446744073709551616"}"#,
    ] {
        assert_eq!(status_with(usage), None, "{usage}");
    }
}
