//! Interactive stand-in. A tools/call waits for a downstream tool result, so
//! each write after that call really is late, independent of machine speed.
use super::{Helper, MODEL, paste, show_prompt, transcript_path};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::process::CommandExt,
    process::{Command, Stdio},
};

struct Session<'a> {
    id: &'a str,
    log: File,
    alias: String,
    tool: Helper,
    omit_details: bool,
}

type Counts = [u64; 5];
const FIRST: Counts = [100, 20, 17, 8, 4];
const PART: Counts = [40, 9, 7, 3, 2];
const WRITTEN: Counts = [50, 10, 6, 2, 1];
const SECOND: Counts = [60, 15, 11, 5, 3];
const FINAL: Counts = [13, 8, 5, 1, 2];

impl<'a> Session<'a> {
    fn open(id: &'a str, (tool, alias): (Helper, String)) -> Self {
        let (_, path) = transcript_path(id);
        Self {
            id,
            log: File::options().append(true).open(path).unwrap(),
            alias,
            tool,
            omit_details: false,
        }
    }

    fn call(&mut self, n: u32) {
        let params = json!({"name":self.alias,"arguments":{"n":n},
            "_meta":{"claudecode/toolUseId":format!("toolu_{n}")}});
        let result = self.tool.request(n + 1, "tools/call", params);
        assert_eq!(result["result"]["content"][0]["text"], format!("done {n}"));
    }

    fn row(&mut self, id: &str, content: Value, stop: Option<&str>, counts: Option<Counts>) {
        let mut message = json!({"id":id,"type":"message","model":MODEL,
            "role":"assistant","content":[content],"stop_reason":stop});
        if let Some([input, output, read, short, hour]) = counts {
            message["usage"] = json!({"input_tokens":input,"output_tokens":output,
                "cache_read_input_tokens":read,"cache_creation_input_tokens":short+hour});
            if !self.omit_details {
                message["usage"]["cache_creation"] = json!({
                    "ephemeral_5m_input_tokens":short,"ephemeral_1h_input_tokens":hour});
            }
        }
        let row = json!({"type":"assistant","message":message,"sessionId":self.id});
        writeln!(self.log, "{row}").unwrap();
    }

    fn tool_row(&mut self, n: u32, counts: Counts) {
        self.tool_block(n, Some(counts));
    }

    fn tool_block(&mut self, n: u32, counts: Option<Counts>) {
        let block = json!({"type":"tool_use","id":format!("toolu_{n}"),
            "name":format!("mcp__tools__{}", self.alias),"input":{"n":n}});
        self.row(&format!("msg_tool_{n}"), block, Some("tool_use"), counts);
    }

    fn partial(&mut self, id: &str) {
        self.row(
            id,
            json!({"type":"text","text":"Checking."}),
            None,
            Some(FIRST),
        );
    }

    fn text(&mut self, id: &str, text: &str, counts: Counts) {
        self.row(
            id,
            json!({"type":"text","text":text}),
            Some("end_turn"),
            Some(counts),
        );
    }

    fn written(&mut self) {
        self.text("msg_written", "Preface.\n[tool call lookup]", WRITTEN);
    }

    fn done(&mut self) {
        let row = json!({"type":"system","subtype":"turn_duration","sessionId":self.id});
        writeln!(self.log, "{row}").unwrap();
    }

    fn correct(&mut self, terminal: &mut impl Read) {
        self.done();
        show_prompt();
        let prompt = paste(terminal);
        assert!(prompt.contains("instead of calling the tools"));
        let (cwd, _) = transcript_path(self.id);
        let user =
            json!({"type":"user","cwd":cwd,"sessionId":self.id,"message":{"content":prompt}});
        writeln!(self.log, "{user}").unwrap();
    }
}

pub(super) fn run(id: &str, case: &str, tools: (Helper, String), mut terminal: impl Read) {
    let mut s = Session::open(id, tools);
    s.omit_details = matches!(case, "totals" | "classify");
    match case {
        "park-row" => s.partial("msg_tool_1"),
        "other-row" => s.partial("msg_unrelated"),
        _ => {}
    }
    s.call(1);
    if case == "split-row" {
        s.partial("msg_tool_1");
    }
    if case == "synthetic" {
        let row = json!({"type":"assistant","sessionId":s.id,
            "message":{"model":"<synthetic>","content":[]}});
        writeln!(s.log, "{row}").unwrap();
    }
    if case == "after-text" {
        s.text("msg_end", "End.", FINAL);
    }
    if case == "after-written" {
        s.written();
    }
    match case {
        "split-row" | "park-row" | "other-row" => s.tool_block(1, None),
        "split" | "increase" => s.tool_row(1, PART),
        "output-only" => s.tool_row(1, [100, 1, 17, 8, 4]),
        _ => s.tool_row(1, FIRST),
    }
    match case {
        "after-text" => {}
        "plain" | "totals" | "split-row" | "park-row" | "other-row" | "synthetic" => {
            s.text("msg_end", "End.", FINAL)
        }
        "no-usage" => {
            s.row(
                "msg_end",
                json!({"type":"text","text":"En"}),
                None,
                Some(FINAL),
            );
            s.row(
                "msg_end",
                json!({"type":"text","text":"d."}),
                Some("end_turn"),
                None,
            );
        }
        "twice" | "classify" | "output-only" => {
            s.call(2);
            s.omit_details = false;
            s.tool_row(1, FIRST);
            s.omit_details = case != "twice";
            s.tool_row(2, SECOND);
            s.text("msg_end", "End.", FINAL);
        }
        _ => {
            if case != "after-written" {
                s.written();
            }
            s.correct(&mut terminal);
            if case == "split" {
                s.tool_row(1, FIRST);
            }
            if matches!(case, "tool" | "early" | "increase") {
                if case != "early" {
                    s.tool_row(2, SECOND);
                }
                s.call(2);
                if case == "early" {
                    s.tool_row(2, SECOND);
                }
                s.tool_row(1, FIRST);
                s.text("msg_end", "End.", FINAL);
            } else {
                s.text("msg_corrected", "Corrected.", SECOND);
            }
        }
    }
    s.done();
    s.tool.finish();
    let _ = terminal.read(&mut [0]);
}

// Act as the terminal relay itself. Replace its input with /dev/null before
// publishing the turn boundary, so a correction cannot race a live reader.
pub(super) fn closing_terminal(id: &str, tools: (Helper, String), mut terminal: impl Read) {
    print!("\x1b[2J\x1b[H────────\r\n❯\r\n────────\r\n");
    io::stdout().flush().unwrap();
    let prompt = paste(&mut terminal);
    assert!(prompt.contains("TEST-LATE-closed"));
    let (cwd, path) = transcript_path(id);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let user = json!({"type":"user","cwd":cwd,"sessionId":id,"message":{"content":prompt}});
    fs::write(&path, format!("{user}\n")).unwrap();
    let mut s = Session::open(id, tools);
    s.call(1);
    s.tool_row(1, FIRST);
    s.written();
    s.tool.finish();
    let done = json!({"type":"system","subtype":"turn_duration","sessionId":id});
    let error = Command::new("/bin/sh")
        .args(["-c", "printf '%s\\n' \"$1\" >> \"$2\"", "finish"])
        .arg(done.to_string())
        .arg(path)
        .stdin(Stdio::null())
        .exec();
    panic!("could not close terminal input: {error}");
}
