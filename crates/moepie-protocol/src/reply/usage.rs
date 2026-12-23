use crate::{Protocol, ir::Usage};
use serde_json::{Value, json};

pub(crate) fn read(v: &Value, wire: Protocol) -> Usage {
    let (input, output, detail, thought) = match wire {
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
        reasoning: v[thought]["reasoning_tokens"].as_u64(),
        ..Usage::default()
    };
    if wire == Protocol::Chat {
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

pub(super) fn write(usage: Usage, wire: Protocol) -> Value {
    let input = usage.input.unwrap_or_default();
    let output = usage.output.unwrap_or_default();
    let total = input.saturating_add(output);
    let prompt = json!({"cached_tokens":usage.cache_read.unwrap_or_default(),"cache_write_tokens":usage.cache_write.unwrap_or_default()});
    let completion = json!({"reasoning_tokens":usage.reasoning.unwrap_or_default()});
    match wire {
        Protocol::Chat => {
            json!({"prompt_tokens":input,"completion_tokens":output,"total_tokens":total,"prompt_tokens_details":prompt,"completion_tokens_details":completion})
        }
        Protocol::Responses => {
            json!({"input_tokens":input,"output_tokens":output,"total_tokens":total,"input_tokens_details":prompt,"output_tokens_details":completion})
        }
    }
}
