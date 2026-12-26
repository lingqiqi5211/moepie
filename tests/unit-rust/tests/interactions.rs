use moepie_protocol::interactions::{Reply, request};
use serde_json::{Value, json};

fn body(s: &str) -> Value {
    let req = request(s.as_bytes()).unwrap();
    assert_eq!(req.target(), "m");
    serde_json::from_slice(&req.body).unwrap()
}

#[test]
fn turns_preserve_raw_calls_signatures_and_mixed_results() {
    let data = r#"{"model":" models/m ","input":[{"role":"user","content":"go"},
        {"type":"thought","summary":[{"text":"one"},{"text":"two"}],"signature":"s"},
        {"type":"model_output","content":[{"type":"text","text":"calling"}]},
        {"type":"function_call","name":"f","id":"a","arguments":{"z": 1.50, "a":987654321098765432101},"signature":"c"},
        {"role":"assistant","content":[{"type":"function_call","name":"g","arguments":"{\"z\": 1.50, \"a\":987654321098765432101}"},
        {"type":"function_result","call_id":"a","result":[{"type":"text","text":"x"},{"type":"image","data":"/9j/"},{"type":"text","text":"y"}],"is_error":true}]},
        {"type":"function_result","result":{"z": 1.50, "a":987654321098765432101}},
        {"type":"document","uri":"files/doc.pdf?download=1"},{"type":"google_search_call"}]}"#;
    let req = request(data.as_bytes()).unwrap();
    assert_eq!(req.model, " models/m ");
    let raw = String::from_utf8(req.body).unwrap();
    assert_eq!(
        raw.matches(r#"{"z": 1.50, "a":987654321098765432101}"#)
            .count(),
        3
    );
    let v = body(data);
    let c = v["contents"].as_array().unwrap();
    assert_eq!(c.len(), 3);
    assert_eq!(c[0], json!({"role":"user","parts":[{"text":"go"}]}));
    assert_eq!(c[1]["role"], "model");
    assert_eq!(
        c[1]["parts"][0],
        json!({"text":"onetwo","thought":true,"thoughtSignature":"s"})
    );
    assert_eq!(c[1]["parts"][1]["text"], "calling");
    assert_eq!(c[1]["parts"][2]["thoughtSignature"], "c");
    assert_eq!(c[1]["parts"][3]["functionCall"]["name"], "g");
    assert_eq!(c[2]["role"], "user");
    assert_eq!(
        c[2]["parts"][0]["functionResponse"],
        json!({"name":"","id":"a","response":{"error":"x\n\ny"},"parts":[{"inlineData":{"data":"/9j/","mimeType":"image/jpeg"}}]})
    );
    assert_eq!(
        c[2]["parts"][2],
        json!({"fileData":{"fileUri":"files/doc.pdf?download=1","mimeType":"application/pdf"}})
    );
}

#[test]
fn non_object_arguments_survive_buffered_google_requests() {
    use moepie_protocol::{Protocol::Gemini, request as generate};
    let ix = request(br#"{"model":"m","input":{"type":"function_call","name":"run","arguments":[1.50,987654321098765432101]}}"#).unwrap();
    let ir = generate::for_upstream(Gemini, Gemini, &ix.body).unwrap();
    let v: Value = serde_json::from_slice(&generate::upstream(&ir, Gemini, "m")).unwrap();
    assert_eq!(
        v["contents"][1]["parts"][0]["functionCall"]["args"]["input"],
        "[1.50,987654321098765432101]"
    );
}

#[test]
fn format_choice_safety_and_generation_options() {
    let v = body(
        r#"{"model":"m","system_instruction":[{"text":"a"},{"text":""},{"text":"b"}],"input":{"type":"text","text":"hello"},
    "tools":[{"type":"google_search"},{"type":"function","name":"f","description":"desc","parameters":{"type":"object"}},{"type":"url_context"},{"type":"code_execution"}],
    "generation_config":{"tool_choice":{"allowed_tools":{"tools":["f"]}},"max_output_tokens":0,"top_p":0.5,"top_k":4.25,"temperature":0,"seed":-1,"presence_penalty":1,"frequency_penalty":2,"stop_sequences":["END"],"thinking_level":"low","thinking_summaries":"Auto","image_config":{"aspect_ratio":"3:2"}},"tool_choice":"none",
    "response_format":[{"type":"image","image_size":"2K"},{"type":"text","mime_type":"application/json","schema":{"type":"object"}}],
    "safety_settings":[{"type":"dangerous_content","threshold":"block_none"},{"category":"harm_category_other","threshold":"x"}]}"#,
    );
    assert_eq!(v["systemInstruction"], json!({"parts":[{"text":"a\n\nb"}]}));
    assert_eq!(
        v["tools"],
        json!([{"functionDeclarations":[{"name":"f","description":"desc","parametersJsonSchema":{"type":"object"}}]},{"googleSearch":{}},{"urlContext":{}},{"codeExecution":{}}])
    );
    assert_eq!(
        v["toolConfig"]["functionCallingConfig"],
        json!({"mode":"ANY","allowedFunctionNames":["f"]})
    );
    assert_eq!(
        v["generationConfig"],
        json!({"maxOutputTokens":0,"topP":0.5,"topK":4.25,"temperature":0,"seed":-1,"presencePenalty":1,"frequencyPenalty":2,"stopSequences":["END"],"thinkingConfig":{"thinkingLevel":"low","includeThoughts":true},"imageConfig":{"imageSize":"2K"},"responseModalities":["IMAGE","TEXT"],"responseMimeType":"application/json","responseJsonSchema":{"type":"object"}})
    );
    assert_eq!(
        v["safetySettings"],
        json!([{"category":"HARM_CATEGORY_DANGEROUS_CONTENT","threshold":"BLOCK_NONE"},{"category":"HARM_CATEGORY_OTHER","threshold":"X"}])
    );
    let old = body(
        r#"{"model":"m","input":"ok","response_format":{"type":"array"},"tool_choice":"validated"}"#,
    );
    assert_eq!(
        old["generationConfig"],
        json!({"responseMimeType":"application/json","responseJsonSchema":{"type":"array"}})
    );
    assert_eq!(
        old["toolConfig"]["functionCallingConfig"]["mode"],
        "VALIDATED"
    );
}

