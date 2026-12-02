export type Theme = "light" | "dark";

const KEY = "opengateway_theme";

function initial(): Theme {
  if (typeof window === "undefined") return "light";
  const saved = window.localStorage.getItem(KEY);
  if (saved === "light" || saved === "dark") return saved;
  return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

function apply(theme: Theme) {
  if (typeof document !== "undefined") {
    document.documentElement.dataset.theme = theme;
  }
}

class ThemeStore {
  current = $state<Theme>(initial());

  constructor() {
    apply(this.current);
  }

  toggle() {
    this.current = this.current === "dark" ? "light" : "dark";
    apply(this.current);
    try {
      window.localStorage.setItem(KEY, this.current);
    } catch {
      return;
    }
  }
}

export const theme = new ThemeStore();
