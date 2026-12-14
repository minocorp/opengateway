import { keepPreviousData, queryOptions } from "@tanstack/react-query";

import { query, request } from "./client";
import type {
  AccountDetailBody,
  AccountsBody,
  AuthStatus,
  GroupBy,
  KeysBody,
  LoginState,
  MethodsBody,
  ModelsBody,
  OverviewBody,
  Period,
  RequestDetail,
  SessionDetail,
  TrafficBody,
} from "./types";

const LIVE = 30_000;

export const authStatus = () =>
  queryOptions({
    queryKey: ["auth"],
    queryFn: () => request<AuthStatus>("/auth/status"),
    staleTime: Infinity,
  });

export const overview = (range: Period) =>
  queryOptions({
    queryKey: ["overview", range],
    queryFn: () => request<OverviewBody>(`/overview${query({ range })}`),
    placeholderData: keepPreviousData,
    refetchInterval: LIVE,
  });

export const traffic = (range: Period, by: GroupBy) =>
  queryOptions({
    queryKey: ["traffic", range, by],
    queryFn: () => request<TrafficBody>(`/traffic${query({ range, by })}`),
    placeholderData: keepPreviousData,
    refetchInterval: LIVE,
  });

export const accounts = () =>
  queryOptions({
    queryKey: ["accounts"],
    queryFn: () => request<AccountsBody>("/accounts"),
    refetchInterval: LIVE,
  });

export const account = (id: string, range: Period) =>
  queryOptions({
    queryKey: ["accounts", id, range],
    queryFn: () => request<AccountDetailBody>(`/accounts/${encodeURIComponent(id)}${query({ range })}`),
    placeholderData: keepPreviousData,
  });

export const methods = () =>
  queryOptions({
    queryKey: ["methods"],
    queryFn: () => request<MethodsBody>("/accounts/methods"),
    staleTime: Infinity,
  });

export const login = (id: string) =>
  queryOptions({
    queryKey: ["logins", id],
    queryFn: () => request<LoginState>(`/logins/${encodeURIComponent(id)}`),
    refetchInterval: (state) => (state.state.data?.phase === "waiting" ? 1500 : false),
  });

export const models = () =>
  queryOptions({
    queryKey: ["models"],
    queryFn: () => request<ModelsBody>("/models"),
    refetchInterval: LIVE,
  });

export const keys = () =>
  queryOptions({
    queryKey: ["keys"],
    queryFn: () => request<KeysBody>("/keys"),
    refetchInterval: LIVE,
  });

export const requestDetail = (id: number) =>
  queryOptions({
    queryKey: ["requests", id],
    queryFn: () => request<RequestDetail>(`/requests/${id}`),
    staleTime: Infinity,
  });

export const session = (id: string) =>
  queryOptions({
    queryKey: ["sessions", id],
    queryFn: () => request<SessionDetail>(`/sessions/${encodeURIComponent(id)}`),
    refetchInterval: LIVE,
  });
