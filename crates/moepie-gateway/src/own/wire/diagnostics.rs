use super::*;
use crate::trace::{Denied, Origin, Reader as Viewer};
use axum::Json;
use serde_json::json;
impl Input {
    pub(super) async fn diagnostics(self) -> Response {
        let req = axum::http::Request::from_parts(self.parts, self.bytes.as_ref());
        let call = Call::authenticated(&req, &self.caller);
        let g = &self.host.gateway;
        let reader = Viewer {
            origin: if call.local {
                Origin::Local
            } else {
                Origin::Shared
            },
            who: call.who,
        };
        let after = call.query("after").parse().unwrap_or(0);
        let wait = call.query("wait");
        match req.uri().path() {
            "/v1/magpie/route" => {
                let raw = call.query("session");
                let id = match raw.trim() {
                    "" => crate::session::session_ids(req.headers()).0,
                    id => id,
                };
                let id = &id[..id.floor_char_boundary(id.len().min(128))];
                let delay = wait
                    .parse()
                    .ok()
                    .and_then(|s| Duration::try_from_secs_f64(s).ok())
                    .unwrap_or_default();
                match g.trace().latest(reader, id, after, delay).await {
                    Ok(r) => {
                        Json(json!({"session":id,"seq":r.seq,"route":r.route})).into_response()
                    }
                    Err(Denied::MissingSession) => {
                        crate::error(StatusCode::BAD_REQUEST, "name the session")
                    }
                    Err(_) => super::super::forbidden(),
                }
            }
            "/v1/magpie/trace" => {
                let delay = if wait.is_empty() {
                    Duration::ZERO
                } else {
                    Duration::from_secs(25)
                };
                let Ok(r) = g.trace().poll(reader, after, delay).await else {
                    return super::super::forbidden();
                };
                let lifted = g.services().with(|rests, _| {
                    let entries = rests.lifted();
                    (!entries.is_empty()).then(|| entries.clone())
                });
                let lifted = lifted.map(|entries| {
                    entries
                        .into_iter()
                        .map(|(id, at)| (id, at.to_string()))
                        .collect::<std::collections::HashMap<_, _>>()
                });
                Json(json!({
                    "object":"trace", "now":self.now.to_string(), "seq":r.seq,
                    "routes":r.routes, "totals":r.totals, "ids":r.ids,
                    "lifted":lifted, "pid":std::process::id(), "serves":"serve"
                }))
                .into_response()
            }
            _ => concurrency(g, reader),
        }
    }
}
fn concurrency(g: &Gateway, reader: Viewer<'_>) -> Response {
    let Ok(active) = g.trace().concurrent(reader) else {
        return super::super::forbidden();
    };
    let mut data = serde_json::Map::new();
    let mut waiting = 0;
    for (key, lane) in g.admission().lanes() {
        waiting += lane.waiting;
        data.insert(
            key,
            json!({"busy":lane.busy,"waiting":lane.waiting,"limit":lane.limit}),
        );
    }
    Json(json!({"object":"concurrency","data":data,"requests":g.trace().busy().requests,"waiting":waiting,"tools":0,"active":active})).into_response()
}
