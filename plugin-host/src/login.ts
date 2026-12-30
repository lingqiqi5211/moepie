import { Refusal, signingIn } from "./accounts.ts";
import { publicOnly } from "./auth.ts";
import type { Context, Hooks } from "./context.ts";
import { matchesConfig } from "./login-revision.ts";
import { Issued, PiLogin } from "./pi-login.ts";
import { piLogin, type OAuth } from "./pi-provider.ts";
import { object, text } from "./projection.ts";
import { through } from "./route.ts";
import { credential, observe, prepareLogin, saveLogin, signOut } from "./settle.ts";
import type { Form, LoginReply, LoginRequest, Question, Target, WriteGuard } from "./wire.ts";

type Auth = NonNullable<Hooks["auth"]>;
type Method = NonNullable<Auth["methods"]>[number];
type Reply = Extract<LoginRequest, { method: "callback" }>["reply"];
type Attempt = {
  start: ReturnType<typeof observe>; auth: Auth; expires: number; timer: ReturnType<typeof setTimeout>;
  pi?: PiLogin; route: Pick<Target, "proxy" | "global">;
  finish?: (reply: Reply) => unknown; plan?: ReturnType<typeof prepareLogin>; saving?: boolean;
};

async function prompt(m: Method, inputs: Form["inputs"]): Promise<Question | null> {
  const next = m.ask ? await m.ask(inputs) : m.prompts?.find(p => {
    if (Object.hasOwn(inputs, text(p.key))) return false;
    if (p.when) {
      const { key, op, value } = object(p.when);
      if (!Object.hasOwn(inputs, text(key)) || (inputs[text(key)] === value) !== (op === "eq")) return false;
    }
    return typeof p.condition !== "function" || p.condition(inputs);
  });
  if (!next) return null;
  const p = object(next);
  if ((p.type !== "text" && p.type !== "select" && p.type !== "password") || !text(p.key)) throw new Refusal("invalid_request");
  const options = p.type === "select" && Array.isArray(p.options) ? p.options.map(o => ({
    label: text(o.label), value: text(o.value), hint: text(o.hint),
  })) : [];
  return { type: p.type, key: text(p.key), message: text(p.message), placeholder: text(p.placeholder), options };
}

function single(url: URL, field: string) {
  const values = url.searchParams.getAll(field);
  return values.length === 1 ? values[0] : undefined;
}

function challenge(value: unknown) {
  const a = object(value), callback = a.callback;
  if (typeof callback !== "function" || (a.method !== "auto" && a.method !== "code")) throw new Refusal("refused");
  const method = a.method, url = text(a.url);
  const page = url ? new URL(url) : undefined;
  if (page && (!/^https?:$/.test(page.protocol) || page.username || page.password || page.hash ||
    [...page.searchParams.keys()].some(k => /^(?:access_token|refresh_token|id_token|client_secret|password|api_key|code)$/i.test(k)))) {
    throw new Refusal("refused");
  }
  const state = page && single(page, "state"), redirect = page && single(page, "redirect_uri");
  const dest = redirect ? new URL(redirect) : undefined;
  const paste = method === "code" && !!state && !!dest && /^https?:$/.test(dest.protocol) &&
    !dest.hash && !dest.username && !dest.password && !dest.search;
  const finish = (reply: Reply) => {
    if (reply === "auto") {
      if (method !== "auto") throw new Refusal("invalid_request");
      return callback.call(a);
    }
    if (method === "code" && "code" in reply) return callback.call(a, reply.code);
    if (paste && dest && "callbackUrl" in reply) {
      const actual = URL.parse(reply.callbackUrl);
      if (actual && !actual.username && !actual.password && !actual.hash && !actual.searchParams.has("error") &&
          actual.origin === dest.origin && actual.pathname === dest.pathname && single(actual, "state") === state && single(actual, "code")) {
        return callback.call(a, single(actual, "code"));
      }
    }
    throw new Refusal("invalid_request");
  };
  return { finish, facts: { method, url, opened: a.opened === true, paste, instructions: text(a.instructions).slice(0, 2048) } as const };
}

export class Logins {
  private readonly attempts = new Map<string, Attempt>();
  private readonly issued = new Issued();
  private retired = false;
  constructor(private readonly context: Context) {}

  private drop(handle: string) {
    const attempt = this.attempts.get(handle);
    if (attempt) {
      clearTimeout(attempt.timer);
      attempt.pi?.cancel();
      delete attempt.pi;
      delete attempt.finish;
      delete attempt.plan;
      this.attempts.delete(handle);
    }
  }

  close() {
    this.retired = true;
    for (const handle of this.attempts.keys()) this.drop(handle);
  }

  private current(handle: string, signal: AbortSignal) {
    signal.throwIfAborted();
    const a = this.attempts.get(handle);
    if (!a || Date.now() >= a.expires) throw new Refusal("invalid_state");
    return a;
  }

  private write(signal: AbortSignal, guard: WriteGuard | undefined, live: () => boolean, claim: () => void = () => {}) {
    const active = () => !signal.aborted && !this.retired && live() && (!guard || Date.now() < guard.before);
    return {
      check: () => { if (!active()) throw new Refusal("invalid_state"); },
      allowed: () => {
        if (!active() || (guard && !matchesConfig(guard)) || !active()) return false;
        // Claim in the synchronous section. A later cancel may not report that
        // an attempt was discarded after its write has already started.
        claim();
        return true;
      },
    };
  }

