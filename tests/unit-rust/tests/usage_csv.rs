use moepie_core::usage::{Filter, Record, SqliteLedger, UsageNames, UsageView};
use moepie_unit_tests::TestSandbox;
use std::{io, sync::Arc};

struct Names;
impl UsageNames for Names {
    fn agent<'a>(&'a self, product: &'a str) -> &'a str {
        if product == "tool" { "client" } else { product }
    }
    fn sent<'a>(&'a self, _: &str, model: &'a str, _: &str) -> &'a str {
        if model == "local" { "remote" } else { model }
    }
    fn listed(&self, _: &str, id: &str) -> Option<&str> {
        (id == "custom").then_some("named-4")
    }
}

#[test]
fn csv_matches_the_header_offsets_empty_cells_and_go_quoting() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    db.set_view(UsageView {
        names: Arc::new(Names),
        ..Default::default()
    })
    .unwrap();
    let call = Record {
        time: "2026-06-14T20:00:00.980+05:45".into(),
        provider: "p".into(),
        agent: "tool/4.5".into(),
        requested: "a,b".into(),
        model: "fast".into(),
        served: "slow".into(),
        effort: "high".into(),
        input: 11,
        output: 12,
        cache_write: 13,
        cache_write_1h: 3,
        cache_read: 14,
        reasoning: 4,
        cost: Some(1.2345678),
        ms: 1200,
        ttft_ms: 23,
        status: 503,
        error: "x\r\ny\"z".into(),
        err_type: "fail".into(),
        session: r"\.".into(),
        kind: "chat".into(),
        host: "host as acct".into(),
        provider_key_id: "pk".into(),
        provider_key_name: "\u{3000}key".into(),
        route_id: 5,
        request_id: "req".into(),
        endpoint: "/messages".into(),
        session_provider: "sp".into(),
        session_account: "name".into(),
        session_official_login: true,
        caller_key_id: "caller".into(),
        caller_key_name: "tag ".into(),
        response_id: "resp".into(),
        upstream: "proxy".into(),
        tries: 2,
        handed_on: true,
        tier_asked: "fast".into(),
        tier_sent: "auto".into(),
        tier_served: "flex".into(),
        stop: "end_turn".into(),
        credits: Some(0.0000001),
        ..Default::default()
    };
    for record in [
        call,
        Record {
            time: "2026-06-14T14:15:00Z".into(),
            provider: "p".into(),
            model: "a".into(),
            input: 2,
            status: 200,
            ..Default::default()
        },
        Record {
            time: "2026-06-14T15:15:00Z".into(),
            provider: "p".into(),
            source: "probe".into(),
            ..Default::default()
        },
    ] {
        db.try_append(record.recorded().unwrap()).unwrap();
    }
    db.flush().unwrap();
    let mut bytes = vec![];
    db.write_csv(&Filter::default(), &mut bytes).unwrap();
    let header = concat!(
        "time,agent,requested_model,provider,host,model,served_model,swapped,effort,input_tokens,output_tokens,cache_write_tokens,cache_read_tokens,reasoning_tokens,",
        "cost_usd,duration_ms,ttft_ms,status,error,session,kind,provider_key_id,provider_key_name,provider_account,route_id,request_id,endpoint,error_message,error_type,source,rejected,",
        "session_provider,session_account,session_official_login,caller_key_id,caller_key_name,response_id,upstream,cache_write_5m_tokens,cache_write_1h_tokens,tries,handed_on,tier_asked,tier_sent,tier_served,upstream_stop,credits\n"
    );
    let rows = concat!(
        "2026-06-14T20:00:00+05:45,client,\"a,b\",p,host as acct,fast,slow,true,high,11,12,13,14,4,1.234568,1200,23,503,true,\"\\.\",chat,pk,\"　key\",acct,5,req,/messages,\"x\r\ny\"\"z\",fail,,false,sp,name,true,caller,tag ,resp,proxy,10,3,2,true,fast,auto,flex,end_turn,0.0000001\n",
        "2026-06-14T14:15:00Z,other,,p,,a,,false,,2,0,0,0,0,,0,,200,false,,,,,,,,,,,,false,,,false,,,,,0,0,,false,,,,,\n"
    );
    assert_eq!(String::from_utf8(bytes).unwrap(), format!("{header}{rows}"));
    let mut bytes = vec![];
    db.write_csv(
        &Filter {
            model: Some("missing".into()),
            ..Default::default()
        },
        &mut bytes,
    )
    .unwrap();
    assert_eq!(bytes, header.as_bytes());
}

#[test]
fn csv_excludes_probe_mcp_and_search_calls() {
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    for source in ["probe", "mcp", "search", "reported"] {
        let record = Record {
            time: "2026-06-14T14:15:00Z".into(),
            source: source.into(),
            provider: "p".into(),
            model: "m".into(),
            input: 1,
            status: 200,
            ..Default::default()
        };
        db.try_append(record.recorded().unwrap()).unwrap();
    }
    db.flush().unwrap();
    let mut bytes = Vec::new();
    db.write_csv(&Filter::default(), &mut bytes).unwrap();
    let csv = String::from_utf8(bytes).unwrap();
    let mut lines = csv.lines();
    let source = lines
        .next()
        .unwrap()
        .split(',')
        .position(|field| field == "source")
        .unwrap();
    assert_eq!(
        lines.next().unwrap().split(',').nth(source),
        Some("reported")
    );
    assert_eq!(lines.next(), None);
}

#[test]
fn csv_stops_at_the_first_write_failure_before_visiting_bad_rows() {
    struct Broken;
    impl io::Write for Broken {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let home = TestSandbox::new();
    let db = SqliteLedger::open(home.home()).unwrap();
    for _ in 0..1200 {
        db.try_append(
            Record {
                time: "2026-06-14T14:15:00Z".into(),
                ..Default::default()
            }
            .recorded()
            .unwrap(),
        )
        .unwrap();
    }
    db.flush().unwrap();
    rusqlite::Connection::open(db.database_path())
        .unwrap()
        .execute("UPDATE details SET line='[]' WHERE id=1", [])
        .unwrap();
    assert!(
        matches!(db.write_csv(&Filter::default(),Broken),Err(moepie_core::usage::Error::Storage(e)) if e.kind()==io::ErrorKind::BrokenPipe)
    );
    assert!(db.write_csv(&Filter::default(), io::sink()).is_err());
}

#[test]
fn swap_compares_wire_names_listed_ids_versions_and_deployments() {
    for (sent, served, swapped) in [
        ("local", "remote", false),
        ("custom", "named-4-20261101", false),
        ("grok-4-fast", "grok-4-build-fast", false),
        ("gemini-3-pro", "gemini-3-pro-a", false),
        ("cline-pass/opus-4.6", "vmc/opus-4p6", false),
        ("deepseek-flash", "deepseek-v4.1-flash", false),
        ("vendor-model-4", "model-4", false),
        ("group/abc", "other", false),
        ("m-4-high", "m-4", false),
        ("a", "b", true),
        ("gemini-3-pro", "gemini-3-flash-a", true),
    ] {
        let r = Record {
            model: sent.into(),
            served: served.into(),
            provider: "p".into(),
            ..Default::default()
        };
        assert_eq!(r.swapped(&Names), swapped, "{sent} -> {served}");
    }
}
