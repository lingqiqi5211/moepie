import { Accounts } from "./accounts.ts";
import { authReserved, authResult, closeAuth, disconnectAuth } from "./auth-commit.ts";
import { Calls } from "./calls.ts";
import { Renewals, watchMemory } from "./lifetime.ts";
import { Loader } from "./loader.ts";
import { confidential, drainLogs, protectPipes, readFrames, send } from "./pipes.ts";
import { childEnvironment, routedFetch } from "./route.ts";
import type { ToHost } from "./wire.ts";

protectPipes(childEnvironment);
globalThis.fetch = routedFetch(globalThis.fetch);
let loader: Loader | undefined;
let ready = false;
let closing = false;
let latest = 0;
let calls: Calls | undefined;

export const renewals = new Renewals((count) => send({ v: "1", type: "renewing", count }));

async function stop(id?: number) {
  if (closing) return;
  closing = true;
  calls?.close();
  await Promise.all([closeAuth(), renewals.close()]);
  await drainLogs();
  if (id) await send({ v: "1", type: "stopped", id });
  process.exit(0);
}

async function dispatch(frame: ToHost) {
  const { id, v } = frame;
  if (frame.method === "authReserved") return authReserved(frame);
  if (frame.method === "authResult") return authResult(frame);
  if (closing) return;
  if (frame.method === "expire") {
    if (loader?.id === id && !ready) loader.expire(frame.index, frame.phase);
    return;
  }
  if (frame.method === "credit" || frame.method === "upload" || frame.method === "abort") {
    if (loader?.id === id && !ready && frame.method === "abort") await stop();
    else calls?.control(frame);
    return;
  }
  if (id <= latest) process.exit(1);
  latest = id;
  if (frame.method === "shutdown") return stop(id);
  if (frame.method === "init" && !loader) {
    loader = new Loader(id, frame.params);
    watchMemory(frame.params.heavyMb);
    const plugins = await loader.start();
    if (closing) return;
    const context = loader.context;
    context.accounts = new Accounts(renewals, key => {
      context.loaders.delete(key);
      context.infos.delete(key);
    });
    calls = new Calls(loader.context);
    ready = true;
    return send({ v, id, type: "initialized", plugins });
  }
  if (frame.method === "retireLogins") {
    calls?.logins.close();
    loader?.context.accounts?.retire();
    return;
  }
  if (calls && frame.method !== "ping" && frame.method !== "setProviderOptions" && frame.method !== "init") {
    return confidential(() => calls!.start(frame));
  }
  if (frame.method === "ping" && loader) return send({ v, id, type: "pong" });
  if (frame.method === "setProviderOptions" && ready && loader) {
    loader.context.switches = frame.options;
    loader.context.infos.clear();
    loader.context.loaders.clear();
    return send({ v, id, type: "optionsSet" });
  }
  return send({ v, id, type: "error", code: "invalid_state", reason: null });
}

const fail = () => process.exit(1);
void readFrames((frame) => { void dispatch(frame).catch(fail); }).then(() => {
  disconnectAuth();
  return stop();
}, fail);
