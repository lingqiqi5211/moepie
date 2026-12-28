use crate::{
    Protocol,
    ir::{Deferred, Usage},
};
use serde_json::{Value, json};

fn deferred(v: &Value) -> Option<Deferred> {
    let input = v["prompt_tokens"].as_u64().unwrap_or_default();
    let output = v["completion_tokens"].as_u64().unwrap_or_default();
    if input == 0 && output == 0 {
        return None;
    }
    let cache_read = v["cached_tokens"].as_u64().unwrap_or_default();
    let cache_write = v["cache_write_tokens"].as_u64().unwrap_or_default();
    Some(Deferred {
        input: input.max(cache_read.saturating_add(cache_write)),
        output,
        cache_read,
        cache_write,
    })
}

pub(crate) fn read(v: &Value, wire: Protocol) -> Usage {
    let (input, output, detail, thought) = match wire {
        Protocol::Messages => return read_messages(v),
        Protocol::Gemini => {
            let cache = v["cachedContentTokenCount"].as_u64();
            let thought = v["thoughtsTokenCount"].as_u64();
            let output = v["candidatesTokenCount"].as_u64();
            return Usage {
                input: v["promptTokenCount"].as_u64().max(cache),
                // Keep candidate and thought counts separate until both frames arrive.
                output,
                cache_read: cache,
                reasoning: thought,
                ..Usage::default()
            };
        }
        Protocol::Chat => (
            "prompt_tokens",
            "completion_tokens",
            "prompt_tokens_details",
            "completion_tokens_details",
        ),
        Protocol::Responses => (
            "input_tokens",
            "output_tokens",
            "input_tokens_details",
            "output_tokens_details",
        ),
    };
    let mut usage = Usage {
        input: v[input].as_u64(),
        output: v[output].as_u64(),
        cache_read: v[detail]["cached_tokens"].as_u64(),
        cache_write: v[detail]["cache_write_tokens"].as_u64(),
        cache_write_1h: v["cache_creation"]["ephemeral_1h_input_tokens"].as_u64(),
        reasoning: v[thought]["reasoning_tokens"].as_u64(),
        ..Usage::default()
    };
    if wire == Protocol::Chat {
        usage.deferred = deferred(&v["magpie_deferred"]);
        usage.cache_unknown = v["magpie_cache_unknown"].as_bool() == Some(true);
        for key in ["prompt_cache_hit_tokens", "cached_tokens"] {
            if usage.cache_read.unwrap_or(0) == 0 {
                usage.cache_read = v[key].as_u64().or(usage.cache_read);
            }
        }
        if usage.cache_read.unwrap_or(0) == 0 && usage.cache_write.unwrap_or(0) == 0 {
            usage.cache_read = v["cache_read_input_tokens"].as_u64().or(usage.cache_read);
            usage.cache_write = v["cache_creation_input_tokens"]
                .as_u64()
                .or(usage.cache_write);
            let cached = usage
                .cache_read
                .unwrap_or(0)
                .saturating_add(usage.cache_write.unwrap_or(0));
            if let Some(n) = usage.input
                && n < cached
            {
                usage.input = Some(n.saturating_add(cached));
            }
        }
    }
    // Input on the IR includes cached tokens. Relays sometimes publish
    // only their cache counters or a prompt count smaller than the cache.
    let cached = usage
        .cache_read
        .unwrap_or(0)
        .saturating_add(usage.cache_write.unwrap_or(0));
    if cached > usage.input.unwrap_or(0) {
        usage.input = Some(cached);
    }
    usage
}

// Messages excludes cache hits and fills from input_tokens. Keep partial
// snapshots separate until all three counters have been merged.
pub(super) fn read_messages(v: &Value) -> Usage {
    let creation = &v["cache_creation"];
    let hour = creation["ephemeral_1h_input_tokens"].as_u64();
    let short = creation["ephemeral_5m_input_tokens"].as_u64();
    let mut write = v["cache_creation_input_tokens"].as_u64();
    if hour.is_some() || short.is_some() {
        write = write.max(Some(
            hour.unwrap_or_default()
                .saturating_add(short.unwrap_or_default()),
        ));
    }
    Usage {
        input: v["input_tokens"].as_u64(),
        output: v["output_tokens"].as_u64(),
        cache_read: v["cache_read_input_tokens"].as_u64(),
        cache_write: write,
        cache_write_1h: hour,
        cache_unknown: v["magpie_cache_unknown"].as_bool() == Some(true),
        ..Usage::default()
    }
}

pub(super) fn write(usage: Usage, wire: Protocol) -> Value {
    let input = usage.input.unwrap_or_default();
    let output = usage.output.unwrap_or_default();
    let total = input.saturating_add(output);
    let prompt = json!({"cached_tokens":usage.cache_read.unwrap_or_default(),"cache_write_tokens":usage.cache_write.unwrap_or_default()});
    let completion = json!({"reasoning_tokens":usage.reasoning.unwrap_or_default()});
    match wire {
        Protocol::Gemini => {
            let reasoning = usage.reasoning.unwrap_or_default();
            let mut v = json!({"promptTokenCount":input,"candidatesTokenCount":output.saturating_sub(reasoning),"totalTokenCount":total});
            if reasoning != 0 {
                v["thoughtsTokenCount"] = reasoning.into();
            }
            if let Some(n) = usage.cache_read.filter(|n| *n != 0) {
                v["cachedContentTokenCount"] = n.into();
            }
            v
        }
        Protocol::Messages => {
            let read = usage.cache_read.unwrap_or_default();
            let write = usage.cache_write.unwrap_or_default();
            let mut value = json!({"input_tokens":input.saturating_sub(read).saturating_sub(write),"output_tokens":output,"cache_read_input_tokens":read,"cache_creation_input_tokens":write});
            if let Some(hour) = usage.cache_write_1h {
                let hour = hour.min(write);
                value["cache_creation"] = json!({"ephemeral_5m_input_tokens":write-hour,"ephemeral_1h_input_tokens":hour});
            }
            value
        }
        Protocol::Chat => {
            json!({"prompt_tokens":input,"completion_tokens":output,"total_tokens":total,"prompt_tokens_details":prompt,"completion_tokens_details":completion})
        }
        Protocol::Responses => {
            json!({"input_tokens":input,"output_tokens":output,"total_tokens":total,"input_tokens_details":prompt,"output_tokens_details":completion})
        }
    }
}
