import { expect, test } from "bun:test";
import { checkSources } from "../../scripts/guard.ts";

const core = "crates/moepie-core/src";
const protocol = "crates/moepie-protocol/src";
const check = (path: string, code: string) => checkSources(new Map([[path, code]]));

test.each([
  [`${core}/catalog/vendor.rs`, 'host == "api.openai.com"'],
  [`${protocol}/quirks/vendor.rs`, 'h.ends_with(".services.ai.azure.com")'],
  [`${core}/outage.rs`, 'matches!(h, "api.kimi.ai" | "api.moonshot.cn")'],
  [`${core}/catalog/fetch.rs`, 'host == "aihubmix.com"'],
  [`${core}/catalog/fetch.rs`, 'url == "https://aihubmix.com/api/v1/other"'],
  [`${core}/routes.rs`, 'url == "https://aihubmix.com/api/v1/models"'],
  [`${core}/routes.rs`, 'host.ends_with(".provider.tools")'],
  [`${core}/routes.rs`, 'h == r#"BEDROCK-MANTLE.eu.api.aws"#'],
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
])("%s accepts %s", (path, code) => {
  expect(check(path, code)).toEqual([]);
});
