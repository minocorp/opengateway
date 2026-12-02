export type PageId =
  | "overview"
  | "quota"
  | "traffic"
  | "logs"
  | "session"
  | "accounts"
  | "models"
  | "keys";

export interface Route {
  page: PageId;
  param: string | null;
  params: URLSearchParams;
}

const BASE = "/admin";

function parseLocation(): Route {
  const path = window.location.pathname;
  const rel = path.startsWith(BASE) ? path.slice(BASE.length) : path;
  const segments = rel.split("/").filter(Boolean);
  const params = new URLSearchParams(window.location.search);
  const head = segments[0] ?? "";

  if (head === "" || head === "overview") {
    return { page: "overview", param: null, params };
  }
  if (head === "quota") {
    return { page: "quota", param: null, params };
  }
  if (head === "traffic") {
    return { page: "traffic", param: null, params };
  }
  if (head === "logs") {
    return { page: "logs", param: null, params };
  }
  if (head === "sessions" && segments[1]) {
    return { page: "session", param: decodeURIComponent(segments[1]), params };
  }
  if (head === "accounts") {
    return { page: "accounts", param: segments[1] ? decodeURIComponent(segments[1]) : null, params };
  }
  if (head === "models") {
    return { page: "models", param: null, params };
  }
  if (head === "keys") {
    return { page: "keys", param: null, params };
  }
  return { page: "overview", param: null, params };
}

class Router {
  route = $state<Route>(parseLocation());

  constructor() {
    if (typeof window !== "undefined") {
      window.addEventListener("popstate", () => {
        this.route = parseLocation();
      });
    }
  }

  go(path: string, query?: Record<string, string | null | undefined>, replace = false) {
    const clean = path.startsWith("/") ? path : `/${path}`;
    const full = clean.startsWith(BASE) ? clean : `${BASE}${clean}`;
    const sp = new URLSearchParams();
    if (query) {
      for (const [k, v] of Object.entries(query)) {
        if (v !== undefined && v !== null && v !== "") {
          sp.set(k, v);
        }
      }
    }
    const qs = sp.toString();
    const url = qs ? `${full}?${qs}` : full;
    if (replace) {
      window.history.replaceState(null, "", url);
    } else {
      window.history.pushState(null, "", url);
    }
    this.route = parseLocation();
  }

  setQuery(updates: Record<string, string | null | undefined>) {
    const sp = new URLSearchParams(window.location.search);
    for (const [k, v] of Object.entries(updates)) {
      if (v === undefined || v === null || v === "") {
        sp.delete(k);
      } else {
        sp.set(k, v);
      }
    }
    const qs = sp.toString();
    const url = qs ? `${window.location.pathname}?${qs}` : window.location.pathname;
    window.history.replaceState(null, "", url);
    this.route = parseLocation();
  }

  href(path: string, query?: Record<string, string | null | undefined>): string {
    const clean = path.startsWith("/") ? path : `/${path}`;
    const full = clean.startsWith(BASE) ? clean : `${BASE}${clean}`;
    const sp = new URLSearchParams();
    if (query) {
      for (const [k, v] of Object.entries(query)) {
        if (v !== undefined && v !== null && v !== "") {
          sp.set(k, v);
        }
      }
    }
    const qs = sp.toString();
    return qs ? `${full}?${qs}` : full;
  }
}

export const router = new Router();
