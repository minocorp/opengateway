export type QuotaSource = "headers" | "api" | "hybrid" | "none";

export interface AuthStatus {
  has_token: boolean;
  authenticated: boolean;
}

export interface RouteInfo {
  target_id: string | null;
  target: string | null;
  blocked: boolean;
  message: string;
  reset_at?: number;
}

export interface AccountState {
  tone: "ok" | "warn" | "bad" | "idle";
  text: string;
  reset_at?: number;
  can_sign_in: boolean;
  can_unblock: boolean;
}

export interface WindowSnapshot {
  key: string;
  label: string;
  used: number | null;
  reset_at: number | null;
  passed: boolean;
  tone: "ok" | "warn" | "bad" | "stale";
}

export interface PoolSummary {
  window_key: string;
  window_label: string;
  left: number;
  known: number;
  unknown: number;
  signed_out: number;
  next_reset: number | null;
}

export interface AttentionItem {
  tone: "warn" | "bad";
  title: string;
  detail: string;
  kind: "account" | "logs_errors" | "models";
  target: string;
  action_label: string;
}

export interface HourBucket {
  start: number;
  end: number;
  requests: number;
  uncached: number;
  cache_read: number;
  cache_write: number;
  output: number;
  limits: number;
  errors: number;
}

export interface OverviewProviderPool {
  provider: string;
  title: string;
  total: number;
  ready: number;
  subs_count: number;
  quota_accounts: number;
  quota_unread: number;
  quota_errors: number;
  peak_label: string | null;
  peak_used: number | null;
  peak_reset_at: number | null;
  next_account: string | null;
}

export interface OverviewBody {
  now: number;
  zone: string;
  accounts_total: number;
  accounts_ready: number;
  keys_total: number;
  attention: AttentionItem[];
  summary: {
    requests_24h: number;
    requests_1h: number;
    uncached: number;
    cache_read: number;
    cache_write: number;
    output: number;
    cache_ratio: number | null;
    p50_ms: number | null;
    p95_ms: number | null;
    limits_24h: number;
    errors_24h: number;
  };
  series: HourBucket[];
  providers: OverviewProviderPool[];
  routes: { model: string; requests: number; route: RouteInfo }[];
  more_routes: number;
}

export interface ProjectionLine {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
}

export interface BurnSeries {
  key: string;
  label: string;
  points: [number, number | null][];
  until: number;
  projection: ProjectionLine | null;
}

export interface LimitMark {
  at: number;
  model: string;
}

export interface PaceInfo {
  kind: "stale" | "full" | "unused" | "early" | "runs_out" | "ok";
  projected_used: number | null;
  runs_out_at: number | null;
  reset_at: number | null;
}

export interface AccountBurn {
  id: string;
  name: string;
  state: AccountState;
  quota_source: QuotaSource;
  can_refresh_usage: boolean;
  read_at: number | null;
  stale: boolean;
  usage_error: string | null;
  usage_error_at: number | null;
  windows: WindowSnapshot[];
  from: number;
  to: number;
  series: BurnSeries[];
  resets: number[];
  marks: LimitMark[];
  pace: PaceInfo | null;
}

export interface PooledBand {
  account: string;
  is_other: boolean;
  hatched: boolean;
  steps: [number, number, number, number][];
}

export interface PooledChart {
  from: number;
  to: number;
  max: number;
  bands: PooledBand[];
  shades: [number, number][];
}

export interface QuotaBody {
  now: number;
  from: number;
  to: number;
  since: number | null;
  providers: { id: string; title: string; count: number }[];
  windows: { id: string; label: string }[];
  ranges: string[];
  selected_provider: string | null;
  selected_window: string | null;
  selected_range: string;
  can_refresh: boolean;
  pool: PoolSummary | null;
  pooled: PooledChart | null;
  accounts: AccountBurn[];
  ledger: {
    heads: string[];
    rows: { id: string; name: string; cells: ({ left: number; at: number } | null)[]; average: number }[];
  } | null;
}

export interface QuotaRefreshResponse {
  message: string;
  warn: boolean;
  refreshed: number;
  failed: number;
}

