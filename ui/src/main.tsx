import "./styles.css";

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { RouterProvider } from "@tanstack/react-router";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { onUnauthorized } from "@/api/client";
import { authStatus } from "@/api/queries";
import { initTheme } from "@/lib/theme";

import { makeRouter } from "./router";

initTheme();

const client = new QueryClient({
  defaultOptions: {
    queries: {
      staleTime: 10_000,
      retry: (count, error) => count < 2 && !("status" in error && (error.status === 401 || error.status === 404)),
      refetchOnWindowFocus: true,
    },
  },
});

onUnauthorized(() => {
  client.setQueryData(authStatus().queryKey, { has_token: true, authenticated: false });
});

const router = makeRouter(client);
const root = document.getElementById("root");

if (root) {
  createRoot(root).render(
    <StrictMode>
      <QueryClientProvider client={client}>
        <RouterProvider router={router} />
      </QueryClientProvider>
    </StrictMode>,
  );
}