  async run(request: LoginRequest, signal: AbortSignal): Promise<LoginReply> {
    const accounts = this.context.accounts;
    if (!accounts || this.retired || publicOnly) throw new Refusal("invalid_state");
    signal.throwIfAborted();
    if (request.method === "signOut") {
      const owner = this.context.owners.get(request.params.provider);
      if (!owner) throw new Refusal("unsupported");
      await signOut(accounts, request.params, this.write(signal, request.guard, () => true), owner.spec);
      return { type: "ack" };
    }
    if ("handle" in request) {
      const { handle } = request;
      const a = this.current(handle, signal);
      if (request.method === "cancelLogin") {
        this.drop(handle);
        return { type: "ack" };
      }
      if (request.method === "commitLogin") {
        const plan = a.plan;
        if (!plan || a.saving) throw new Refusal("invalid_state");
        a.saving = true;
        const write = this.write(signal, request.guard, () => this.attempts.get(handle) === a && Date.now() < a.expires,
          () => this.drop(handle));
        try { return { type: "saved", account: await saveLogin(accounts, plan, write) }; }
        finally { this.drop(handle); }
      }
      const finish = a.finish;
      if (!finish || request.method !== "callback") throw new Refusal("invalid_state");
      delete a.finish;
      const cancel = () => this.drop(handle);
      signal.addEventListener("abort", cancel, { once: true });
      try {
        const result = await through(a.route.proxy, () => signingIn(a.start.key, () => finish(request.reply)), a.route.global);
        this.current(handle, signal);
        return this.prepare(handle, a, credential(a.start.provider, result));
      } catch (error) { this.drop(handle); throw error; }
      finally { signal.removeEventListener("abort", cancel); }
    }
    const { params } = request;
    const { provider, index, inputs, proxy, global } = params;
    const owner = this.context.owners.get(provider);
    const auth = owner?.hooks.auth;
    const m = auth?.methods?.[index];
    if (!owner || !auth || !m) throw new Refusal("unsupported");
    const pi = m.type === "oauth" && auth[piLogin]?.();
    if (pi && (request.method === "prompt" || request.method === "authorize")) {
      return this.dynamic(params, { auth, oauth: pi, spec: owner.spec }, signal, request.method === "authorize");
    }
    if (params.attempt && this.attempts.has(params.attempt)) throw new Refusal("invalid_state");
    const run = <T>(fn: () => T) => through(proxy, () => signingIn(start.key, fn), global);
    const start = observe(accounts, auth, params, owner.spec);
    if (request.method === "prompt") return { type: "prompt", question: await run(() => prompt(m, inputs)) };
    if (request.method === "validate") {
      const p = m.prompts?.find(x => x.key === request.field);
      const reason = await run(() => typeof p?.validate === "function" ? p.validate(request.value) : null);
      return { type: "validated", valid: reason == null };
    }
    if (this.attempts.size >= 192) throw new Refusal("refused");
    const handle = crypto.randomUUID(), lifetime = 15 * 60_000;
    const a: Attempt = { start, auth, route: { proxy, global }, expires: Date.now() + lifetime,
      timer: setTimeout(() => this.drop(handle), lifetime) };
    this.attempts.set(handle, a);
    const cancel = () => this.drop(handle);
    signal.addEventListener("abort", cancel, { once: true });
    try {
      if (request.method === "apiKey") {
        if (m.type !== "api") throw new Refusal("unsupported");
        const result = m.authorize ? await run(() => m.authorize!(inputs)) : { type: "success" };
        this.current(handle, signal);
        return this.prepare(handle, a, credential(provider, result, inputs, request.key));
      }
      if (m.type !== "oauth" || !m.authorize) throw new Refusal("unsupported");
      const result = await run(() => m.authorize!(m.prompts?.length ? inputs : undefined));
      this.current(handle, signal);
      const { finish, facts } = challenge(result);
      a.finish = finish;
      return { type: "challenge", handle, expires: a.expires, ...facts };
    } catch (error) { this.drop(handle); throw error; }
    finally { signal.removeEventListener("abort", cancel); }
  }

  private async dynamic(form: Form, source: { auth: Auth; oauth: OAuth; spec: string }, signal: AbortSignal, authorize: boolean): Promise<LoginReply> {
    const handle = form.attempt;
    if (!handle) throw new Refusal("invalid_state");
    let a = this.attempts.get(handle);
    if (!a) {
      if (this.attempts.size >= 192 || Object.keys(form.inputs).length) throw new Refusal("invalid_state");
      const expires = this.issued.begin(handle);
      const start = observe(this.context.accounts!, source.auth, form, source.spec);
      const pi = through(form.proxy, () => signingIn(start.key, () => new PiLogin(form, source.oauth)), form.global);
      a = { pi, start, expires, auth: source.auth, route: { proxy: form.proxy, global: form.global },
        timer: setTimeout(() => this.drop(handle), Math.max(0, expires - Date.now())) };
      this.attempts.set(handle, a);
    }
    if (!a.pi?.matches(form) || a.auth !== source.auth) throw new Refusal("invalid_state");
    this.current(handle, signal);
    const cancel = () => this.drop(handle);
    signal.addEventListener("abort", cancel, { once: true });
    try {
      const next = await a.pi.step(form, authorize);
      this.current(handle, signal);
      if (next.question !== undefined) return { type: "prompt", question: next.question };
      const { finish, facts } = challenge(next.challenge);
      a.finish = finish;
      return { type: "challenge", handle, expires: a.expires, ...facts };
    } catch (error) { this.drop(handle); throw error; }
    finally { signal.removeEventListener("abort", cancel); }
  }

  private prepare(handle: string, a: Attempt, body: Record<string, unknown>): LoginReply {
    const plan = prepareLogin(a.auth, a.start, body);
    const pending = crypto.randomUUID();
    this.drop(handle);
    this.attempts.set(pending, { ...a, plan, timer: setTimeout(() => this.drop(pending), Math.max(0, a.expires - Date.now())) });
    return { type: "prepared", handle: pending, account: plan.id };
  }
}
