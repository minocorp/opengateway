import { QueryClient } from "@tanstack/react-query";
import {
  createRootRouteWithContext,
  createRoute,
  createRouter,
  lazyRouteComponent,
  stripSearchParams,
} from "@tanstack/react-router";

import { Root } from "@/app/root";
import { accountsSearch, addAccountSearch, keysSearch, logsSearch, modelsSearch, overviewSearch, trafficSearch } from "@/lib/search";

const rootRoute = createRootRouteWithContext<{ client: QueryClient }>()({ component: Root });

const overviewRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/",
  validateSearch: overviewSearch,
  search: { middlewares: [stripSearchParams({ range: "24h" })] },
  component: lazyRouteComponent(() => import("@/pages/overview/page"), "OverviewPage"),
});

const trafficRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/traffic",
  validateSearch: trafficSearch,
  search: { middlewares: [stripSearchParams({ range: "7d", by: "model" })] },
  component: lazyRouteComponent(() => import("@/pages/traffic/page"), "TrafficPage"),
});

const logsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/logs",
  validateSearch: logsSearch,
  component: lazyRouteComponent(() => import("@/pages/logs/page"), "LogsPage"),
});

const sessionRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/sessions/$id",
  component: lazyRouteComponent(() => import("@/pages/session/page"), "SessionPage"),
});

const accountsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/accounts",
  validateSearch: accountsSearch,
  component: lazyRouteComponent(() => import("@/pages/accounts/page"), "AccountsPage"),
});

const addAccountRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/accounts/new",
  validateSearch: addAccountSearch,
  component: lazyRouteComponent(() => import("@/pages/accounts/add-account"), "AddAccountPage"),
});

const modelsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/models",
  validateSearch: modelsSearch,
  component: lazyRouteComponent(() => import("@/pages/models/page"), "ModelsPage"),
});

const keysRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/keys",
  validateSearch: keysSearch,
  component: lazyRouteComponent(() => import("@/pages/keys/page"), "KeysPage"),
});

const routeTree = rootRoute.addChildren([
  overviewRoute,
  trafficRoute,
  logsRoute,
  sessionRoute,
  accountsRoute,
  addAccountRoute,
  modelsRoute,
  keysRoute,
]);

export function makeRouter(client: QueryClient) {
  return createRouter({
    routeTree,
    basepath: "/admin",
    context: { client },
    defaultPreload: "intent",
    scrollRestoration: true,
    getScrollRestorationKey: (location) => location.pathname,
    scrollToTopSelectors: ['[data-scroll-restoration-id="content"]'],
    defaultNotFoundComponent: () => null,
  });
}

declare module "@tanstack/react-router" {
  interface Register {
    router: ReturnType<typeof makeRouter>;
  }
}

export { accountsRoute, addAccountRoute, keysRoute, logsRoute, modelsRoute, overviewRoute, sessionRoute, trafficRoute };
