// Private stdio contract. See docs/subsystems/plugin-host-coverage.md.
type Json = null | boolean | number | string | Json[] | Config;
export type Config = { [key: string]: Json };
export type ProviderOptions = Record<string, Record<string, boolean>>;
export type SignIn = "expired" | "kept" | "renewed";
export type AuthVersion = { modified: string; size: number; created?: string; inode?: string };
export type SignInProof = { binding: string; seat: string; order: number; version: AuthVersion };

// Positive uint32, local to this pipe pair. Abort and expire target existing IDs.
type Call = { v: "1"; id: number };

export type AuthKind = "login" | "logout" | "set" | "late" | "renew" | "check";
export type AuthChange = {
  key: string; body?: string; expected: Record<string, string | null>;
  markers: Record<string, string>; reconnect: boolean; observed?: AuthVersion;
};
export const authStatuses = ["ok", "busy", "changed", "cancelled", "legacy", "unsupported", "failed", "unknown"] as const;
export type AuthResultVersion = { modified: string; size: number; created?: string | null; inode?: string | null };
export type AuthReserved = Call & { method: "authReserved"; ticket: number; granted: boolean };
export type AuthResult = Call & {
  method: "authResult"; serial: number; status: typeof authStatuses[number];
  previous?: AuthResultVersion; version?: AuthResultVersion;
};

export type Plugin = { spec: string; target: string; options?: Config | null };
export type Phase = "import" | "config";
export type PiIncompatibility = "pi-zcode@0.1.4" | "@rahularya01/pi-cursor@1.4.39";
export type Outcome = { spec: string; provides: string[]; ok: boolean; reason: string | null; piIncompatibility?: PiIncompatibility };
export type Init = {
  plugins: Plugin[];
  directory: string;
  config: Config;
  prefer: Record<string, string>;
  providerOptions: ProviderOptions;
  serial: boolean;
  heavyMb: number;
};

export type ProxyPolicy = {
  http: string; https: string; bypass: string[]; system?: boolean;
  httpSocks?: boolean; httpsSocks?: boolean;
};
export type Slots = Record<string, Record<string, string>>;
export type ListingRoutes = { proxies?: Slots; bindings?: Slots; global?: ProxyPolicy; inventory?: boolean };
export type Target = { provider: string; account: string; binding: string; proxy: string; global?: ProxyPolicy };
export type CheckinBinding = { kind: "hook"; tag: string } | { kind: "legacy"; tag: string; runnable: boolean };
type Rotation = { rotatedBinding?: string };
export type LegacyReward = Rotation & {
  outcome: "claimed" | "done" | "inactive" | "ineligible" | "own-app" | "failed";
  credit: number; streak: number; until: string;
  failure: "unanswered" | "sign-in-required" | null;
};
export type Fetch = {
  provider: string; account: string; binding?: string; model: string; path: string; method: string;
  sdk?: { npm: string; apiId: string; url: string; base: string };
  headers: Record<string, string>; session: string; proxy: string; global?: ProxyPolicy;
};
export type Provider = {
  id: string; spec: string; name: string; npm: string; usage: boolean; checkin: boolean;
  api: string; single: boolean; icon: string; maxConcurrency: number; maxAccounts: number;
  decide: boolean; searches: boolean; fellBack: boolean;
  accounts: { key: string; type: string; binding: string; seat: string; public?: boolean; accountId: string;
    models: string[] | null; fellBack: boolean; checkinBinding?: CheckinBinding }[];
  methods: ReturnType<typeof import("./projection.ts").methods>;
  options: ReturnType<typeof import("./projection.ts").switches>;
  models: ReturnType<typeof import("./models.ts").project>;
};

export type Form = Target & { attempt?: string; index: number; inputs: Record<string, string> };
export type WriteGuard = { config: (string | null)[]; before: number };
export type LoginRequest =
  | { method: "prompt" | "authorize"; params: Form }
  | { method: "validate"; params: Form; field: string; value: string }
  | { method: "apiKey"; params: Form; key: string }
  | { method: "callback"; handle: string; reply: { code: string } | { callbackUrl: string } | "auto" }
  | { method: "commitLogin"; handle: string; guard?: WriteGuard }
  | { method: "cancelLogin"; handle: string }
  | { method: "signOut"; params: Target; guard?: WriteGuard };
export type Question = { type: "select" | "text" | "password"; key: string; message: string; placeholder: string;
  options: { label: string; value: string; hint: string }[] };
export type LoginReply =
  | { type: "prompt"; question: Question | null }
  | { type: "validated"; valid: boolean }
  | { type: "challenge"; handle: string; method: "auto" | "code"; url: string; opened: boolean;
      paste: boolean; expires: number; instructions: string }
  | { type: "prepared"; handle: string; account: string }
  | { type: "saved"; account: string }
  | { type: "ack" };

export type ToHost = AuthResult | AuthReserved | (Call & (
  | LoginRequest
  | { method: "retireLogins" }
  | ({ method: "providers" } & ListingRoutes)
  | { method: "usage"; params: Target }
  | { method: "checkin"; params: Target }
  | { method: "legacyCheckin"; params: Target; tag: string }
  | { method: "fetch"; params: Fetch; window: number; body?: string; bodyBytes?: number }
  | { method: "upload"; offset: number; data: string }
  | { method: "credit"; n: number }
  | { method: "init"; params: Init }
  | { method: "expire"; index: number; phase: Phase }
  | { method: "ping" }
  | { method: "setProviderOptions"; options: ProviderOptions }
  | { method: "abort" }
  | { method: "shutdown" }
));

export type ErrorCode =
  | "invalid_state"
  | "load_failed"
  | "config_failed"
  | "cancelled"
  | "unsupported" | "account_changed" | "invalid_request" | "proxy" | "refused" | "interrupted"
  | "auth_busy" | "auth_legacy" | "auth_unsupported" | "auth_unknown"
  | "internal";

export type FromHost =
  | (Call & (
      | LoginReply
      | { type: "saveAuth"; serial: number; kind: AuthKind; change: AuthChange; before: number;
          binding?: string; index?: number; ticket?: number }
      | { type: "cancelAuth"; serial: number }
      | { type: "reserveAuth"; ticket: number; key: string; binding?: string }
      | { type: "releaseAuth"; ticket: number }
      | { type: "usage"; reading: ReturnType<typeof import("./projection.ts").reading> }
      | { type: "checkin"; reward: Rotation & ReturnType<typeof import("./projection.ts").reward> }
      | { type: "legacyCheckin"; reward: LegacyReward }
      | { type: "providers"; providers: Provider[] }
      | { type: "received"; nextOffset: number }
      | { type: "head"; status: number; headers: Record<string, string>; signIn?: SignIn; shapeRefused?: boolean; proof?: SignInProof }
      | { type: "chunk"; data: string }
      | { type: "end" }
      | { type: "initialized"; plugins: Outcome[] }
      | { type: "progress"; index: number; phase: Phase; done: boolean }
      | { type: "pong" }
      | { type: "optionsSet" }
      | { type: "stopped" }
      | { type: "error"; code: ErrorCode; reason: string | null }
    ))
  | { v: "1"; type: "auth"; provider: string; account: string; binding: string }
  | { v: "1"; type: "signIn"; provider: string; account: string; binding: string; said: SignIn; proof?: SignInProof }
  | { v: "1"; type: "renewing" | "heavy"; count: number }
  | { v: "1"; type: "load"; provider: string; account?: string | null; loads: Record<string, number> };
