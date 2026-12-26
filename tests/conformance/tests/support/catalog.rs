//! Model discovery needs client preferences, which --config does not load.
use super::*;

impl Target {
    pub async fn catalog(&self, base: &str) -> Gateway {
        let providers = json!([{"id":"fake","name":"Fake","key":"provider-test",
            "models":["m1","m2"],"chat":format!("{base}/v1")}]);
        self.start_config(providers, None, false, Some(Fixture::Catalog))
            .await
    }

    pub(super) fn write_config(
        &self,
        home: &TestSandbox,
        cmd: &mut Command,
        providers: Value,
        explicit: bool,
    ) {
        let config = if self.legacy {
            home.path(".config/moepie/providers.json")
        } else {
            let file = home.path("gateway.json");
            if explicit {
                cmd.arg("--config").arg(&file);
            }
            file
        };
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(config, json!({"providers":providers}).to_string()).unwrap();
    }
}

pub(super) fn write(home: &TestSandbox, legacy: bool, providers: &Value) {
    let root = home.path(".config/moepie");
    let dir = if legacy { root } else { root.join("v2") };
    fs::create_dir_all(&dir).unwrap();
    let save = |file: &str, data: Value| fs::write(dir.join(file), data.to_string()).unwrap();
    let groups = json!([{"id":"work","name":"m1","members":["fake/m1"]},
        {"id":"mine","name":"Mine","members":["fake/m1"]}]);
    let prefs = json!({"agentSuffix":{"plain":"off","mine":"own","byid":"id","byname":"first"},
        "hiddenModels":{"picker":["fake/m2"]}});
    if legacy {
        save(
            "providers.json",
            json!({"providers":providers,"groups":groups}),
        );
        save("settings.json", prefs);
    } else {
        let p = &providers[0];
        save(
            "providers.json",
            json!({"version":1,"providers":[{"id":p["id"],"name":p["name"],"enabled":true,
            "models":p["models"],"endpoints":{"chat":p["chat"]},"keys":[{"id":"test","enabled":true,"secret":p["key"]}]}]}),
        );
        save("groups.json", json!({"version":1,"groups":groups}));
        save(
            "gateway.json",
            json!({"version":1,"revision":1,"settings":{"port":0,"lan":false,
            "allowIPs":[],"corsOrigins":[],"proxy":"","preferences":prefs}}),
        );
    }
}
