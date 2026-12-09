export class ApiError extends Error {
  status: number;
  field?: string;

  constructor(status: number, message: string, field?: string) {
    super(message);
    this.status = status;
    this.field = field;
  }
}

let unauthorizedHandler: (() => void) | null = null;

export function onUnauthorized(handler: () => void) {
  unauthorizedHandler = handler;
}

function tzHeaders(): Record<string, string> {
  const offset = String(-new Date().getTimezoneOffset() * 60);
  const name = Intl.DateTimeFormat().resolvedOptions().timeZone || "";
  const headers: Record<string, string> = {
    "x-opengateway-tz-offset": offset,
  };
  if (name) {
    headers["x-opengateway-tz"] = name;
  }
  return headers;
}

export async function api<T>(
  path: string,
  options: { method?: string; body?: unknown } = {},
): Promise<T> {
  const headers: Record<string, string> = tzHeaders();
  let body: string | undefined;
  if (options.body !== undefined) {
    headers["content-type"] = "application/json";
    body = JSON.stringify(options.body);
  }
  const response = await fetch(`/admin/api${path}`, {
    method: options.method ?? "GET",
    headers,
    body,
    credentials: "same-origin",
  });
  if (response.status === 401 && !path.startsWith("/auth/")) {
    unauthorizedHandler?.();
  }
  const text = await response.text();
  let parsed: unknown = null;
  if (text) {
    try {
      parsed = JSON.parse(text);
    } catch {
      parsed = null;
    }
  }
  if (!response.ok) {
    const record = parsed as { error?: string; field?: string } | null;
    const fallback = text.trim() || `request failed (${response.status})`;
    throw new ApiError(
      response.status,
      record?.error ?? fallback,
      record?.field,
    );
  }
  return parsed as T;
}

export function pollWhileVisible(
  intervalMs: number,
  callback: () => void | Promise<void>,
): () => void {
  let timer: ReturnType<typeof setInterval> | null = null;
  const run = () => {
    if (!document.hidden) {
      void callback();
    }
  };
  const onVis = () => {
    if (!document.hidden) {
      void callback();
    }
  };
  timer = setInterval(run, intervalMs);
  document.addEventListener("visibilitychange", onVis);
  return () => {
    if (timer) clearInterval(timer);
    document.removeEventListener("visibilitychange", onVis);
  };
}