export interface TrafficBucket {
  start: number;
  end: number;
  finished: boolean;
  requests_by_group: number[];
  tokens_by_group: number[];
  uncached: number;
  cache_read: number;
  cache_write: number;
  output: number;
  cache_ratio: number | null;
  p25_ms: number | null;
  p50_ms: number | null;
  p95_ms: number | null;
  p99_ms: number | null;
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
  share: number;
}

export interface TrafficBody {
  now: number;
  zone: string;
  range: string;
  by: string;
  ranges: string[];
  bys: string[];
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
  account_id: string | null;
  account: string | null;
  account_deleted: boolean;
  reason: string;
  status: number;
  tone: "ok" | "warn" | "idle" | "bad";
  error: string | null;
  note: string | null;
  input: number | null;
  cache_read: number | null;
  cache_write: number | null;
  output: number | null;
  duration_ms: number;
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
  tone: "ok" | "warn" | "idle" | "bad";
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

export interface AccountSummary {
  id: string;
  name: string;
  provider: string;
  provider_title: string;
  kind: string;
  billing: string;
  created_at: number;
  state: AccountState;
  quota_source: QuotaSource;
  windows: WindowSnapshot[];
  read_at: number | null;
  stale: boolean;
  usage_error: string | null;
  usage_error_at: number | null;
  requests_24h: number;
  models_count: number;
  can_refresh_usage: boolean;
  sign_in_mode: "flow" | "paste" | "none";
  secret_label: string | null;
}

export interface AccountsBody {
  now: number;
  accounts: AccountSummary[];
}

export interface MethodOption {
  method: string;
  label: string;
  hint: string;
  billing: string;
  default_name: string;
  flow: boolean;
  custom: boolean;
  secret_label: string | null;
  secret_hint: string;
}

export interface MethodsBody {
  providers: { provider: string; title: string; methods: MethodOption[] }[];
  apis: { id: string; label: string }[];
}

export interface AccountDetailBody {
  now: number;
  id: string;
  name: string;
  provider: string;
  provider_title: string;
  kind: string;
  billing: string;
  created_at: number;
  state: AccountState;
  quota_source: QuotaSource;
  windows: WindowSnapshot[];
  read_at: number | null;
  stale: boolean;
  usage_error: string | null;
  usage_error_at: number | null;
  sign_in_mode: "flow" | "paste" | "none";
  secret_label: string | null;
  can_refresh_usage: boolean;
  stats: {
    requests_24h: number;
    limits_24h: number;
    errors_24h: number;
    input_5h: number;
    cache_ratio_5h: number | null;
    output_5h: number;
    p50_ms: number | null;
    p95_ms: number | null;
  };
  burns: { title: string; burn: AccountBurn }[];
  sessions: { id: string; short: string; key: string | null; model: string; last_ts: number }[];
  errors: { id: number; ts: number; message: string }[];
  models: string[];
}

export interface ActiveLoginSummary {
  id: string;
  name: string;
  started_at: number;
}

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

export interface ModelRow {
  id: string;
  next_auto: RouteInfo;
  next_sub: RouteInfo;
  next_api: RouteInfo;
  context: number | null;
  max_output: number | null;
  efforts: string[];
  image: boolean;
  fast: boolean;
  requests_7d: number;
  accounts: { id: string; name: string; tone: "ok" | "warn" | "bad" | "idle" }[];
}

export interface ModelsBody {
  total: number;
  rows: ModelRow[];
}

export interface KeySummary {
  id: string;
  name: string;
  created_at: number;
  last_used_at: number | null;
  idle_days: number | null;
  requests_30d: number;
  tokens_30d: number;
  last_model: string | null;
  daily: number[];
}

export interface KeysBody {
  now: number;
  origin: string;
  rows: KeySummary[];
}

export interface IssuedKeyBody {
  id: string;
  key_id: string;
  name: string;
  key: string;
  snippets: { client: string; parts: { place: string; body: string }[] }[];
  expires_in_secs: number;
}

export interface ActionResult {
  message: string;
  warn?: boolean;
  id?: string;
  name?: string;
}

export type CreateAccountResponse =
  | { status: "added"; id: string; name: string; message: string; warn: boolean }
  | { status: "login"; login_id: string };

export interface ModelsRefreshBody {
  message: string;
  warn: boolean;
  failed: string[];
}

export interface RetryLoginResponse {
  login_id: string;
}
