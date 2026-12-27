// Private stdio contract. See docs/subsystems/plugin-host-coverage.md.
type Json = null | boolean | number | string | Json[] | Config;
export type Config = { [key: string]: Json };
export type ProviderOptions = Record<string, Record<string, boolean>>;

// Positive uint32, local to this pipe pair. Abort and expire target existing IDs.
type Call = { v: "1"; id: number };

export type Plugin = { spec: string; target: string; options?: Config | null };
export type Phase = "import" | "config";
export type Outcome = { spec: string; provides: string[]; ok: boolean; reason: string | null };
export type Init = {
  plugins: Plugin[];
  directory: string;
  config: Config;
  prefer: Record<string, string>;
  providerOptions: ProviderOptions;
  serial: boolean;
  heavyMb: number;
};

export type ToHost = Call & (
  | { method: "init"; params: Init }
  | { method: "expire"; index: number; phase: Phase }
  | { method: "ping" }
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
      | { type: "initialized"; plugins: Outcome[] }
      | { type: "progress"; index: number; phase: Phase; done: boolean }
      | { type: "pong" }
      | { type: "optionsSet" }
      | { type: "stopped" }
      | { type: "error"; code: ErrorCode; reason: string | null }
    ))
  | { v: "1"; type: "renewing" | "heavy"; count: number }
  | { v: "1"; type: "load"; provider: string; account?: string | null; loads: Record<string, number> };
