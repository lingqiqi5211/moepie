//! Item IDs identify history entries. Call IDs pair tools and their results.
use super::{Account, Action, Object, Target, Vendor, edit, edit_items, get, kind, put};
use sha2::{Digest, Sha256};

const LIMIT: usize = 64;

impl Target<'_> {
    /// Call on Responses relays and native Codex traffic. Other relays also
    /// validate the two tool prefixes, but may use opaque item IDs.
    pub fn ids(self, body: Vec<u8>, refused: bool) -> Vec<u8> {
        let validate = refused
            || self.openai()
            || self.account == Account::Copilot
            || self.rules.vendor == Vendor::Azure;
        let native = self.account == Account::Codex;
        if memchr::memmem::find(&body, b"id").is_none() {
            return body;
        }
        edit(body, |root| {
            edit_items(root, |item| {
                let changed = native && shorten_call(item);
                let Some(id) = get::<String>(item, "id").filter(|s| !s.is_empty()) else {
                    return if changed {
                        Action::Update
                    } else {
                        Action::Keep
                    };
                };
                let typ = kind(item);
                let corrected = prefixed(&typ, &id);
                let value = corrected.as_deref().unwrap_or(&id);
                if validate && (value.len() > LIMIT || !safe(value)) {
                    return sanitize(item, &typ, value);
                }
                if let Some(new) = corrected {
                    put(item, "id", new);
                    Action::Update
                } else if changed {
                    Action::Update
                } else {
                    Action::Keep
                }
            })
        })
    }
}

pub(super) fn shorten_call(item: &mut Object) -> bool {
    let Some(id) = get::<String>(item, "call_id").filter(|s| s.len() > LIMIT) else {
        return false;
    };
    put(item, "call_id", format!("{:x}", Sha256::digest(id.trim())));
    true
}

fn prefixed(typ: &str, id: &str) -> Option<String> {
    let prefix = match typ {
        "tool_search_call" => "tsc_",
        "custom_tool_call" => "ctc_",
        _ => return None,
    };
    if id.starts_with(prefix) {
        return None;
    }
    let rest = id
        .split_once('_')
        .map(|(_, v)| v)
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    Some(format!("{prefix}{rest}"))
}

fn allowed(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_')
}
fn safe(s: &str) -> bool {
    s.chars().all(allowed)
}

fn sanitize(item: &mut Object, typ: &str, id: &str) -> Action {
    // A foreign reasoning handle with invalid characters cannot be replayed.
    if typ == "reasoning" && !safe(id) {
        return Action::Drop;
    }
    if id.len() <= LIMIT {
        put(item, "id", id.replace(|c| !allowed(c), "_"));
    } else if let Some(prefix) = required_prefix(typ, id) {
        let hash = format!("{:x}", Sha256::digest(id));
        put(
            item,
            "id",
            format!("{prefix}{}", &hash[..LIMIT - prefix.len()]),
        );
    } else {
        item.remove("id");
    }
    Action::Update
}

fn required_prefix<'a>(typ: &str, id: &'a str) -> Option<&'a str> {
    Some(match typ {
        ""
        | "message"
        | "function_call"
        | "function_call_output"
        | "custom_tool_call"
        | "custom_tool_call_output"
        | "tool_search_call"
        | "tool_search_output"
        | "computer_call_output"
        | "shell_call"
        | "shell_call_output"
        | "apply_patch_call"
        | "apply_patch_call_output"
        | "mcp_approval_response"
        | "additional_tools"
        | "compaction" => return None,
        "reasoning" => "rs_",
        "web_search_call" => "ws_",
        "file_search_call" => "fs_",
        "computer_call" => "cu_",
        "image_generation_call" => "ig_",
        "code_interpreter_call" => "ci_",
        "mcp_call" => "mcp_",
        "mcp_list_tools" => "mcpl_",
        "mcp_approval_request" => "mcpr_",
        _ => match id.find('_') {
            Some(n @ 1..=4) if safe(&id[..n]) => &id[..=n],
            _ => "",
        },
    })
}
