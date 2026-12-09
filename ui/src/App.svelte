<script lang="ts">
  import { api, onUnauthorized } from "./lib/api";
  import { router } from "./lib/router.svelte";
  import { toast } from "./lib/toast.svelte";
  import type {
    AccountsBody,
    ActiveLoginSummary,
    AuthStatus,
    CreateAccountResponse,
    KeysBody,
    ModelsBody,
  } from "./lib/types";
  import AccountDrawer from "./lib/components/AccountDrawer.svelte";
  import AddAccountModal from "./lib/components/AddAccountModal.svelte";
  import CommandPalette, { type PaletteIndex } from "./lib/components/CommandPalette.svelte";
  import CreateKeyModal from "./lib/components/CreateKeyModal.svelte";
  import LoginScreen from "./lib/components/LoginScreen.svelte";
  import RequestDrawer from "./lib/components/RequestDrawer.svelte";
  import Sidebar from "./lib/components/Sidebar.svelte";
  import SignInModal from "./lib/components/SignInModal.svelte";
  import Toast from "./lib/components/Toast.svelte";
  import AccountsView from "./lib/views/AccountsView.svelte";
  import KeysView from "./lib/views/KeysView.svelte";
  import LogsView from "./lib/views/LogsView.svelte";
  import ModelsView from "./lib/views/ModelsView.svelte";
  import OverviewView from "./lib/views/OverviewView.svelte";
  import QuotaView from "./lib/views/QuotaView.svelte";
  import SessionView from "./lib/views/SessionView.svelte";
  import TrafficView from "./lib/views/TrafficView.svelte";

  let auth = $state<AuthStatus | null>(null);
  let mobileMenuOpen = $state(false);
  let paletteOpen = $state(false);
  let addAccountOpen = $state(false);
  let createKeyOpen = $state(false);
  let activeLoginId = $state<string | null>(null);
  let activeLogins = $state<ActiveLoginSummary[]>([]);
  let inspectedRequestId = $state<number | null>(null);
  let inspectedAccountName = $state<string | null>(null);
  let refreshNonce = $state(0);

  let paletteIndex = $state<PaletteIndex>({
    accounts: [],
    models: [],
    keys: [],
  });

  async function checkAuth() {
    try {
      auth = await api<AuthStatus>("/auth/status");
      if (auth.authenticated) {
        if (window.location.pathname === "/admin" || window.location.pathname === "/admin/") {
          router.go("/overview", undefined, true);
        }
        void loadActiveLogins();
      }
    } catch {
      auth = { has_token: true, authenticated: false };
    }
  }

  async function loadActiveLogins() {
    try {
      const res = await api<ActiveLoginSummary[]>("/logins");
      activeLogins = Array.isArray(res) ? res : [];
    } catch {
      activeLogins = [];
    }
  }

  async function loadPaletteIndex() {
    try {
      const [accts, mods, keys] = await Promise.all([
        api<AccountsBody>("/accounts"),
        api<ModelsBody>("/models"),
        api<KeysBody>("/keys"),
      ]);
      paletteIndex = {
        accounts: accts.accounts.map((a) => ({ name: a.name, provider: a.provider_title })),
        models: mods.rows.map((m) => m.id),
        keys: keys.rows.map((k) => k.name),
      };
    } catch {
      return;
    }
  }

  $effect(() => {
    onUnauthorized(() => {
      auth = { has_token: true, authenticated: false };
    });
    void checkAuth();
  });

  $effect(() => {
    const page = router.route.page;
    const param = router.route.param;
    if (page === "accounts" && param) {
      inspectedAccountName = param;
    } else {
      inspectedAccountName = null;
    }
  });

  $effect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        if (!auth?.authenticated) return;
        e.preventDefault();
        paletteOpen = !paletteOpen;
        if (paletteOpen) {
          void loadPaletteIndex();
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  async function logout() {
    try {
      await api("/auth/logout", { method: "POST" });
    } finally {
      auth = { has_token: true, authenticated: false };
    }
  }

  function bump() {
    refreshNonce += 1;
    void loadActiveLogins();
  }

  function inspectAccount(name: string) {
    if (router.route.page === "accounts") {
      router.go(`/accounts/${encodeURIComponent(name)}`);
    } else {
      inspectedAccountName = name;
    }
  }

  function closeAccountDrawer() {
    inspectedAccountName = null;
    if (router.route.page === "accounts" && router.route.param) {
      router.go("/accounts", undefined, true);
    }
  }

  function handleAccountRenamed(nextName: string) {
    if (router.route.page === "accounts") {
      router.go(`/accounts/${encodeURIComponent(nextName)}`, undefined, true);
    } else {
      inspectedAccountName = nextName;
    }
  }

  function handleAccountCreated(res: CreateAccountResponse) {
    addAccountOpen = false;
    bump();
    if (res.status === "login") {
      activeLoginId = res.login_id;
    } else {
      toast.push(res.message, res.warn ? "warn" : "ok");
    }
  }
</script>

{#if auth === null}
  <div class="boot"></div>
{:else if !auth.authenticated}
  <LoginScreen hasToken={auth.has_token} onSignedIn={checkAuth} />
{:else}
  <div class="shell">
    <Sidebar
      activePage={router.route.page}
      hasToken={auth.has_token}
      onLogout={logout}
      mobileOpen={mobileMenuOpen}
      onCloseMobile={() => (mobileMenuOpen = false)}
    />

    <div class="main-col">
      <div class="mobile-bar">
        <button
          type="button"
          class="btn-icon"
          aria-label="Open navigation"
          onclick={() => (mobileMenuOpen = true)}
        >
          <svg width="16" height="16" viewBox="0 0 16 16" fill="none" aria-hidden="true">
            <path
              d="M2.5 4.5H13.5M2.5 8H13.5M2.5 11.5H13.5"
              stroke="currentColor"
              stroke-width="1.4"
              stroke-linecap="round"
            />
          </svg>
        </button>
        <span class="mobile-brand">OpenGateway</span>
      </div>

      {#if activeLogins.length > 0 && activeLoginId === null}
        <div class="login-banner">
          <span>
            Sign-in in progress for <strong class="mono">{activeLogins[0].name}</strong>
          </span>
          <button
            type="button"
            class="btn-link"
            onclick={() => (activeLoginId = activeLogins[0].id)}
          >
            Resume
          </button>
        </div>
      {/if}

      <main class="canvas">
        {#if router.route.page === "overview"}
          <OverviewView
            {refreshNonce}
            onOpenAddAccount={() => (addAccountOpen = true)}
            onOpenCreateKey={() => (createKeyOpen = true)}
            onInspectAccount={inspectAccount}
          />
        {:else if router.route.page === "quota"}
          <QuotaView {refreshNonce} onInspectAccount={inspectAccount} />
        {:else if router.route.page === "traffic"}
          <TrafficView {refreshNonce} />
        {:else if router.route.page === "logs"}
          <LogsView
            selectedRequestId={inspectedRequestId}
            onInspectRequest={(id) => (inspectedRequestId = id)}
          />
        {:else if router.route.page === "session" && router.route.param}
          <SessionView
            sessionId={router.route.param}
            onInspectRequest={(id) => (inspectedRequestId = id)}
          />
        {:else if router.route.page === "accounts"}
          <AccountsView
            {refreshNonce}
            selectedName={inspectedAccountName}
            onOpenAddAccount={() => (addAccountOpen = true)}
            onInspectAccount={inspectAccount}
          />
        {:else if router.route.page === "models"}
          <ModelsView
            {refreshNonce}
            onInspectAccount={inspectAccount}
            onMutated={bump}
          />
        {:else if router.route.page === "keys"}
          <KeysView
            {refreshNonce}
            onOpenCreateKey={() => (createKeyOpen = true)}
            onMutated={bump}
          />
        {/if}
      </main>
    </div>
  </div>

  <CommandPalette
    open={paletteOpen}
    index={paletteIndex}
    onClose={() => (paletteOpen = false)}
  />

  <AddAccountModal
    open={addAccountOpen}
    onClose={() => (addAccountOpen = false)}
    onCreated={handleAccountCreated}
  />

  <SignInModal
    loginId={activeLoginId}
    onClose={() => {
      activeLoginId = null;
      void loadActiveLogins();
    }}
    onFinished={(res) => {
      toast.push(res.message ?? `Signed in ${res.name}`, res.warn ? "warn" : "ok");
      bump();
    }}
    onSwitchId={(next) => (activeLoginId = next)}
  />

  <CreateKeyModal
    open={createKeyOpen}
    onClose={() => (createKeyOpen = false)}
    onCreated={bump}
  />

  <RequestDrawer
    requestId={inspectedRequestId}
    onClose={() => (inspectedRequestId = null)}
    onSelectRequest={(id) => (inspectedRequestId = id)}
  />

  <AccountDrawer
    accountName={inspectedAccountName}
    onClose={closeAccountDrawer}
    onMutated={bump}
    onRenamed={handleAccountRenamed}
    onStartLogin={(id) => (activeLoginId = id)}
    onInspectRequest={(id) => {
      inspectedRequestId = id;
    }}
  />
{/if}

<Toast />
