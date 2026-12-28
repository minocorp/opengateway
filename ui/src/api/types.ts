export type Tone = "ok" | "warn" | "bad" | "idle";
export type Period = "24h" | "7d" | "30d";
export type Billing = "subscription" | "pay_as_you_go";
export type ProviderGroup = "subscription" | "api" | "decision" | "custom";
export type ProviderId =
  | "anthropic"
  | "openai"
  | "copilot"
  | "devin"
  | "zai"
  | "moonshot"
  | "minimax"
  | "alibaba"
  | "opencode"
  | "openrouter"
  | "deepseek"
  | "xai"
  | "google"
  | "mistral"
  | "groq"
  | "cerebras"
  | "fireworks"
  | "together"
  | "typesafe"
  | "cloudflare"
  | "liquid"
  | "perplexity"
  | "custom";

export interface AuthStatus {
  has_token: boolean;
  authenticated: boolean;
}

export interface ActionResult {
  message: string;
  warn?: boolean;
}

export interface QuotaLine {
  key: string;
  label: string;
  used: number | null;
  reset_at: number | null;
  points: [number, number | null][];
}

export interface ProviderCapacity {
  provider: ProviderId;
  title: string;
  accounts: number;
  limited: number;
  signed_out: number;
  windows: QuotaLine[];
}

export interface Kpis {
  requests: number;
  tokens: number;
  cache_ratio: number | null;
  error_ratio: number | null;
  cost_usd: number;
  estimated_value_usd: number;
  cache_hits: number;
  ttft_p50_ms: number | null;
}

export interface TokenBucket {
  start: number;
  end: number;
  cache_read: number;
  uncached: number;
  cache_write: number;
  output: number;
}

export interface OverviewBody {
  now: number;
  range: Period;
  accounts: number;
  capacity: ProviderCapacity[];
  usage: {
    current: Kpis;
    previous: Kpis;
    buckets: TokenBucket[];
    models: { model: string; requests: number; tokens: number; cost_usd: number }[];
  };
}

export interface TrafficBucket {
  start: number;
  end: number;
  finished: boolean;
  requests_by_group: number[];
  tokens_by_group: number[];
  p50_ms: number | null;
  p95_ms: number | null;
}

export interface BreakdownRow {
  id?: string;
  name: string;
  deleted: boolean;
  requests: number;
  input: number;
  cache_read: number;
  cache_write: number;
  output: number;
  cache_ratio: number | null;
  limits: number;
  errors: number;
  p50_ms: number | null;
  p95_ms: number | null;
  ttft_p50_ms: number | null;
  cost_usd: number;
  estimated_value_usd: number;
  cache_hits: number;
  share: number;
}

export type GroupBy = "model" | "account" | "key" | "outcome";

export interface TrafficBody {
  now: number;
  range: Period;
  by: GroupBy;
  bucket_secs: number;
  empty: boolean;
  totals: {
    requests: number;
    uncached: number;
    cache_read: number;
    cache_write: number;
    output: number;
    cache_ratio: number | null;
    limits: number;
    errors: number;
    p50_ms: number | null;
    p95_ms: number | null;
    ttft_p50_ms: number | null;
    cost_usd: number;
    estimated_value_usd: number;
    cache_hits: number;
  };
  groups: string[];
  buckets: TrafficBucket[];
  breakdown: BreakdownRow[];
  heatmap: number[][];
}

export interface LogItem {
  id: number;
  ts: number;
  key_id: string | null;
  key: string | null;
  key_deleted: boolean;
  session: string | null;
  api: string;
  model: string;
  requested_model: string | null;
  account_id: string | null;
  account: string | null;
  account_deleted: boolean;
  reason: string;
  status: number;
  tone: Tone;
  error: string | null;
  note: string | null;
  input: number | null;
  cache_read: number | null;
  cache_write: number | null;
  output: number | null;
  reasoning_tokens: number | null;
  duration_ms: number;
  ttft_ms: number | null;
  cost_usd: number | null;
  estimated_value_usd: number | null;
  cache_status: string | null;
}

export interface LogsBody {
  rows: LogItem[];
  next_before: number | null;
  scanned_out: boolean;
  latest_id: number;
}

export interface SessionTurn {
  id: number;
  ts: number;
  account: string | null;
  reason: string;
  status: number;
  tone: Tone;
  input: number;
  cache_read: number;
  cache_write: number;
  output: number;
  duration_ms: number;
  moved_from: string | null;
}

export interface RequestDetail {
  request: LogItem;
  neighbours: LogItem[];
  session_turns: SessionTurn[];
}

