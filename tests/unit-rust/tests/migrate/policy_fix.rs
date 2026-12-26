use super::*;
use moepie_core::routes::groups::Group;
use serde_json::Value;

fn offline(mut group: Value) {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    group["id"] = json!("pool");
    group["name"] = json!("Pool");
    group["routing"] = json!("weight");
    group["patience"] = json!(17);
    let target = group["rules"][0]["use"].as_str().unwrap().to_owned();
    group["weights"] = json!({(target):7});
    let mut file: Value = serde_json::from_str(GROUPS).unwrap();
    file["providers"][0]["preset"] = json!("remote-magpie");
    file["groups"] = json!([group]);
    fs::write(root.join("providers.json"), file.to_string()).unwrap();
    let report = standard(&Control::default(), &env)
        .import_legacy(false)
        .unwrap();
    let runtime = Runtime::open(&root, Arc::new(Fixed)).unwrap();
    let frame = runtime.pin();
    let groups = &frame.generation.groups;
    let expected: Group = serde_json::from_value(group).unwrap();
    assert_eq!(
        groups.config().groups.as_slice(),
        std::slice::from_ref(&expected),
        "{report}"
    );
    assert!(groups.find("group/pool").is_some());
    assert!(
        groups.check(expected).is_err(),
        "editor must still validate live references"
    );
    assert!(
        report.contains("Group #0") && report.contains("catalog"),
        "{report}"
    );
    assert!(!root.join("v2/disabled/group-0.json").exists());
}
#[test]
fn offline_classifier() {
    for classifier in ["codex/gpt-5-mini", "group/absent", "west/m", "bare"] {
        offline(
            json!({"members":["east/a"],"classifier":classifier,"effort":"auto","rules":[{"use":"east/a","intent":"code"}]}),
        );
    }
}
#[test]
fn offline_nested_auto() {
    offline(
        json!({"members":["group/auto-claude-opus-4-6","east/a"],"rules":[{"use":"east/a","images":true}]}),
    );
}
#[test]
fn offline_pattern() {
    offline(
        json!({"members":[],"match":["openrouter/*:free"],"rules":[{"use":"openrouter/m1:free","images":true}]}),
    );
}
#[test]
fn offline_fast() {
    offline(
        json!({"members":["east/a"],"fast":["east/a"],"rules":[{"use":"east/a","images":true}]}),
    );
}
#[test]
fn offline_still_rejects_structural_errors() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let groups = json!([
        {"id":"a","members":["group/missing","group/b"]},
        {"id":"b","members":["group/a"]},
        {"id":"c","match":["east/*"],"rules":[{"use":"east/a","tokens":-1}]},
        {"id":"d","members":["group/missing"],"levels":["nope"]},
        {"id":"e","members":["group/missing"],"weights":{"future/x":1001}},
        {"id":"f","members":["group/missing"],"rules":[{"use":"east/a","images":true}]}
    ]);
    fs::write(
        root.join("providers.json"),
        json!({"groups":groups}).to_string(),
    )
    .unwrap();
    standard(&Control::default(), &env)
        .import_legacy(false)
        .unwrap();
    let runtime = Runtime::open(&root, Arc::new(Fixed)).unwrap();
    let frame = runtime.pin();
    let groups = &frame.generation.groups.config().groups;
    assert_eq!(groups.len(), 6);
    assert!(groups.iter().all(|g| g.disabled));
}
#[test]
fn receipt_requires_policy() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let c = Control::default();
    let job = standard(&c, &env);
    job.import_legacy(false).unwrap();
    let path = root.join("v2/migration.json");
    let mut receipt = json(path.clone());
    receipt.as_object_mut().unwrap().remove("policy");
    fs::write(&path, receipt.to_string()).unwrap();
    let before = image(&root);
    assert_eq!(job.import_legacy(false), Err(Error::Recovery));
    assert_eq!(before, image(&root));
}
