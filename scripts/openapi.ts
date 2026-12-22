// The Rust snapshot test compares the source with openapi.json. This checks
// the next link without overwriting files during CI or depending on Git.
import openapiTS, { astToString } from "openapi-typescript";

const schema = Bun.file(new URL("../docs/contracts/openapi.json", import.meta.url));
const output = Bun.file(new URL("../web/src/api/openapi.ts", import.meta.url));
const types = astToString(await openapiTS(await schema.text()));

if (Bun.argv.includes("--check")) {
  if (!(await output.exists()) || (await output.text()) !== types) {
    console.error("web/src/api/openapi.ts is stale. Run bun run contracts:generate");
    process.exit(1);
  }
} else {
  await Bun.write(output, types);
}
