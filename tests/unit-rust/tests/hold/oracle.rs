//! Captured from 0.1.17 newHoldWriter(recorder, true), with emptyFails,
//! streams and an unsent keptAlive. No translation or network in the oracle.
use super::*;
use serde::Deserialize;
#[derive(Deserialize)]
struct Row {
    wire: String,
    case: u8,
    body: String,
    kind: String,
    status: u16,
    out: String,
}
#[tokio::test]
async fn go_hold_writer() {
    let rows: Vec<Row> = serde_json::from_str(include_str!("go-53919.json")).unwrap();
    assert_eq!(rows.len(), 48);
    for row in rows {
        let p = match row.wire.as_str() {
            "Chat" => Chat,
            "Messages" => Messages,
            "Responses" => Responses,
            "Gemini" => Gemini,
            _ => panic!("unknown wire"),
        };
        let mut r = rules(p);
        r.whole = row.case == 10;
        let mut up = Response::builder();
        if row.case != 11 {
            up = up.header(
                "content-type",
                if matches!(row.case, 6 | 7) {
                    "application/json"
                } else {
                    "text/event-stream"
                },
            );
        }
        let h = hold(
            up.body(row.body.clone()).unwrap().into(),
            r,
            &mut KeepAlive::default(),
        )
        .await;
        let (kind, status, out) = match h {
            Held::Ready(pass) => {
                let status = pass.status;
                let (out, o) = collect(pass).await;
                assert_eq!(o.ended, Ended::Complete);
                ("ready", status, out)
            }
            Held::Failed(f) => {
                let kind = match f.kind {
                    Failed::Refused => "refused",
                    Failed::StreamError => "error",
                    Failed::Empty => "empty",
                    Failed::Cut => "cut",
                    k => panic!("unexpected {k:?}"),
                };
                (kind, f.effective_status, Bytes::new())
            }
        };
        if row.case == 11 {
            // The bare writer passed unknown content types unless already open.
            assert_eq!(
                (row.kind.as_str(), row.status, row.out),
                ("ready", 200, row.body)
            );
            assert_eq!((kind, status, out), ("error", 429, Bytes::new()));
        } else {
            assert_eq!(
                (kind, status, out),
                (row.kind.as_str(), row.status, Bytes::from(row.out)),
                "{p:?} case {}",
                row.case
            );
        }
    }
}
