import { Refusal } from "./accounts.ts";
import type { OAuth } from "./pi-provider.ts";
import { asking } from "./pi-ui.ts";
import { object, text, type ObjectMap } from "./projection.ts";
import type { Form, Question } from "./wire.ts";

export const loginWait = 10 * 60_000;
// Issued by the backend for one session, never taken from a submitted field.
// Keep spent handles only until their original deadline, even after cancel.
export class Issued {
  private readonly spent = new Map<string, number>();
  begin(handle: string) {
    const parts = /^pi-(\d+)-(\d+)-[a-f0-9]{32}$/.exec(handle);
    const now = Date.now(), start = Number(parts?.[2]), end = start + loginWait;
    if (!parts || Number(parts[1]) !== process.pid || !Number.isSafeInteger(start) || start > now || end <= now) {
      throw new Refusal("invalid_state");
    }
    for (const [id, deadline] of this.spent) if (deadline <= now) this.spent.delete(id);
    if (this.spent.has(handle) || this.spent.size >= 4096) throw new Refusal("invalid_state");
    this.spent.set(handle, end);
    return end;
  }
}

function question(q: ObjectMap, key: string): Question {
  const options = q.type === "select" && Array.isArray(q.options) ? q.options.map(x => {
    const o = object(x), value = typeof x === "string" ? x : String(o.id ?? o.value ?? o.label ?? "");
    return { value, label: text(o.label, value), hint: text(o.hint ?? o.description) };
  }) : [];
  return { key, type: options.length ? "select" : "text", options, message: text(q.message), placeholder: text(q.placeholder) };
}
const keyOf = (f: Form) => JSON.stringify([f.provider, f.account, f.binding, f.index, f.proxy, f.global]);

export class PiLogin {
  private readonly key: string;
  private readonly controller = new AbortController();
  private readonly inputs = new Map<string,string>();
  private readonly result: Promise<ObjectMap | undefined>;
  private wake = Promise.withResolvers<void>();
  private asked?: { field: Question; answer: PromiseWithResolvers<string> };
  private page?: { url: string; instructions: string };
  private failure?: Refusal;
  private done = false;
  private ready = false;
  private busy = false;
  private sent = false;

  constructor(form: Form, oauth: OAuth) {
    this.key = keyOf(form);
    const interaction = { signal: this.controller.signal, prompt: (q: ObjectMap) => this.prompt(q), notify: (e: ObjectMap) => {
      if (e.type === "auth_url" && e.url) this.page ??= { url: text(e.url), instructions: text(e.instructions) };
      if (e.type === "device_code") this.page ??= { url: text(e.verificationUriComplete ?? e.verificationUri ?? e.verificationUrl),
        instructions: `Enter the code ${text(e.userCode)}` };
      if (this.page) this.wake.resolve();
    } };
    this.result = Promise.resolve().then(() => asking.run(interaction, () => oauth.login(interaction))).catch(error => {
      this.failure = new Refusal(error instanceof Refusal && error.code === "unsupported" ? "unsupported" : "refused");
      return undefined;
    }).finally(() => { this.done = true; this.wake.resolve(); });
  }
  cancel() {
    this.controller.abort();
    this.asked?.answer.reject(new Refusal("cancelled"));
    this.asked = undefined;
    this.wake.resolve();
  }
  matches(form: Form) { return !this.sent && !this.busy && keyOf(form) === this.key; }
  private async prompt(q: ObjectMap) {
    this.controller.signal.throwIfAborted();
    if (this.asked) throw new Refusal("unsupported");
    const field = question(q, `pi${this.inputs.size}`), answer = Promise.withResolvers<string>();
    this.asked = { field, answer };
    this.wake.resolve();
    return answer.promise;
  }
  private respond(value: string) {
    const current = this.asked;
    if (!current) throw new Refusal("invalid_state");
    const { field, answer } = current;
    if (field.options.length && !field.options.some(x => x.value === value)) throw new Refusal("invalid_request");
    this.asked = undefined;
    this.inputs.set(field.key, value);
    this.wake = Promise.withResolvers<void>();
    answer.resolve(value);
  }
  async step(form: Form, authorize: boolean) {
    this.busy = true;
    try {
      const { inputs } = form;
      const key = this.ready && !this.page ? this.asked?.field.key : undefined;
      if ([...this.inputs].some(([k, v]) => inputs[k] !== v) || Object.keys(inputs).length !== this.inputs.size + Number(!!key) ||
          (key && !Object.hasOwn(inputs, key)) || (this.ready && !key && !authorize)) throw new Refusal("invalid_state");
      if (key) this.respond(inputs[key]!);
      await this.wake.promise;
      this.controller.signal.throwIfAborted();
      if (this.failure) throw this.failure;
      this.ready = true;
      if (!authorize) return { question: this.page ? null : this.asked?.field ?? null };
      if (this.asked && !this.page) throw new Refusal("unsupported");
      this.sent = true;
      return { challenge: await this.challenge() };
    } finally { this.busy = false; }
  }
  private async challenge() {
    if (this.page && !this.done && !this.asked) {
      this.wake = Promise.withResolvers<void>();
      await Promise.race([this.wake.promise, Bun.sleep(300)]);
    }
    this.controller.signal.throwIfAborted();
    if (this.failure) throw this.failure;
    const page = this.page ?? { url: "", instructions: "" };
    const dest = URL.parse(URL.parse(page.url)?.searchParams.get("redirect_uri") ?? "");
    const loopback = dest && ["localhost", "127.0.0.1", "[::1]"].includes(dest.hostname);
    const paste = !!page.url && !loopback && !!this.asked && !this.done;
    return { ...page, method: paste ? "code" : "auto", callback: async (value?: string) => {
      if (paste && value) this.respond(value);
      const result = await this.result;
      this.controller.signal.throwIfAborted();
      if (!result) throw this.failure ?? new Refusal("refused");
      return { ...result, type: "success" };
    } };
  }
}
