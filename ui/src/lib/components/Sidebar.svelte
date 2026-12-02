<script lang="ts">
  import { router, type PageId } from "../router.svelte";
  import { theme } from "../theme.svelte";

  interface Props {
    activePage: PageId;
    hasToken: boolean;
    onLogout: () => void;
    mobileOpen: boolean;
    onCloseMobile: () => void;
  }

  let { activePage, hasToken, onLogout, mobileOpen, onCloseMobile }: Props = $props();

  const ITEMS: { id: PageId; label: string; path: string }[] = [
    { id: "overview", label: "Overview", path: "/overview" },
    { id: "quota", label: "Quota", path: "/quota" },
    { id: "traffic", label: "Traffic", path: "/traffic" },
    { id: "logs", label: "Logs", path: "/logs" },
    { id: "accounts", label: "Accounts", path: "/accounts" },
    { id: "models", label: "Models", path: "/models" },
    { id: "keys", label: "Keys", path: "/keys" },
  ];

  function isActive(id: PageId): boolean {
    if (activePage === "session" && id === "logs") return true;
    return activePage === id;
  }

  function navigate(e: MouseEvent, path: string) {
    if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button !== 0) return;
    e.preventDefault();
    router.go(path);
    onCloseMobile();
  }
</script>

{#if mobileOpen}
  <button
    type="button"
    class="rail-backdrop"
    aria-label="Close navigation"
    onclick={onCloseMobile}
  ></button>
{/if}

<aside class="rail" class:open={mobileOpen}>
  <a
    class="brand"
    href={router.href("/overview")}
    onclick={(e) => navigate(e, "/overview")}
  >
    OpenGateway
  </a>

  <nav class="nav" aria-label="Main">
    {#each ITEMS as item}
      <a
        href={router.href(item.path)}
        class="nav-item"
        class:active={isActive(item.id)}
        aria-current={isActive(item.id) ? "page" : undefined}
        onclick={(e) => navigate(e, item.path)}
      >
        {item.label}
      </a>
    {/each}
  </nav>

  <div class="rail-foot">
    <button
      type="button"
      class="rail-btn"
      onclick={() => theme.toggle()}
    >
      {theme.current === "dark" ? "Light mode" : "Dark mode"}
    </button>
    {#if hasToken}
      <button type="button" class="rail-btn" onclick={onLogout}>
        Sign out
      </button>
    {/if}
  </div>
</aside>