#[test]
fn invalid_interaction_details_name_the_input_path() {
    for (extra, error) in [
        (r#""input":null"#, "input is required"),
        (
            r#""input":"hi","response_format":[{"type":true}]"#,
            "response_format: json: cannot unmarshal bool into Go struct field .type of type string",
        ),
        (
            r#""input":{"type":"function_call","name":"run","arguments":"not-json"}"#,
            "input[0]: arguments: invalid character 'o' in literal null (expecting 'u')",
        ),
        (
            r#""input":{"type":"function_call","name":"run","arguments":"{bad}"}"#,
            "input[0]: arguments: invalid character 'b' looking for beginning of object key string",
        ),
        (
            r#""input":[{"type":"thought"}]"#,
            "input has nothing to send",
        ),
        (
            r#""input":[{"role":"tool"}]"#,
            r#"input[0]: unknown role "tool""#,
        ),
        (
            r#""input":[{"role":"user","content":[{"type":"audio","data":"a"}]}]"#,
            "input[0].content[0]: audio data needs a mime_type",
        ),
        (
            r#""input":{"type":"image"}"#,
            "input[0]: image needs data or a uri",
        ),
        (
            r#""input":{"type":"function_call"}"#,
            "input[0]: a function_call needs a name",
        ),
        (
            r#""input":"ok","tools":[{"type":"function"}]"#,
            "tools[0]: a function needs a name",
        ),
        (
            r#""input":"ok","tools":[{"type":"computer_use"}]"#,
            r#"tools[0]: magpie doesn't serve the "computer_use" tool"#,
        ),
        (
            r#""input":"ok","tool_choice":{}"#,
            "tool_choice: expected a mode or allowed_tools",
        ),
        (
            r#""input":"ok","response_format":[{"type":"tts"}]"#,
            r#"response_format: magpie doesn't serve "tts""#,
        ),
    ] {
        let data = format!(r#"{{"model":"m",{extra}}}"#);
        assert_eq!(
            request(data.as_bytes()).err().unwrap(),
            format!("invalid request: {error}")
        );
    }
}

const CREATED: &str = "2026-01-01T00:00:00Z";
const SAMPLE: &str = r#"{"candidates":[{"content":{"parts":[{"thought":true,"text":"one"},{"thought":true,"text":"二","thoughtSignature":"s"},{"text":"a"},{"text":"b"},{"inlineData":{"mimeType":"image/png","data":"AQID"}},{"fileData":{"fileUri":"files/x","mimeType":"image/png"}},{"executableCode":{"language":"PYTHON","code":"x\n"}},{"codeExecutionResult":{"output":"y\n"},"thoughtSignature":"signed"},{"functionCall":{"name":"now","args":{"z": 1.50, "a":987654321098765432101}},"thoughtSignature":"c"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":10,"cachedContentTokenCount":2,"candidatesTokenCount":4,"thoughtsTokenCount":5,"toolUsePromptTokenCount":3}}"#;
struct ReplyOptions {
    stream: bool,
    summaries: bool,
}
fn reply(ReplyOptions { stream, summaries }: ReplyOptions) -> Reply {
    let req=request(json!({"model":"m","input":"ping","stream":stream,"generation_config":{"thinking_summaries":if summaries{"auto"}else{"none"}}}).to_string().as_bytes()).unwrap();
    Reply::new(&req, CREATED.into(), "unique".into())
}

#[test]
fn consecutive_signed_thoughts_have_distinct_steps() {
    let body=br#"{"candidates":[{"content":{"parts":[{"thought":true,"text":"one","thoughtSignature":"sig1"},{"thought":true,"text":"two","thoughtSignature":"sig2"}]}}]}"#;
    for stream in [false, true] {
        let mut codec = reply(ReplyOptions {
            stream,
            summaries: true,
        });
        let mut out = vec![];
        codec.json(body, &mut out).unwrap();
        codec.finish(CREATED, &mut out);
        if stream {
            let events: Vec<Value> = str::from_utf8(&out)
                .unwrap()
                .lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .filter(|s| *s != "[DONE]")
                .map(|s| serde_json::from_str(s).unwrap())
                .collect();
            let (steps, tail) = events.as_chunks::<4>();
            assert_eq!(steps.len(), 2);
            assert_eq!(tail.len(), 1);
            assert_eq!(tail[0]["event_type"], "interaction.completed");
            for (i, step) in steps.iter().enumerate() {
                assert!(step.iter().all(|e| e["index"] == i));
                assert_eq!(step[0]["event_type"], "step.start");
                assert_eq!(step[2]["delta"]["signature"], format!("sig{}", i + 1));
                assert_eq!(step[3]["event_type"], "step.stop");
            }
        } else {
            let v: Value = serde_json::from_slice(&out).unwrap();
            assert_eq!(
                v["steps"],
                json!([{"type":"thought","signature":"sig1","summary":[{"type":"text","text":"one"}]},{"type":"thought","signature":"sig2","summary":[{"type":"text","text":"two"}]}])
            );
        }
    }
}

#[test]
fn whole_steps_coalesce_text_and_keep_images_signatures_and_raw_arguments() {
    for summaries in [false, true] {
        let mut codec = reply(ReplyOptions {
            stream: false,
            summaries,
        });
        let mut out = vec![];
        codec.json(SAMPLE.as_bytes(), &mut out).unwrap();
        codec.finish(CREATED, &mut out);
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["status"], "requires_action");
        assert_eq!(
            v["usage"],
            json!({"total_input_tokens":10,"total_output_tokens":4,"total_cached_tokens":2,"total_thought_tokens":5,"total_tool_use_tokens":3,"total_tokens":22})
        );
        let steps = v["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 4);
        assert_eq!(steps[0]["signature"], "s");
        assert_eq!(
            steps[0]["summary"][0]["text"].as_str(),
            summaries.then_some("one二")
        );
        assert_eq!(
            steps[1]["content"],
            json!([{"type":"text","text":"ab"},{"type":"image","mime_type":"image/png","data":"AQID"},{"type":"image","uri":"files/x","mime_type":"image/png"},{"type":"text","text":"\n```python\nx\n```\n\n```\ny\n```\n"}])
        );
        assert_eq!(steps[2], json!({"type":"thought","signature":"signed"}));
        assert_eq!(steps[3]["signature"], "c");
        assert!(steps[3]["id"].as_str().unwrap().starts_with("call_"));
        assert!(
            String::from_utf8(out)
                .unwrap()
                .contains(r#""arguments":{"z": 1.50, "a":987654321098765432101}"#)
        );
    }
}

#[test]
fn steps_survive_every_byte_and_final_record_without_separator() {
    let data = format!(
        "data: {SAMPLE}\r\n\r\ndata: {{\"candidates\":[{{\"finishReason\":\"RECITATION\"}}]}}"
    );
    let run = |n| {
        let mut r = reply(ReplyOptions {
            stream: true,
            summaries: true,
        });
        let mut out = r.begin();
        for b in data.as_bytes().chunks(n) {
            r.read(Some(b), &mut out).unwrap();
        }
        r.read(None, &mut out).unwrap();
        r.finish(CREATED, &mut out);
        String::from_utf8(out).unwrap()
    };
    let s = run(1);
    assert_eq!(s, run(data.len()));
    assert_eq!(s.matches("event: step.start").count(), 4);
    assert_eq!(s.matches("event: step.stop").count(), 4);
    assert!(
        s.contains("the model stopped: RECITATION")
            && s.contains("thought_summary")
            && s.contains("arguments_delta")
    );
    assert!(s.ends_with("event: done\ndata: [DONE]\n\n"));
}
