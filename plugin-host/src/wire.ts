// Private stdio contract. See docs/subsystems/plugin-host-coverage.md.
type Json = null | boolean | number | string | Json[] | Config;
export type Config = { [key: string]: Json };
export type ProviderOptions = Record<string, Record<string, boolean>>;

// Positive uint32, local to this pipe pair. Only abort reuses a call's ID.
type Call = { v: "1"; id: number };

export type Init = {
  spec: string;
  target: string;
  directory: string;
  options?: Config | null;
  providerOptions: ProviderOptions;
};

export type ToHost = Call & (
  | { method: "init"; params: Init }
  | { method: "configure"; config: Config }
  | { method: "setProviderOptions"; options: ProviderOptions }
  | { method: "abort" }
  | { method: "shutdown" }
);

export type ErrorCode =
  | "invalid_state"
  | "load_failed"
  | "config_failed"
  | "cancelled"
  | "internal";

export type FromHost =
  | (Call & (
      | { type: "initialized"; provides: string[]; hasConfig: boolean }
      | { type: "configured"; config: Config }
      | { type: "optionsSet" }
      | { type: "stopped" }
      | { type: "error"; code: ErrorCode }
    ))
  | { v: "1"; type: "load"; provider: string; account?: string | null; loads: Record<string, number> };
