import type { GroupBy, Period } from "@/api/types";

type Raw = Record<string, unknown>;

const PERIODS: Period[] = ["24h", "7d", "30d"];
const GROUPS: GroupBy[] = ["model", "account", "key", "outcome"];

function text(raw: Raw, key: string): string | undefined {
  const value = raw[key];
  return typeof value === "string" && value.trim() ? value : undefined;
}

function oneOf<T extends string>(raw: Raw, key: string, values: readonly T[]): T | undefined {
  const value = raw[key];
  return values.find((candidate) => candidate === value);
}

export interface OverviewSearch {
  range?: Period;
}

export const overviewSearch = (raw: Raw): OverviewSearch => ({ range: oneOf(raw, "range", PERIODS) });

export interface TrafficSearch {
  range?: Period;
  by?: GroupBy;
}

export const trafficSearch = (raw: Raw): TrafficSearch => ({
  range: oneOf(raw, "range", PERIODS),
  by: oneOf(raw, "by", GROUPS),
});

export interface LogsSearch {
  q?: string;
  outcome?: "error" | "limit";
  account?: string;
  model?: string;
  key?: string;
  request?: number;
}

export const logsSearch = (raw: Raw): LogsSearch => {
  const request = Number(raw.request);
  return {
    q: text(raw, "q"),
    outcome: oneOf(raw, "outcome", ["error", "limit"] as const),
    account: text(raw, "account"),
    model: text(raw, "model"),
    key: text(raw, "key"),
    request: Number.isInteger(request) && request > 0 ? request : undefined,
  };
};

export interface AccountsSearch {
  provider?: string;
  q?: string;
  status?: "attention";
  account?: string;
  range?: Period;
  add?: boolean;
}

export const accountsSearch = (raw: Raw): AccountsSearch => ({
  provider: text(raw, "provider"),
  q: text(raw, "q"),
  status: oneOf(raw, "status", ["attention"] as const),
  account: text(raw, "account"),
  range: oneOf(raw, "range", PERIODS),
  add: raw.add === true || raw.add === "true" ? true : undefined,
});

export interface AddAccountSearch {
  provider?: string;
  method?: string;
}

export const addAccountSearch = (raw: Raw): AddAccountSearch => ({
  provider: text(raw, "provider"),
  method: text(raw, "method"),
});

export interface ModelsSearch {
  provider?: string;
  q?: string;
  route?: "sub" | "api";
}

export const modelsSearch = (raw: Raw): ModelsSearch => ({
  provider: text(raw, "provider"),
  q: text(raw, "q"),
  route: oneOf(raw, "route", ["sub", "api"] as const),
});

export interface KeysSearch {
  q?: string;
}

export const keysSearch = (raw: Raw): KeysSearch => ({ q: text(raw, "q") });
