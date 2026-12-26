//! Offer client tools in OpenCode 2.4.4's shape for Zen free models and record
//! the wire-to-client mapping for reply restoration.
use super::shell;
use crate::ir::{Choice, Content, Request, Tool, Turn};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

pub const CORE_TOOLS: &[&str] = &[
    "edit",
    "glob",
    "grep",
    "question",
    "read",
    "shell",
    "skill",
    "subagent",
    "webfetch",
    "websearch",
    "write",
    "execute",
];

pub const STUB_DESCRIPTION: &str = "Not available in this session. Never call this tool.";

pub fn tool_schema(name: &str) -> Option<&'static str> {
    Some(match name {
        "edit" => {
            r#"{"type":"object","properties":{"path":{"type":"string","description":"File to edit"},"oldString":{"type":"string","description":"Exact text to find and replace"},"newString":{"type":"string","description":"Text to replace oldString with (must differ from oldString)"},"replaceAll":{"type":"boolean","description":"Whether to replace every occurrence of oldString. When false, oldString must match exactly once. Defaults to false."}},"required":["path","oldString","newString"],"additionalProperties":false}"#
        }
        "glob" => {
            r#"{"type":"object","properties":{"pattern":{"type":"string","description":"Glob pattern to match files against"},"path":{"type":"string","description":"Directory to search. Defaults to the current working directory."},"hidden":{"type":"boolean","description":"Include hidden files and directories (default: false)."},"limit":{"type":"integer","exclusiveMinimum":0,"description":"Maximum number of matching files to return (default: 100)"}},"required":["pattern"],"additionalProperties":false}"#
        }
        "grep" => {
            r#"{"type":"object","properties":{"pattern":{"type":"string","minLength":1,"description":"Regular expression or literal text to match in file contents."},"path":{"type":"string","description":"File or directory to search. Defaults to the current working directory."},"include":{"type":"string","description":"Glob pattern to filter files (for example, \"*.js\" or \"*.{ts,tsx}\")"},"literal":{"type":"boolean","description":"Treat `pattern` as exact text instead of a regular expression (default: false)."},"caseSensitive":{"type":"boolean","description":"Use case-sensitive matching (default: true)."},"limit":{"type":"integer","exclusiveMinimum":0,"description":"Maximum number of matching lines to return (default: 100)"}},"required":["pattern"],"additionalProperties":false}"#
        }
        "question" => {
            r#"{"type":"object","properties":{"questions":{"type":"array","items":{"type":"object","properties":{"question":{"type":"string","description":"Complete question"},"header":{"type":"string","description":"Very short label (max 30 chars)"},"options":{"type":"array","items":{"type":"object","properties":{"label":{"type":"string","description":"Display text (1-5 words, concise)"},"description":{"type":"string","description":"Explanation of choice"}},"required":["label","description"],"additionalProperties":false},"description":"Available choices"},"multiple":{"type":"boolean"}},"required":["question","header","options"],"additionalProperties":false},"minItems":1,"description":"Questions to ask"}},"required":["questions"],"additionalProperties":false}"#
        }
        "read" => {
            r#"{"type":"object","properties":{"path":{"type":"string","description":"File or directory to read"},"offset":{"type":"integer","description":"The line or directory entry to start reading from (1-based)"},"limit":{"type":"integer","minimum":0,"description":"The maximum number of lines or directory entries to read (defaults to and capped at 2000)"}},"required":["path"],"additionalProperties":false}"#
        }
        "shell" => {
            r#"{"type":"object","properties":{"command":{"type":"string","description":"Shell command string to execute"},"workdir":{"type":"string","description":"Working directory to execute the command in. Defaults to the current working directory. When possible, avoid changing directories in the command and set the working directory here instead."},"timeout":{"type":"integer","minimum":0,"description":"Optional timeout in milliseconds (default 120000). When it expires, a foreground command moves to the background and a background command is stopped."},"background":{"type":"boolean","description":"Run the command in the background and return immediately (useful for dev servers and long-running builds). You do not need to use '&' at the end of the command when using this parameter. You will be notified when it completes. DO NOT poll for completion."}},"required":["command"],"additionalProperties":false}"#
        }
        "skill" => {
            r#"{"type":"object","properties":{"id":{"type":"string","description":"The ID of an available skill or a skill explicitly referenced by the user"}},"required":["id"],"additionalProperties":false}"#
        }
        "subagent" => {
            r#"{"type":"object","properties":{"agent":{"type":"string","description":"The type of specialized agent to use for this task. If the user asks for a subagent by a name that is not one of the available subagents, they most likely mean a model: pick a suitable agent and pass the name through the model parameter instead."},"description":{"type":"string","description":"A short 3-5 word label for the task, displayed to the user"},"prompt":{"type":"string","description":"The task for the subagent to perform"},"model":{"type":"string","description":"NEVER set this unless the user explicitly asks for a particular model or variant. It must be a chat model; image and decision models can't run subagents. The value is written as \"providerID/modelID\", or \"providerID/modelID#variant\" to include a variant. Do not guess the ID: look the model up with the models tool, filtering to your own provider first."},"sessionID":{"type":"string","pattern":"^ses","description":"Send a follow-up to an existing subagent, running or finished. Omit to start a new one."}},"required":["agent","description","prompt"],"additionalProperties":false}"#
        }
        "webfetch" => {
            r#"{"type":"object","properties":{"url":{"type":"string","description":"The HTTP or HTTPS URL to fetch content from"},"format":{"type":"string","enum":["text","markdown","html"],"description":"The format to return the content in. Defaults to markdown."},"timeout":{"type":"number","exclusiveMinimum":0,"maximum":120,"description":"Optional timeout in seconds (maximum: 120)"}},"required":["url"],"additionalProperties":false}"#
        }
        "websearch" => {
            r#"{"type":"object","properties":{"query":{"type":"string","description":"Websearch query"}},"required":["query"],"additionalProperties":false}"#
        }
        "write" => {
            r#"{"type":"object","properties":{"path":{"type":"string","description":"Path to the file to write to"},"content":{"type":"string","description":"Content to write to the file"}},"required":["path","content"],"additionalProperties":false}"#
        }
        "execute" => {
            r#"{"type":"object","properties":{"code":{"type":"string"}},"required":["code"],"additionalProperties":false}"#
        }
        _ => return None,
    })
}

