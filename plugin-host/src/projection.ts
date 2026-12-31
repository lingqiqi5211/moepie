// A plugin can attach arbitrary values (including credentials and functions)
// to its objects. Project only the public fields at the stdio boundary.
export type ObjectMap = Record<string, unknown>;
export const object = (x: unknown): ObjectMap => x && typeof x === "object" && !Array.isArray(x) ? x as ObjectMap : {};
export const text = (x: unknown, fallback = "") => typeof x === "string" ? x : fallback;
export const number = (x: unknown) => typeof x === "number" && Number.isFinite(x) ? x : 0;
export const positive = (x: unknown) => Math.max(0, number(x));
export const strings = (x: unknown) => Array.isArray(x) ? x.filter((id): id is string => typeof id === "string") : [];
const shown = (x: unknown, length: number) => text(x).trim().slice(0, length);

function languages(value: unknown, limit: number) {
  const result: Record<string, string> = Object.create(null);
  for (const [key, item] of Object.entries(object(value))) {
    const lang = key.trim(), label = shown(item, limit);
    if (!lang || lang.length > 16 || !label) continue;
    result[lang] = label;
    if (Object.keys(result).length === 16) break;
  }
  return result;
}

export function switches(value: unknown) {
  const seen = new Set<string>();
  const result = [];
  for (const item of Array.isArray(value) ? value : []) {
    const o = object(item);
    const key = text(o.key), label = shown(o.label, 60);
    if (!/^[a-z0-9_-]{1,40}$/.test(key) || !label || seen.has(key)) continue;
    seen.add(key);
    result.push({ key, label, description: shown(o.description, 300), confirm: shown(o.confirm, 300),
      labels: languages(o.labels, 60), descriptions: languages(o.descriptions, 300), confirms: languages(o.confirms, 300),
      default: o.default === true, filtersModels: o.filtersModels === true });
    if (result.length === 16) break;
  }
  return result;
}

export function methods(value: unknown) {
  if (!Array.isArray(value)) return [];
  return value.map(item => {
    const m = object(item), api = m.type === "api";
    return { type: text(m.type), label: text(m.label), keyless: api && m.keyless === true && typeof m.authorize === "function",
      placeholder: api ? shown(m.placeholder, 200) : "" };
  });
}

function when(value: unknown) {
  if (value === "" || (typeof value !== "string" && typeof value !== "number")) return "";
  const date = new Date(typeof value === "number" && value < 1e11 ? value * 1000 : value);
  return Number.isFinite(date.getTime()) ? date.toISOString() : "";
}

export function reading(value: unknown) {
  const u = object(value), resets = object(u.resets);
  return {
    plan: text(u.plan), user: text(u.user), until: when(u.until), balance: text(u.balance),
    renew: u.renew === "auto" || u.renew === "off" ? u.renew : "",
    signIn: ["expired", "kept", "renewed"].includes(text(u.signIn)) ? text(u.signIn) : "",
    failed: !!text(u.error),
    resets: u.resets && typeof u.resets === "object" ? {
      count: number(resets.count), until: when(resets.until), byWindow: !!resets.byWindow,
      fiveHour: number(resets.fiveHour), weekly: number(resets.weekly), team: !!resets.team,
      each: (Array.isArray(resets.each) ? resets.each : []).filter(r => r && typeof r === "object").map(r => ({
        until: when(r.until), window: r.window === "fiveHour" || r.window === "weekly" ? text(r.window) : "",
      })),
    } : null,
    windows: (Array.isArray(u.windows) ? u.windows : []).map(item => {
      const w = object(item);
      return { name: text(w.name), used: w.used == null ? null : positive(w.used), display: text(w.display),
        amount: positive(w.amount), limit: positive(w.limit), unit: text(w.unit), span: positive(w.span),
        model: text(w.model), family: text(w.family), pool: text(w.pool), credits: w.credits === true,
        models: strings(w.models), notModels: strings(w.notModels), aside: !!w.aside,
        resetsAt: when(w.resetsAt), resetSecs: Math.round(positive(w.resetSecs)),
        runsOutAt: when(w.runsOutAt), runsOut: positive(w.runsOut),
        balance: Number.isFinite(w.balance) ? positive(w.balance) : null };
    }),
  };
}

export function reward(value: unknown) {
  const r = object(value);
  const valid = ["claimed", "done", "ineligible", "inactive", "captcha", "failed"].includes(text(r.outcome));
  const until = typeof r.until === "string" ? Date.parse(r.until) : number(r.until);
  const date = new Date(until);
  return { outcome: valid ? text(r.outcome) : "failed", credit: valid ? positive(r.credit) : 0,
    streak: valid ? Math.round(positive(r.streak)) : 0, until: valid && date.getTime() > 0 ? date.toISOString() : "" };
}
