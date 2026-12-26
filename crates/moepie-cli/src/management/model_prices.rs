use super::{
    Context, Preferences, ProviderSettings, invalid, offering, problem, reset, safe, tokens,
};
use serde_json::{Value, json};
use std::io;

fn rates(values: &[f64]) -> io::Result<Value> {
    if !matches!(values.len(), 4 | 5) {
        return Err(invalid());
    }
    Ok(
        json!({"input":values[0],"output":values[1],"cache_read":values[2],"cache_write":values[3],"cache_write_1h":values.get(4).copied().unwrap_or_default()}),
    )
}
fn parse(args: &[String]) -> io::Result<Value> {
    let mut it = args.iter().peekable();
    let mut base = None;
    let mut tiers = Vec::new();
    let mut start = None;
    loop {
        let mut values = Vec::new();
        while it
            .peek()
            .is_some_and(|s| *s != "--tier" && !s.starts_with("--tier="))
        {
            for n in it
                .next()
                .unwrap()
                .split([',', ' ', '/'])
                .filter(|v| !v.is_empty())
            {
                let rate = n.parse::<f64>().map_err(|_| invalid())?;
                if !rate.is_finite() || rate < 0.0 {
                    return Err(invalid());
                }
                values.push(rate);
            }
        }
        let mut price = rates(&values)?;
        if let Some(n) = start {
            price["above"] = json!(n);
            tiers.push(price);
        } else {
            base = Some(price);
        }
        let Some(flag) = it.next() else { break };
        let n = flag
            .strip_prefix("--tier=")
            .or_else(|| it.next().map(String::as_str))
            .ok_or_else(invalid)?;
        start = Some(tokens(n)?);
    }
    tiers.sort_by_key(|v| v["above"].as_i64());
    let mut base = base.ok_or_else(invalid)?;
    base["tiers"] = Value::Array(tiers);
    Ok(base)
}
pub(super) fn display(raw: &str) -> io::Result<String> {
    let value: Value = serde_json::from_str(raw).map_err(|_| invalid())?;
    let show = |v: &Value| {
        [
            "input",
            "output",
            "cache_read",
            "cache_write",
            "cache_write_1h",
        ]
        .iter()
        .filter_map(|k| v[*k].as_f64())
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",")
    };
    let mut text = show(&value);
    if let Some(tiers) = value["tiers"].as_array() {
        for t in tiers {
            text.push_str(&format!(
                " --tier {} {}",
                t["above"].as_i64().ok_or_else(invalid)?,
                show(t)
            ));
        }
    }
    Ok(text)
}
pub(super) fn edit(
    ctx: &Context<'_>,
    prefs: &mut Preferences,
    provider: Option<&ProviderSettings>,
    raw: &str,
    args: &[String],
) -> io::Result<String> {
    let (pid, m) = raw.split_once('/').ok_or_else(invalid)?;
    if pid == "*" && (m.trim().is_empty() || m.trim() == "*") {
        return Err(invalid());
    }
    let key = if pid == "*" {
        format!("*/{}", m.trim().to_lowercase())
    } else if (reset(args) || args.is_empty()) && prefs.model_prices.contains_key(raw) {
        raw.into()
    } else {
        format!("{}/{m}", provider.map_or(pid, |p| &p.id))
    };
    if reset(args) {
        prefs.set_price(&key, None).map_err(problem)?;
        return Ok("✓ price reset\n".into());
    }
    if pid != "*" && provider.is_none() {
        return Err(invalid());
    }
    if !args.is_empty() {
        if pid != "*" {
            let p = provider.ok_or_else(invalid)?;
            offering(ctx, p, m, prefs)?.require(m).map_err(problem)?;
        }
        prefs.set_price(&key, Some(parse(args)?)).map_err(problem)?;
    }
    if let Some(v) = prefs.model_prices.get(&key) {
        return Ok(format!(
            "{} · {} USD per million tokens\n",
            safe(&key),
            display(v.get())?
        ));
    }
    let (pid, m) = key.split_once('/').ok_or_else(invalid)?;
    let unknown = || format!("{} · no price is known for it\n", safe(&key));
    if pid == "*" {
        return Ok(unknown());
    }
    let frame = ctx.frame()?;
    let Some(price) = frame.generation.prices.price(pid, m, ctx.now) else {
        return Ok(unknown());
    };
    let r = price.base;
    Ok(format!(
        "{} · {},{},{},{} USD per million tokens\n",
        safe(&key),
        r.input,
        r.output,
        r.cache_read,
        r.cache_write
    ))
}