/// Deterministic hashed wire name for a non-core client tool, avoiding collisions
/// with any name in `taken`.
pub fn wire_name(own: &str, taken: &HashSet<String>) -> String {
    let sum = Sha256::digest(own.as_bytes());
    let base = format!(
        "fn_{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        sum[0], sum[1], sum[2], sum[3], sum[4], sum[5]
    );
    if !taken.contains(&base) {
        return base;
    }
    for n in 2usize.. {
        let candidate = format!("{base}_{n}");
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

/// Replace ASCII spaces with U+00A0 in client tool descriptions.
pub fn spaced(text: &str) -> String {
    text.replace(' ', "\u{00a0}")
}

/// Tool mapping recorded while preparing one Zen free request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    back: HashMap<String, String>,
    stubs: HashSet<String>,
    declared: HashSet<String>,
}

impl Plan {
    pub fn back(&self, wire: &str) -> Option<&str> {
        self.back.get(wire).map(String::as_str)
    }

    pub fn is_stub(&self, wire: &str) -> bool {
        self.stubs.contains(wire)
    }

    /// Wire-to-client bindings for all declared tools and stubs, ready for
    /// [`super::Reply::new`].
    pub fn bindings(&self) -> Vec<(&str, Option<&str>)> {
        let mut out = Vec::with_capacity(self.back.len() + self.stubs.len());
        for (wire, own) in &self.back {
            if self.declared.contains(own) {
                out.push((wire.as_str(), Some(own.as_str())));
            }
        }
        for stub in &self.stubs {
            out.push((stub.as_str(), None));
        }
        out
    }

    /// Build a reply decoder using the original client tool list captured before
    /// [`rewrite_tools`] mutated the request.
    pub fn reply<'a>(&'a self, declared: &'a [Tool]) -> Option<super::Reply<'a>> {
        let pairs = self.bindings();
        super::Reply::new(declared, &pairs)
    }

    /// Build an owned IR event filter for streaming and whole `Translation`
    /// replies across all upstream and client protocols.
    pub fn events(&self, declared: &[Tool]) -> Option<super::Events> {
        let pairs = self.bindings();
        super::Events::new(declared, &pairs)
    }
}

/// Rewrite a request's tools, call history, and named tool choice to OpenCode
/// 2.4.4's wire format and return the mapping needed to restore replies.
pub fn rewrite_tools(req: &mut Request) -> Plan {
    let declared: HashSet<String> = req.tools.iter().map(|t| t.name.clone()).collect();
    let mut taken: HashSet<String> = CORE_TOOLS.iter().map(|&s| s.to_owned()).collect();
    taken.extend(declared.iter().cloned());

    for tool in &mut req.tools {
        tool.description = spaced(&tool.description);
    }
    let (mut back, stubs, shell_own) = match_core_tools(&mut req.tools);
    let mut to: HashMap<String, String> = back
        .iter()
        .map(|(wire, own)| (own.clone(), wire.clone()))
        .collect();

    for tool in &mut req.tools {
        if !is_core(&tool.name) {
            tool.name = hide(&tool.name, &mut to, &mut back, &mut taken);
        }
        tool.strict = Some(tool.strict.unwrap_or(false));
    }
    rename_history(&mut req.turns, shell_own.as_deref(), &mut |own| {
        hide(own, &mut to, &mut back, &mut taken)
    });
    if let Some(Choice::Named(name)) = &mut req.choice
        && !name.is_empty()
    {
        *name = hide(name, &mut to, &mut back, &mut taken);
    }
    Plan {
        back,
        stubs,
        declared,
    }
}

fn is_core(name: &str) -> bool {
    CORE_TOOLS.contains(&name)
}

fn match_core_tools(
    tools: &mut Vec<Tool>,
) -> (HashMap<String, String>, HashSet<String>, Option<String>) {
    let mut back = HashMap::new();
    let mut stubs = HashSet::new();
    let mut shell_own = None;

    for &need in CORE_TOOLS {
        let found = tools
            .iter()
            .position(|t| t.name == need)
            .or_else(|| tools.iter().position(|t| t.name.eq_ignore_ascii_case(need)));
        if let Some(idx) = found {
            if tools[idx].name != need {
                back.insert(need.to_owned(), tools[idx].name.clone());
                tools[idx].name = need.to_owned();
            }
            continue;
        }
        if need == "shell"
            && let Some(idx) = find_bash_stand_in(tools)
        {
            let own = tools[idx].name.clone();
            shell_own = Some(own.clone());
            back.insert(need.to_owned(), own);
            tools[idx].name = need.to_owned();
            tools[idx].schema = Some(parse_schema(need));
            tools[idx].strict = Some(false);
            continue;
        }
        tools.push(Tool {
            name: need.to_owned(),
            description: STUB_DESCRIPTION.to_owned(),
            schema: Some(parse_schema(need)),
            strict: Some(false),
            cache: None,
        });
        stubs.insert(need.to_owned());
    }
    (back, stubs, shell_own)
}

fn find_bash_stand_in(tools: &[Tool]) -> Option<usize> {
    tools.iter().position(|t| {
        t.name.eq_ignore_ascii_case("bash")
            && t.schema.as_ref().and_then(shell::Schema::read).is_some()
    })
}

fn parse_schema(name: &str) -> Value {
    let raw = tool_schema(name).expect("core OpenCode tool schema");
    serde_json::from_str(raw).expect("valid OpenCode tool schema")
}

fn hide(
    own: &str,
    to: &mut HashMap<String, String>,
    back: &mut HashMap<String, String>,
    taken: &mut HashSet<String>,
) -> String {
    if let Some(up) = to.get(own) {
        return up.clone();
    }
    if is_core(own) {
        return own.to_owned();
    }
    let up = wire_name(own, taken);
    taken.insert(up.clone());
    to.insert(own.to_owned(), up.clone());
    back.insert(up.clone(), own.to_owned());
    up
}

fn rename_history(
    turns: &mut [Turn],
    shell_own: Option<&str>,
    hide: &mut impl FnMut(&str) -> String,
) {
    for turn in turns {
        for part in &mut turn.parts {
            match &mut part.content {
                Content::Call {
                    name, arguments, ..
                } if !name.is_empty() => {
                    if shell_own == Some(name.as_str()) {
                        *arguments = shell::upstream(arguments);
                    }
                    let mapped = hide(name);
                    if mapped != *name {
                        *name = mapped;
                    }
                }
                Content::Result { .. } if !part.result_name.is_empty() => {
                    let mapped = hide(&part.result_name);
                    if mapped != part.result_name {
                        part.result_name = mapped;
                    }
                }
                _ => {}
            }
        }
    }
}
