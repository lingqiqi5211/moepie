use super::*;
use serde::Deserialize;
use std::{collections::HashMap, time::Instant};

#[derive(Deserialize)]
struct Reference {
    seed: i64,
    protocol: usize,
    asked: String,
    members: Vec<String>,
    barred: HashMap<String, bool>,
    cool: HashMap<String, i64>,
    order: Vec<String>,
    left: Vec<String>,
    status: u16,
    message: String,
}
impl Reference {
    fn check(&self) {
        let providers = self
            .members
            .iter()
            .map(|name| {
                let (id, model) = name.split_once('/').unwrap();
                let mut p = provider(id, &[model]);
                if self.barred.contains_key(id) {
                    p.keys[0].models = Some(vec!["other".into()]);
                }
                p
            })
            .collect();
        let mut f = Fixture::build(
            providers,
            json!({"groups":[{"id":self.asked.strip_prefix("group/").unwrap(),"routing":"order","members":self.members}]}),
            Preferences::default(),
        );
        for (id, seconds) in &self.cool {
            f.cool(id, *seconds);
        }
        let mut q = query(&self.asked);
        q.protocol = [
            Protocol::Chat,
            Protocol::Responses,
            Protocol::Messages,
            Protocol::Gemini,
        ][self.protocol];
        let got = plan(&f.generation, &mut Scheduler::default(), &f.view(), &q);
        let (order, left, status, message) = match got {
            Ok(p) => (
                p.order
                    .iter()
                    .map(|c| c.row.member.spelled())
                    .collect::<Vec<_>>(),
                p.left,
                200,
                String::new(),
            ),
            Err(e) => {
                assert_eq!(e.retry_after, None);
                (vec![], e.left, e.status, e.message)
            }
        };
        let reasons: Vec<_> = left
            .iter()
            .map(|l| {
                let reason = match l.reason {
                    Skip::Cooling => "cooling",
                    Skip::Held if l.detail == "barred" => "barred",
                    other => panic!("unexpected reason {other:?}"),
                };
                format!("{}/{}:{reason}", l.provider, l.model)
            })
            .collect();
        assert_eq!(order, self.order, "{} seed {}", self.asked, self.seed);
        assert_eq!(reasons, self.left, "{} seed {}", self.asked, self.seed);
        assert_eq!(status, self.status, "{} seed {}", self.asked, self.seed);
        assert_eq!(message, self.message, "{} seed {}", self.asked, self.seed);
    }
}
#[test]
#[ignore = "requires the isolated Go reference run"]
fn reference_53919() {
    let file = std::env::var_os("MOEPIE_PLAN_REFERENCE").expect("set the path to PLAN_OUT");
    let body = std::fs::read_to_string(file).unwrap();
    assert_eq!(body.lines().count(), 512);
    for line in body.lines() {
        serde_json::from_str::<Reference>(line).unwrap().check();
    }
}

#[test]
#[ignore = "run on the exclusive timing queue"]
fn large_generation() {
    let names: Vec<_> = (0..50).map(|i| format!("model-{i}")).collect();
    let models: Vec<_> = names.iter().map(String::as_str).collect();
    let providers = (0..200)
        .map(|i| provider(&format!("provider-{i}"), &models))
        .collect();
    let f = Fixture::build(providers, json!({}), Preferences::default());
    let mut scheduler = Scheduler::default();
    let v = f.view();
    for (model, count) in [("provider-199/model-49", 1), ("auto/model-49", 200)] {
        let q = query(model);
        let run = |s: &mut Scheduler| plan(&f.generation, s, &v, &q).unwrap();
        let first = run(&mut scheduler);
        assert_eq!(first.order.len(), count);
        assert!(Arc::ptr_eq(
            &first.order[0].provider,
            &run(&mut scheduler).order[0].provider
        ));
        let mut elapsed = vec![];
        for _ in 0..500 {
            let start = Instant::now();
            let p = std::hint::black_box(run(&mut scheduler));
            elapsed.push(start.elapsed());
            assert_eq!(p.order.len(), count);
        }
        elapsed.sort_unstable();
        eprintln!(
            "200 x 50, {model}, n=500, p50 {:?}, p95 {:?}",
            elapsed[249], elapsed[474]
        );
    }
}
