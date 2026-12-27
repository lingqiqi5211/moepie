import { expect, test } from "bun:test";
import { checkSources } from "../../scripts/guard.ts";

const core = "crates/moepie-core/src";
const protocol = "crates/moepie-protocol/src";
const check = (path: string, code: string) => checkSources(new Map([[path, code]]));

test.each([
  [`${core}/accounts/codex.rs`, 'const CLAIMS: &str = "https://api.openai.com/auth";'],
  ["crates/moepie-server/src/signin/codex.rs", 'const ISSUER: &str = "https://auth.openai.com";'],
  [`${core}/catalog/vendor.rs`, 'host == "api.openai.com"'],
  [`${protocol}/quirks/vendor.rs`, 'h.ends_with(".services.ai.azure.com")'],
  [`${core}/outage.rs`, 'matches!(h, "api.kimi.ai" | "api.moonshot.cn")'],
  [`${core}/catalog/fetch.rs`, 'host == "aihubmix.com"'],
  [`${core}/catalog/fetch.rs`, 'url == "https://aihubmix.com/api/v1/other"'],
  [`${core}/routes.rs`, 'url == "https://aihubmix.com/api/v1/models"'],
  [`${core}/routes.rs`, 'host.ends_with(".provider.tools")'],
  [`${core}/routes.rs`, 'h == r#"BEDROCK-MANTLE.eu.api.aws"#'],
  [`${core}/routes.rs`, 'if host\n    .ends_with(".provider.tools")\n{'],
  [`${core}/routes.rs`, 'match host {\n    "api.provider.tools" => true,\n    _ => false,\n}'],
  [`${core}/routes.rs`, 'match url.host_str() {\n    Some("a.provider.tools" | "b.provider.tools") => true,\n    _ => false,\n}'],
  [`${core}/routes.rs`, 'matches!(\n    host,\n    "a.provider.tools" | "b.provider.tools"\n)'],
  [`${core}/routes.rs`, 'url == "wss://api.openai.com/v1/realtime"'],
  [`${core}/routes.rs`, 'const UPSTREAM: &str = "api.openai.com/v1";'],
  [`${core}/routes.rs`, 'match addr { "api.openai.com:443" => true, _ => false }'],
  [`${core}/routes.rs`, 'let s = "//"; host == "api.openai.com"'],
  ["web/src/endpoint.ts", "host === 'openrouter.ai'"],
  ["plugin-host/src/index.ts", "host.endsWith(`.new-vendor.io`)"],
])("%s rejects a vendor literal in %s", (path, code) => {
  expect(check(path, code)).toEqual([expect.stringContaining("R-PROTO-07")]);
});

test.each([
  [`${protocol}/vendor.rs`, 'host == "api.openai.com"'],
  ["configs/providers.json", '{"api":"https://api.openai.com"}'],
  [`${core}/catalog/fetch.rs`, '"https://aihubmix.com/api/v1/models",'],
  [`${core}/routes.rs`, '// host == "api.openai.com"'],
  [`${core}/routes.rs`, 'model.starts_with("anthropic.claude")'],
  [`${core}/routes.rs`, 'kind == "response.completed"'],
  [`${core}/routes.rs`, 'host.eq_ignore_ascii_case("wsl.localhost")'],
  [`${core}/migrate/host.rs`, 'include_str!("host.sh")'],
  [`${core}/migrate/host.rs`, 'let host = include_str!("host.sh");'],
  [`${core}/routes.rs`, 'if h.is_empty() && kind == "response.completed" {'],
  [`${core}/routes.rs`, 'let h = header(headers, "x.custom");'],
  [`${core}/routes.rs`, 'match host { Some(_) => "settings.host", None => "settings.none" }'],
  [`${core}/routes.rs`, 'match host { _ => () }\nmatch kind { "response.completed" => 1, _ => 0 }'],
  [`${core}/routes.rs`, 'let n = 30; // see "https://api.openai.com/docs"'],
  [`${core}/routes.rs`, '/* host == "api.openai.com" */'],
  ["crates/moepie-desktop/src/tray.rs", 'let bundle = "Moepie.app";'],
  ["web/src/settings.ts", 'const url = t("settings.url");'],
  ["web/src/Form.tsx", '<input placeholder="https://api.example.com/v1" />'],
])("%s accepts %s", (path, code) => {
  expect(check(path, code)).toEqual([]);
});
