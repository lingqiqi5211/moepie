use super::*;

#[test]
fn parallel_results() {
    let v = json!({"contents":[{"role":"model","parts":[{"functionCall":{"name":"first","id":"a!"}},{"functionCall":{"name":"second","id":"b"}}]},
        {"role":"user","parts":[{"text":"after"},{"functionResponse":{"id":"a!","response":{"output":"one"},"parts":[{"inlineData":{"mimeType":"image/png","data":"aQ=="}},{"fileData":{"mimeType":"image/png","fileUri":"gs://x"}}]}},{"functionResponse":{"id":"b","response":{"output":"two"},"parts":[{"inlineData":{"mimeType":"image/png","data":"bQ=="}}]}},{"functionResponse":{"id":"b","response":{"output":"repeat"}}}]}]});
    let b = envelope(parse(v.clone()), ag(None), "claude");
    let p = &b["request"]["contents"][2]["parts"];
    assert_eq!(
        p[0]["functionResponse"]["response"],
        json!({"result":"one"})
    );
    assert_eq!(
        p[1]["functionResponse"]["response"],
        json!({"result":"two"})
    );
    assert_eq!(p[2]["text"], "2 images returned by tool first (call a_):");
    assert_eq!(p[3]["inlineData"]["data"], "aQ==");
    assert_eq!(p[4]["fileData"]["fileUri"], "gs://x");
    assert_eq!(p[5]["text"], "Image returned by tool second (call b):");
    assert_eq!(p[6]["inlineData"]["data"], "bQ==");
    assert_eq!(p[7]["text"], "after");
    assert_eq!(p.as_array().unwrap().len(), 8);
    for a in [Account::Gemini, ag(None)] {
        let b = envelope(parse(v.clone()), a, "gemini-3");
        let turns = &b["request"]["contents"];
        assert_eq!(turns[2]["parts"].as_array().unwrap().len(), 5);
        assert_eq!(turns[2]["parts"][1]["inlineData"]["data"], "aQ==");
        assert_eq!(turns[3]["parts"], json!([{"text":"after"}]));
    }
}
#[test]
fn history_edges() {
    let v = json!({"contents":[{"role":"model","parts":[{"functionCall":{"id":"a"}},{"functionCall":{"id":"b","name":"b"}}]}, {"role":"user","parts":[{"functionResponse":{"id":"b","response":{"output":"ok"}}},{"text":"next"}]},{"role":"model","parts":[{"text":"last"}]}]});
    for (account, model, key, n) in [
        (Account::Gemini, "gemini", "output", 6),
        (ag(None), "claude", "result", 5),
    ] {
        let body = envelope(parse(v.clone()), account, model);
        let t = body["request"]["contents"].as_array().unwrap();
        assert_eq!(t.len(), n);
        assert_eq!(
            t[0]["parts"][0]["text"],
            "[Continuing from previous AI thoughts...]"
        );
        assert_eq!(t[2]["parts"][0]["functionResponse"]["name"], "tool");
        assert_eq!(
            t[2]["parts"][0]["functionResponse"]["response"][key],
            "[The result of this tool call is unavailable: the turn was interrupted.]"
        );
        assert_eq!(t[2]["parts"][1]["functionResponse"]["id"], "b");
        assert_eq!(t[n - 1]["parts"][0]["text"], "Continue.");
    }
}
#[test]
fn google_tools() {
    let v = json!({"tools":[{"googleSearch":{}},{"urlContext":{}}],"generationConfig":{"imageConfig":{"aspectRatio":"4:3"},"responseModalities":["TEXT"]}});
    let gem = envelope(parse(v.clone()), Account::Gemini, "gemini-3");
    assert_eq!(gem["request"]["tools"], v["tools"]);
    assert_eq!(
        gem["request"]["generationConfig"],
        json!({"imageConfig":{"aspectRatio":"4:3"}})
    );
    let img = envelope(parse(v), ag(None), "gemini-image");
    assert_eq!(img["request"]["tools"], json!([{"googleSearch":{}}]));
    assert_eq!(
        img["request"]["generationConfig"]["responseModalities"],
        json!(["TEXT", "IMAGE"])
    );
    let mut req = parse(json!({"tools":[{"functionDeclarations":[{"name":"f"}]}]}));
    req.choice = Some(Choice::Named("f".into()));
    let b = envelope(req, ag(None), "claude");
    assert_eq!(
        b["request"]["toolConfig"]["functionCallingConfig"],
        json!({"mode":"ANY","allowedFunctionNames":["f"]})
    );
}
