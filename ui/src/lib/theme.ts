import { useSyncExternalStore } from "react";

export type Theme = "light" | "dark";

const KEY = "opengateway.theme";
const listeners = new Set<() => void>();

function stored(): Theme {
  const saved = localStorage.getItem(KEY);
  if (saved === "light" || saved === "dark") return saved;
  return matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

let current: Theme = stored();

function apply() {
  document.documentElement.classList.toggle("dark", current === "dark");
}

export function initTheme() {
  apply();
}

export function toggleTheme() {
  current = current === "dark" ? "light" : "dark";
  localStorage.setItem(KEY, current);
  apply();
  for (const listener of listeners) listener();
}

export function useTheme(): Theme {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => current,
  );
}
