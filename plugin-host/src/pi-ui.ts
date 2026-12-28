import { AsyncLocalStorage } from "node:async_hooks";
import { Refusal } from "./accounts.ts";
import { object, text, type ObjectMap } from "./projection.ts";

export type Interaction = { signal: AbortSignal; prompt(q: ObjectMap): Promise<string>; notify(e: ObjectMap): void };
export const asking = new AsyncLocalStorage<Interaction>();
const plain = new Proxy({}, { get: (_, key) => key === "then" ? undefined : (...a: unknown[]) => a.findLast(x => typeof x === "string") ?? "" });

// Rendering a closed-over list only reveals labels, not IDs, key bindings or
// submit semantics. Never intercept global iterators or synthesize keystrokes.
function controls(root: unknown) {
  const nodes = [object(root)], seen = new Set<ObjectMap>();
  const labels: string[] = [];
  while (nodes.length && seen.size < 256) {
    const c = nodes.pop()!;
    if (seen.has(c)) continue;
    seen.add(c);
    const label = text(c.text).replace(/\x1b\[[0-9;]*m/g, "").trim();
    if (label) labels.push(label);
    const items = c.filteredItems ?? c.items;
    const message = text(c.message, labels.join("\n"));
    if (Array.isArray(items) && items.length && typeof c.onSelect === "function") {
      return { message, component: c, items: items.map(object) };
    }
    if (typeof c.onSubmit === "function") return { message, component: c };
    if (Array.isArray(c.children)) nodes.push(...c.children.slice(0, 256).reverse().map(object));
  }
}

async function custom(factory: (...args: unknown[]) => unknown) {
  const run = asking.getStore();
  if (!run) return;
  const { signal } = run;
  signal.throwIfAborted();
  let finished = false;
  const done = Promise.withResolvers<unknown>();
  const finish = (value?: unknown) => { finished = true; done.resolve(value); };
  const abort = () => finish();
  signal.addEventListener("abort", abort, { once: true });
  let root: ObjectMap | undefined;
  try {
    root = object(await factory({ terminal: { columns: 100, rows: 40 }, requestRender() {} }, plain, plain, finish));
    while (!finished) {
      await Bun.sleep(0);
      if (finished) break;
      const control = controls(root);
      if (!control) {
        if (typeof root.handleInput === "function") throw new Refusal("unsupported");
        await done.promise;
        break;
      }
      const { component, items, message } = control;
      const input = items ? { type: "select", message, options: items } : { type: "text", message };
      const value = await run.prompt(input);
      signal.throwIfAborted();
      if (finished) break;
      if (items && typeof component.onSelect === "function") {
        const chosen = items.find(x => String(x.id ?? x.value) === value);
        if (!chosen) throw new Refusal("invalid_request");
        component.onSelect(chosen);
      } else if (typeof component.onSubmit === "function") {
        if (typeof component.setValue === "function") component.setValue(value);
        component.onSubmit(value);
      }
    }
    signal.throwIfAborted();
    return await done.promise;
  } finally {
    signal.removeEventListener("abort", abort);
    if (typeof root?.dispose === "function") root.dispose();
  }
}

export function ui(base: ObjectMap) {
  const input = (message: string, placeholder = "") => asking.getStore()?.prompt({ type: "text", message, placeholder });
  return { ...base, theme: plain, custom, input, editor: input,
    select: (message: string, options: string[]) => asking.getStore()?.prompt({ type: "select", message, options }),
    confirm: async (title: string, message: string) => (await asking.getStore()?.prompt({ type: "select",
      message: [title, message].filter(Boolean).join("\n"), options: [{ id: "yes", label: "Yes" }, { id: "no", label: "No" }] })) === "yes",
    notify: () => {},
  };
}
