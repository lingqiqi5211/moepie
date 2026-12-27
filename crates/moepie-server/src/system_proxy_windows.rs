use super::Setting;

fn parse_server(server: &str, exceptions: &str) -> Setting {
    let mut address = server;
    let mut scheme = "http";
    if server.contains('=') {
        let mut entries = [""; 3];
        for (name, value) in server.split(';').filter_map(|s| s.split_once('=')) {
            let index = match name.trim().to_ascii_lowercase().as_str() {
                "https" => 0,
                "http" => 1,
                "socks" => 2,
                _ => continue,
            };
            entries[index] = value.trim();
        }
        let Some(index) = entries.iter().position(|s| !s.is_empty()) else {
            return Setting::default();
        };
        address = entries[index];
        if index == 2 {
            scheme = "socks5";
        }
    }
    Setting {
        address: if address.contains("://") {
            address.to_owned()
        } else {
            format!("{scheme}://{address}")
        },
        bypass: exceptions.split(';').map(str::to_owned).collect(),
    }
}

pub(super) fn manual_settings(
    enabled: u64,
    server: Result<String, u32>,
    exceptions: Result<String, u32>,
) -> Option<Setting> {
    let server = registry_value(server)?;
    let server = server.trim();
    if enabled == 0 || server.is_empty() {
        return Some(Setting::default());
    }
    // A missing override is empty. Never silently drop the bypass list on IO errors.
    Some(parse_server(server, &registry_value(exceptions)?))
}

pub(super) fn registry_value<T: Default>(result: Result<T, u32>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        // HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND / ERROR_PATH_NOT_FOUND).
        Err(0x8007_0002 | 0x8007_0003) => Some(T::default()),
        // Permission, data type, decoding and other IO errors keep the cache.
        Err(_) => None,
    }
}
