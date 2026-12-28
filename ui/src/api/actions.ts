import { request } from "./client";
import type {
  ActionResult,
  CreateAccountResponse,
  IssuedKey,
  KeyPolicy,
  LoginState,
  ModelsRefreshBody,
  RefreshAllBody,
} from "./types";

const path = (id: string) => encodeURIComponent(id);

export const signIn = (token: string) => request<unknown>("/auth/login", { method: "POST", body: { token } });
export const signOut = () => request<unknown>("/auth/logout", { method: "POST" });

export const refreshAllUsage = () => request<RefreshAllBody>("/quota/refresh", { method: "POST", body: {} });
export const refreshUsage = (id: string) => request<ActionResult>(`/accounts/${path(id)}/usage`, { method: "POST" });
export const refreshAccountModels = (id: string) =>
  request<ActionResult>(`/accounts/${path(id)}/models`, { method: "POST" });
export const unblock = (id: string) => request<ActionResult>(`/accounts/${path(id)}/unblock`, { method: "POST" });
export const disableAccount = (id: string) => request<ActionResult>(`/accounts/${path(id)}/disable`, { method: "POST" });
export const enableAccount = (id: string) => request<ActionResult>(`/accounts/${path(id)}/enable`, { method: "POST" });
export const rename = (id: string, name: string) =>
  request<ActionResult>(`/accounts/${path(id)}/rename`, { method: "POST", body: { new_name: name } });
export const removeAccount = (id: string) => request<ActionResult>(`/accounts/${path(id)}`, { method: "DELETE" });
export const signInAgain = (id: string, secret?: string) =>
  request<CreateAccountResponse | ActionResult>(`/accounts/${path(id)}/login`, {
    method: "POST",
    body: secret === undefined ? {} : { secret },
  });

export interface NewAccount {
  provider: string;
  method: string;
  name: string;
  secret?: string;
  url?: string;
  api?: string;
}

export const addAccount = (body: NewAccount) => request<CreateAccountResponse>("/accounts", { method: "POST", body });

export const pasteLogin = (id: string, value: string) =>
  request<LoginState>(`/logins/${path(id)}/paste`, { method: "POST", body: { value } });
export const cancelLogin = (id: string) => request<unknown>(`/logins/${path(id)}/cancel`, { method: "POST" });
export const retryLogin = (id: string) => request<{ login_id: string }>(`/logins/${path(id)}/retry`, { method: "POST" });

export const refreshModels = () => request<ModelsRefreshBody>("/models/refresh", { method: "POST" });

export interface CreateKeyPayload {
  name: string;
  url: string;
  policy?: KeyPolicy;
  expires_in?: string;
}

export interface UpdateKeyPayload {
  policy: KeyPolicy;
  expires_in?: string;
  clear_expires?: boolean;
}

export const createKey = (body: CreateKeyPayload) => request<IssuedKey>("/keys", { method: "POST", body });
export const updateKey = (id: string, body: UpdateKeyPayload) =>
  request<ActionResult>(`/keys/${path(id)}`, { method: "PATCH", body });
export const finishIssued = (id: string) => request<unknown>(`/keys/issued/${path(id)}/done`, { method: "POST" });
export const revokeKey = (id: string) => request<ActionResult>(`/keys/${path(id)}`, { method: "DELETE" });
