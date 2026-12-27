use super::Setting;

pub(super) fn scutil(output: &str) -> Setting {
    let mut fields = std::collections::HashMap::new();
    let mut bypass = Vec::new();
    let mut in_list = false;
    for line in output.lines().map(str::trim) {
        if line == "}" {
            in_list = false;
        } else if let Some((key, value)) = line.split_once(" : ") {
            if in_list {
                bypass.push(value.to_owned());
            } else if key == "ExceptionsList" {
                in_list = true;
            } else {
                fields.insert(key, value);
            }
        }
    }
    let field = |key: &str| fields.get(key).copied().unwrap_or_default();
    for (key, scheme) in [("HTTPS", "http"), ("HTTP", "http"), ("SOCKS", "socks5")] {
        let host = field(&format!("{key}Proxy"));
        if field(&format!("{key}Enable")) != "1" || host.is_empty() {
            continue;
        }
        let port = field(&format!("{key}Port"));
        let authority = if port.is_empty() {
            host.to_owned()
        } else if host.contains(':') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        return Setting {
            address: format!("{scheme}://{authority}"),
            bypass,
        };
    }
    Setting::default()
}
