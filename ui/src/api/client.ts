export class ApiError extends Error {
  readonly status: number;
  readonly field: string | undefined;

  constructor(status: number, message: string, field?: string) {
    super(message);
    this.status = status;
    this.field = field;
  }
}

const listeners = new Set<() => void>();

export function onUnauthorized(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function zoneHeaders(): Record<string, string> {
  const headers: Record<string, string> = {
    "x-opengateway-tz-offset": String(-new Date().getTimezoneOffset() * 60),
  };
  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
  if (zone) headers["x-opengateway-tz"] = zone;
  return headers;
}

export function query(params: Record<string, string | number | null | undefined>): string {
  const search = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value !== null && value !== undefined && value !== "") search.set(key, String(value));
  }
  const text = search.toString();
  return text ? `?${text}` : "";
}

export async function request<T>(path: string, init: { method?: string; body?: unknown } = {}): Promise<T> {
  const headers = zoneHeaders();
  if (init.body !== undefined) headers["content-type"] = "application/json";
  const response = await fetch(`/admin/api${path}`, {
    method: init.method ?? "GET",
    headers,
    body: init.body === undefined ? undefined : JSON.stringify(init.body),
    credentials: "same-origin",
  });
  if (response.status === 401 && !path.startsWith("/auth/")) {
    for (const listener of listeners) listener();
  }
  const text = await response.text();
  const parsed: unknown = text ? safeJson(text) : null;
  if (!response.ok) {
    const body = parsed as { error?: string; field?: string } | null;
    throw new ApiError(response.status, body?.error ?? (text.trim() || `Request failed (${response.status})`), body?.field);
  }
  return parsed as T;
}

function safeJson(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

export function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}
