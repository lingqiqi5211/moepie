use moepie_gateway::retry::resume::{Cut, plan};
use moepie_protocol::{Protocol::*, ir::Event, quirks::Rules};
use serde_json::{Value, json};
const BODY: &[u8] = br#"{"messages":[{"role":"user","content":"hi"}]}"#;
fn kimi() -> Rules<'static> {
    Rules::new("localhost", "", "kimi-k3")
}

#[test]
fn resume_marks() {
    for (rules, key) in [
        (kimi(), "partial"),
        (Rules::new("api.deepseek.com", "", "m"), "prefix"),
    ] {
        let p = plan(
            rules,
            Chat,
            BODY,
            Cut {
                text: "hi\n",
                thinking: "why",
                retries: 1,
                ..Cut::default()
            },
        )
        .unwrap();
        let v: Value = serde_json::from_slice(&p.body).unwrap();
        assert_eq!(p.beta, key == "prefix");
        assert_eq!(
            v["messages"][1],
            json!({"role":"assistant","content":"hi","reasoning_content":"why",(key):true})
        );
    }
    let thought = Cut {
        thinking: "trace",
        ..Cut::default()
    };
    assert_eq!(plan(kimi(), Messages, BODY, thought).unwrap().body, BODY);
    let p = plan(
        kimi(),
        Messages,
        BODY,
        Cut {
            text: "go  ",
            thinking: "trace",
            ..Cut::default()
        },
    )
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&p.body).unwrap()["messages"][1],
        json!({"role":"assistant","content":[{"type":"text","text":"go"}]})
    );
}

#[test]
fn resume_guards() {
    let cut = || Cut {
        text: "x",
        status: 502,
        ..Cut::default()
    };
    assert!(plan(kimi(), Chat, BODY, cut()).is_some());
    for c in [
        Cut::default(),
        Cut {
            tool_started: true,
            ..cut()
        },
        Cut {
            cancelled: true,
            ..cut()
        },
        Cut {
            refused: true,
            ..cut()
        },
        Cut {
            code: "over",
            ..cut()
        },
        Cut {
            retries: 2,
            ..cut()
        },
        Cut {
            status: 400,
            ..cut()
        },
        Cut {
            status: 404,
            ..cut()
        },
        Cut {
            status: 422,
            ..cut()
        },
    ] {
        assert!(plan(kimi(), Chat, BODY, c).is_none());
    }
    for wire in [Gemini, Responses] {
        assert!(plan(kimi(), wire, BODY, cut()).is_none());
    }
    assert!(
        plan(
            Rules::new("kimi.example.org", "", "kimi-k3"),
            Chat,
            BODY,
            cut()
        )
        .is_none()
    );
}

#[test]
fn echo() {
    let echo = || {
        plan(
            kimi(),
            Chat,
            BODY,
            Cut {
                text: "你好",
                ..Cut::default()
            },
        )
        .unwrap()
        .echo
    };
    let mut e = echo();
    for event in [
        Event::ThinkingStart,
        Event::Thinking("repeat".into()),
        Event::Text("你".into()),
    ] {
        assert!(e.filter(event).next().is_none());
    }
    assert!(matches!(e.filter(Event::Text("好呀".into())).next(),Some(Event::Text(s)) if s=="呀"));
    assert_eq!(e.text("你好"), "你好");
    let mut e = echo();
    assert_eq!(e.text("你"), "");
    assert_eq!(e.text("们"), "你们");
    assert_eq!(echo().text("你好"), "");
}