export interface SessionDetail {
  id: string;
  requests: number;
  first_ts: number;
  last_ts: number;
  key: string | null;
  accounts: string[];
  moves: number;
  cache_ratio: number | null;
  truncated: boolean;
  turns: SessionTurn[];
}

export interface AccountState {
  tone: Tone;
  text: string;
  reset_at?: number;
  can_sign_in: boolean;
  can_unblock: boolean;
  enabled?: boolean;
}

export interface WindowSnapshot {
  key: string;
  label: string;
  used: number | null;
  reset_at: number | null;
  passed: boolean;
  tone: "ok" | "warn" | "bad" | "stale";
}

export type SignInMode = "flow" | "paste" | "none";

export interface AccountSummary {
  id: string;
  name: string;
  provider: ProviderId;
  provider_title: string;
  kind: string;
  billing: Billing;
  created_at: number;
  state: AccountState;
  windows: WindowSnapshot[];
  read_at: number | null;
  stale: boolean;
  usage_error: string | null;
  requests_24h: number;
  models_count: number;
  can_refresh_usage: boolean;
  sign_in_mode: SignInMode;
  secret_label: string | null;
}

export interface AccountsBody {
  now: number;
  accounts: AccountSummary[];
}

export interface AccountDetailBody {
  now: number;
  id: string;
  name: string;
  provider: ProviderId;
  provider_title: string;
  kind: string;
  billing: Billing;
  created_at: number;
  state: AccountState;
  windows: WindowSnapshot[];
  read_at: number | null;
  stale: boolean;
  usage_error: string | null;
  usage_error_at: number | null;
  sign_in_mode: SignInMode;
  secret_label: string | null;
  can_refresh_usage: boolean;
  stats: {
    requests_24h: number;
    limits_24h: number;
    errors_24h: number;
    p50_ms: number | null;
  };
  quota: QuotaLine[];
  sessions: { id: string; short: string; key: string | null; model: string; last_ts: number }[];
  errors: { id: number; ts: number; message: string }[];
  models: string[];
}

export interface MethodOption {
  method: string;
  label: string;
  hint: string;
  billing: Billing | "endpoint";
  default_name: string;
  flow: boolean;
  custom: boolean;
  secret_label: string | null;
  secret_hint: string;
}

export interface ProviderMethods {
  provider: ProviderId;
  title: string;
  group: ProviderGroup;
  methods: MethodOption[];
}

export interface MethodsBody {
  providers: ProviderMethods[];
  apis: { id: string; label: string }[];
}

export type CreateAccountResponse =
  | { status: "added"; id: string; name: string; message: string; warn: boolean }
  | { status: "login"; login_id: string };

export interface LoginState {
  id: string;
  name: string;
  again: boolean;
  started_at: number;
  link: string;
  instruction: string;
  field: string | null;
  code: string | null;
  phase: "waiting" | "done" | "failed";
  sent: boolean;
  message: string | null;
  warn: boolean;
}

export interface RouteInfo {
  target_id: string | null;
  target: string | null;
  blocked: boolean;
  message: string;
  reset_at?: number;
}

export interface ModelRow {
  id: string;
  providers: string[];
  next_auto: RouteInfo;
  next_sub: RouteInfo;
  next_api: RouteInfo;
  context: number | null;
  max_output: number | null;
  efforts: string[];
  image: boolean;
  fast: boolean;
  decision: boolean;
  requests_7d: number;
  accounts: { id: string; name: string; tone: Tone }[];
}

export interface ModelsBody {
  total: number;
  rows: ModelRow[];
}

export interface ModelsRefreshBody {
  message: string;
  warn: boolean;
  failed: string[];
}

export interface KeyPolicy {
  models?: string[];
  billing?: "sub" | "api" | null;
  rpm?: number | null;
  tpm?: number | null;
  daily_budget_usd?: number | null;
  monthly_budget_usd?: number | null;
}

export interface KeySummary {
  id: string;
  name: string;
  created_at: number;
  last_used_at: number | null;
  requests_30d: number;
  tokens_30d: number;
  cost_30d_usd: number;
  spend_today_usd: number;
  spend_month_usd: number;
  policy: KeyPolicy;
  expires_at: number | null;
  last_model: string | null;
}

export interface KeysBody {
  now: number;
  origin: string;
  rows: KeySummary[];
}

export interface IssuedKey {
  id: string;
  key_id: string;
  name: string;
  key: string;
  snippets: { client: string; parts: { place: string; body: string }[] }[];
}

export interface RefreshAllBody {
  message: string;
  warn: boolean;
}
