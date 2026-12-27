import { useQuery } from "@tanstack/react-query";
import { Link, useNavigate, useSearch } from "@tanstack/react-router";
import { ArrowLeftIcon, CheckCircle2Icon, ChevronRightIcon, PlusIcon, SearchIcon, SparklesIcon, XIcon } from "lucide-react";
import { type ClipboardEvent, type FormEvent, type KeyboardEvent, type ReactNode, useEffect, useMemo, useRef, useState } from "react";

import { addAccount, cancelLogin, type NewAccount } from "@/api/actions";
import { ApiError, errorMessage } from "@/api/client";
import { accounts as accountsQuery, methods as methodsQuery } from "@/api/queries";
import type { MethodOption, ProviderGroup, ProviderId, ProviderMethods } from "@/api/types";
import { ErrorState } from "@/components/empty";
import { Page } from "@/components/page";
import { ProviderIcon } from "@/components/provider-icon";
import { useAction } from "@/components/use-action";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { cn } from "@/lib/utils";

import { SignInPanel } from "./sign-in";

const GROUPS: { id: ProviderGroup; label: string }[] = [
  { id: "subscription", label: "Subscriptions & plans" },
  { id: "api", label: "LLM APIs" },
  { id: "decision", label: "Decision models" },
  { id: "custom", label: "Self-hosted" },
];

const KEYWORDS: Partial<Record<ProviderId, string>> = {
  anthropic: "claude sonnet opus haiku oauth",
  openai: "chatgpt gpt codex o1 o3 oauth",
  copilot: "github oauth",
  devin: "windsurf cognition oauth",
  zai: "glm zhipu coding plan",
  moonshot: "kimi coding plan",
  minimax: "m plan coding",
  alibaba: "qwen dashscope model studio coding plan",
  opencode: "zen go console",
  openrouter: "router aggregator",
  deepseek: "r1 v3",
  xai: "grok",
  google: "gemini vertex",
  mistral: "codestral",
  groq: "fast inference",
  cerebras: "fast inference",
  fireworks: "fast inference",
  together: "open weights",
  typesafe: "jev decision",
  cloudflare: "workers ai clef decision",
  liquid: "d1 decision",
  perplexity: "pplx decider decision",
  custom: "ollama vllm lm studio foundry local self-hosted endpoint",
};

interface DetectedPaste {
  provider: ProviderId;
  method?: string;
  field: "secret" | "url";
  value: string;
  label: string;
}

function detectPastedCredential(raw: string): DetectedPaste | null {
  const value = raw.trim();
  if (!value || /\s/.test(value)) return null;
  if (/^https?:\/\/\S+$/i.test(value)) {
    return { provider: "custom", field: "url", value, label: "Custom endpoint URL" };
  }
  if (/^sk-ant-oat\d+-/i.test(value)) {
    return { provider: "anthropic", method: "setup-token", field: "secret", value, label: "Claude setup token" };
  }
  if (/^sk-ant-/i.test(value)) {
    return { provider: "anthropic", method: "key", field: "secret", value, label: "Anthropic API key" };
  }
  if (/^sk-or-/i.test(value)) {
    return { provider: "openrouter", method: "key", field: "secret", value, label: "OpenRouter API key" };
  }
  if (/^sk-(?:proj|svcacct)-/i.test(value)) {
    return { provider: "openai", method: "key", field: "secret", value, label: "OpenAI API key" };
  }
  if (/^gsk_/i.test(value)) {
    return { provider: "groq", method: "key", field: "secret", value, label: "Groq API key" };
  }
  if (/^xai-/i.test(value)) {
    return { provider: "xai", method: "key", field: "secret", value, label: "xAI API key" };
  }
  if (/^AIza[0-9A-Za-z_-]{20,}$/.test(value)) {
    return { provider: "google", method: "key", field: "secret", value, label: "Google Gemini API key" };
  }
  if (/^pplx-/i.test(value)) {
    return { provider: "perplexity", method: "key", field: "secret", value, label: "Perplexity API key" };
  }
  if (/^csk-/i.test(value)) {
    return { provider: "cerebras", method: "key", field: "secret", value, label: "Cerebras API key" };
  }
  if (/^fw_/i.test(value)) {
    return { provider: "fireworks", method: "key", field: "secret", value, label: "Fireworks API key" };
  }
  return null;
}

function providerCapabilities(entry: ProviderMethods): string {
  if (entry.group === "custom") return "Any compatible Messages, Responses, Chat, or Decisions endpoint";
  const hasSub = entry.methods.some((method) => method.billing === "subscription");
  const hasApi = entry.methods.some((method) => method.billing === "pay_as_you_go");
  if (hasSub && hasApi) return "Subscription & API key";
  if (hasSub) return "Subscription";
  if (entry.group === "decision") return "Decision model · API key";
  return "API key";
}

function matchesProvider(entry: ProviderMethods, needle: string): boolean {
  if (!needle) return true;
  const hay = [
    entry.title,
    entry.provider,
    KEYWORDS[entry.provider] ?? "",
    ...entry.methods.flatMap((method) => [method.label, method.hint]),
  ]
    .join(" ")
    .toLowerCase();
  return needle.split(/\s+/).every((part) => hay.includes(part));
}

export function AddAccountPage() {
  const search = useSearch({ from: "/accounts/new" });
  const navigate = useNavigate();

  const crumb = (
    <>
      <Link to="/accounts" className="hidden font-medium text-muted-foreground hover:text-foreground sm:inline">
        Accounts
      </Link>
      <span className="hidden text-muted-foreground sm:inline">/</span>
    </>
  );

  return (
    <Page
      title="Add account"
      crumb={crumb}
      className="min-h-0 max-w-none flex-1 gap-0 p-0 md:flex-row md:overflow-hidden md:p-0"
    >
      <AddAccountWorkspace
        initialProvider={search.provider}
        initialMethod={search.method}
        onCancel={() => void navigate({ to: "/accounts" })}
        onAdded={(id) => void navigate({ to: "/accounts", search: { account: id } })}
        onViewAccounts={() => void navigate({ to: "/accounts" })}
      />
    </Page>
  );
}

export function AddAccountWorkspace({
  initialProvider,
  initialMethod,
  onCancel,
  onAdded,
  onViewAccounts,
}: {
  initialProvider?: string;
  initialMethod?: string;
  onCancel?: () => void;
  onAdded: (id: string) => void;
  onViewAccounts?: () => void;
}) {
  const catalog = useQuery(methodsQuery());
  const existing = useQuery(accountsQuery());
  const [queryText, setQueryText] = useState("");
  const [provider, setProvider] = useState(initialProvider ?? "");
  const [methodKey, setMethodKey] = useState(initialMethod ?? "");
  const [name, setName] = useState("");
  const [named, setNamed] = useState(false);
  const [secret, setSecret] = useState("");
  const [url, setUrl] = useState("");
  const [api, setApi] = useState("");
  const [loginId, setLoginId] = useState<string | null>(null);
  const [connectedName, setConnectedName] = useState<string | null>(null);
  const [detected, setDetected] = useState<string | null>(null);
  const [mobilePane, setMobilePane] = useState<"list" | "form">(initialProvider ? "form" : "list");

  const stayAfterAdd = useRef(false);
  const searchRef = useRef<HTMLInputElement>(null);
  const secretRef = useRef<HTMLInputElement>(null);
  const urlRef = useRef<HTMLInputElement>(null);
  const nameRef = useRef<HTMLInputElement>(null);
  const itemRefs = useRef<Map<string, HTMLButtonElement>>(new Map());

  const providers = catalog.data?.providers ?? [];

  const counts = useMemo(() => {
    const map = new Map<string, number>();
    for (const account of existing.data?.accounts ?? []) {
      map.set(account.provider, (map.get(account.provider) ?? 0) + 1);
    }
    return map;
  }, [existing.data]);

  const grouped = useMemo(() => {
    const needle = queryText.trim().toLowerCase();
    return GROUPS.map((group) => ({
      ...group,
      items: providers.filter((entry) => entry.group === group.id && matchesProvider(entry, needle)),
    })).filter((group) => group.items.length > 0);
  }, [providers, queryText]);

  const visibleProviders = useMemo(() => grouped.flatMap((group) => group.items), [grouped]);

  const current =
    providers.find((entry) => entry.provider === provider) ??
    visibleProviders[0] ??
    providers[0];
  const method: MethodOption | undefined =
    current?.methods.find((entry) => entry.method === methodKey) ?? current?.methods[0];

  useEffect(() => {
    if (initialProvider) {
      setProvider(initialProvider);
      setMethodKey(initialMethod ?? "");
      setMobilePane("form");
    }
  }, [initialProvider, initialMethod]);

  useEffect(() => {
    if (method && !named) setName(method.default_name);
  }, [method, named]);

  useEffect(() => {
    const first = catalog.data?.apis[0];
    if (first && !api) setApi(first.id);
  }, [catalog.data, api]);

  useEffect(() => {
    if (!current || initialProvider) return;
    if (window.matchMedia("(min-width: 768px)").matches) {
      searchRef.current?.focus();
    }
  }, [current?.provider === undefined, initialProvider]);

  const cancelPendingLogin = () => {
    if (loginId) {
      void cancelLogin(loginId).catch(() => undefined);
      setLoginId(null);
    }
  };

  const selectProvider = (nextProvider: ProviderId, nextMethod = "", openForm = true) => {
    cancelPendingLogin();
    create.reset();
    setProvider(nextProvider);
    setMethodKey(nextMethod);
    setSecret("");
    setUrl("");
    setNamed(false);
    setDetected(null);
    setConnectedName(null);
    if (openForm) setMobilePane("form");
  };

  const focusPrimaryField = (targetMethod?: MethodOption) => {
    requestAnimationFrame(() => {
      const active = targetMethod ?? method;
      if (active?.custom) {
        urlRef.current?.focus();
      } else if (active?.secret_label) {
        secretRef.current?.focus();
      } else {
        nameRef.current?.focus();
      }
    });
  };

  const applyDetected = (match: DetectedPaste) => {
    cancelPendingLogin();
    create.reset();
    setQueryText("");
    setProvider(match.provider);
    setMethodKey(match.method ?? "");
    setNamed(false);
    setConnectedName(null);
    setDetected(`Detected ${match.label}`);
    if (match.field === "url") {
      setUrl(match.value);
      setSecret("");
    } else {
      setSecret(match.value);
      setUrl("");
    }
    setMobilePane("form");
    requestAnimationFrame(() => nameRef.current?.focus());
  };

  const onSearchPaste = (event: ClipboardEvent<HTMLInputElement>) => {
    const pasted = event.clipboardData.getData("text");
    const match = detectPastedCredential(pasted);
    if (!match) return;
    event.preventDefault();
    applyDetected(match);
  };

  const onSearchChange = (value: string) => {
    const match = detectPastedCredential(value);
    if (match) {
      applyDetected(match);
      return;
    }
    setQueryText(value);
    const needle = value.trim().toLowerCase();
    if (!needle) return;
    const first = providers.find((entry) => matchesProvider(entry, needle));
    if (first && first.provider !== current?.provider) {
      selectProvider(first.provider, "", false);
    }
  };

  const onSearchKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (!visibleProviders.length) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const index = visibleProviders.findIndex((entry) => entry.provider === current?.provider);
      const delta = event.key === "ArrowDown" ? 1 : -1;
      const nextIndex = index < 0 ? 0 : (index + delta + visibleProviders.length) % visibleProviders.length;
      const next = visibleProviders[nextIndex];
      if (next) {
        selectProvider(next.provider, "", false);
        itemRefs.current.get(next.provider)?.scrollIntoView({ block: "nearest" });
      }
    } else if (event.key === "Enter") {
      event.preventDefault();
      setMobilePane("form");
      focusPrimaryField();
    }
  };

  const create = useAction(addAccount, {
    failure: "Could not add the account",
    invalidate: [["accounts"], ["overview"], ["models"], ["accounts", "methods"]],
    onSuccess: (result) => {
      if (result.status === "login") {
        setLoginId(result.login_id);
        return;
      }
      if (stayAfterAdd.current) {
        stayAfterAdd.current = false;
        setSecret("");
        setUrl("");
        setNamed(false);
        setDetected(null);
        focusPrimaryField();
      } else {
        onAdded(result.id);
      }
    },
  });

  const submitWith = (stay: boolean) => {
    if (!current || !method) return;
    stayAfterAdd.current = stay;
    const body: NewAccount = { provider: current.provider, method: method.method, name: name.trim() };
    if (method.secret_label) body.secret = secret.trim();
    if (method.custom) {
      body.url = url.trim();
      body.api = api;
    }
    create.mutate(body);
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    submitWith(false);
  };

  const fieldError = create.error instanceof ApiError ? create.error : null;
  const ready = Boolean(
    method &&
      name.trim() &&
      (!method.secret_label || method.custom || secret.trim()) &&
      (!method.custom || url.trim()),
  );

  if (catalog.isError && !catalog.data) {
    return (
      <div className="flex flex-1 items-center justify-center p-6">
        <ErrorState message={errorMessage(catalog.error, "Could not load providers")} onRetry={() => void catalog.refetch()} />
      </div>
    );
  }

  if (!current || !method) {
    return (
      <div className="flex flex-1 flex-col gap-4 p-4 md:flex-row md:p-6">
        <Skeleton className="h-64 w-full md:h-full md:w-[300px]" />
        <Skeleton className="h-96 flex-1" />
      </div>
    );
  }

  const currentCount = counts.get(current.provider) ?? 0;

  return (
    <div className="flex min-h-0 flex-1 flex-col md:flex-row md:overflow-hidden">
      <aside
        aria-label="Providers"
        className={cn(
          "flex min-h-0 flex-col border-border md:w-[300px] md:shrink-0 md:border-r lg:w-[320px]",
          mobilePane === "form" ? "hidden md:flex" : "flex flex-1 md:flex-none",
        )}
      >
        <div className="shrink-0 border-b p-3">
          <div className="relative">
            <SearchIcon className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground" />
            <Input
              ref={searchRef}
              value={queryText}
              onChange={(event) => onSearchChange(event.target.value)}
              onPaste={onSearchPaste}
              onKeyDown={onSearchKeyDown}
              placeholder="Search providers or paste key / URL"
              aria-label="Search providers or paste key or URL"
              className="h-9 pr-8 pl-8 md:h-8"
            />
            {queryText ? (
              <button
                type="button"
                aria-label="Clear search"
                onClick={() => {
                  setQueryText("");
                  searchRef.current?.focus();
                }}
                className="absolute top-1/2 right-2 -translate-y-1/2 rounded p-0.5 text-muted-foreground hover:text-foreground"
              >
                <XIcon className="size-3.5" />
              </button>
            ) : null}
          </div>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto p-2">
          {grouped.length === 0 ? (
            <div className="flex flex-col items-center gap-2 px-3 py-10 text-center">
              <p className="text-muted-foreground">No matching providers</p>
              <Button
                variant="outline"
                size="sm"
                onClick={() => {
                  setQueryText("");
                  selectProvider("custom");
                }}
              >
                Use Custom endpoint
              </Button>
            </div>
          ) : (
            <div className="flex flex-col gap-3">
              {grouped.map((group) => (
                <div key={group.id} className="flex flex-col gap-0.5">
                  <div className="px-2.5 pt-1 pb-1 text-[11px] font-medium tracking-wide text-muted-foreground uppercase">
                    {group.label}
                  </div>
                  {group.items.map((entry) => {
                    const active = entry.provider === current.provider;
                    const count = counts.get(entry.provider) ?? 0;
                    return (
                      <button
                        key={entry.provider}
                        ref={(node) => {
                          if (node) itemRefs.current.set(entry.provider, node);
                          else itemRefs.current.delete(entry.provider);
                        }}
                        type="button"
                        aria-current={active ? "true" : undefined}
                        onClick={() => {
                          selectProvider(entry.provider);
                          focusPrimaryField(entry.methods[0]);
                        }}
                        className={cn(
                          "flex h-10 w-full items-center gap-2.5 rounded-lg px-2.5 text-left transition-colors md:h-9",
                          active
                            ? "bg-sidebar-accent font-medium text-foreground"
                            : "text-subtle-foreground hover:bg-muted/70 hover:text-foreground",
                        )}
                      >
                        <ProviderIcon provider={entry.provider} />
                        <span className="min-w-0 flex-1 truncate">{entry.title}</span>
                        {count > 0 ? (
                          <span className="inline-flex h-5 min-w-5 shrink-0 items-center justify-center rounded-full bg-muted px-1.5 text-[11px] font-medium text-muted-foreground">
                            {count}
                          </span>
                        ) : null}
                        <ChevronRightIcon className="size-3.5 shrink-0 text-muted-foreground md:hidden" />
                      </button>
                    );
                  })}
                </div>
              ))}
            </div>
          )}
        </div>
      </aside>

      <section
        aria-label="Account setup"
        className={cn(
          "min-h-0 flex-1 overflow-y-auto",
          mobilePane === "list" ? "hidden md:block" : "block",
        )}
      >
        <div className="mx-auto flex w-full max-w-[540px] flex-col gap-6 px-4 py-5 md:px-10 md:py-8">
          <button
            type="button"
            onClick={() => {
              cancelPendingLogin();
              setMobilePane("list");
            }}
            className="-ml-1 inline-flex w-fit items-center gap-1.5 rounded-md px-1 py-1 text-xs font-medium text-muted-foreground hover:text-foreground md:hidden"
          >
            <ArrowLeftIcon className="size-3.5" />
            All providers
          </button>

          <div className="flex items-center gap-3.5">
            <div className="flex size-10 shrink-0 items-center justify-center rounded-xl border bg-muted/40">
              <ProviderIcon provider={current.provider} className="size-5" />
            </div>
            <div className="min-w-0">
              <h2 className="truncate text-base font-semibold">{current.title}</h2>
              <p className="text-xs text-muted-foreground">
                {providerCapabilities(current)}
                {currentCount > 0 ? ` · ${currentCount} connected` : ""}
              </p>
            </div>
          </div>

          {detected ? (
            <div className="flex items-center gap-2 rounded-lg border bg-muted/50 px-3 py-2 text-xs text-subtle-foreground">
              <SparklesIcon className="size-3.5 shrink-0 text-foreground" />
              <span>{detected}</span>
              <button
                type="button"
                aria-label="Dismiss detection notice"
                onClick={() => setDetected(null)}
                className="ml-auto text-muted-foreground hover:text-foreground"
              >
                <XIcon className="size-3.5" />
              </button>
            </div>
          ) : null}

          {loginId !== null ? (
            <SignInPanel
              loginId={loginId}
              onLoginId={setLoginId}
              onDone={(state) => {
                setConnectedName(state.name);
                setNamed(false);
              }}
            />
          ) : connectedName !== null ? (
            <div className="flex flex-col gap-4 rounded-xl border bg-card p-5">
              <div className="flex items-start gap-3">
                <CheckCircle2Icon className="mt-0.5 size-5 shrink-0 text-ok" />
                <div className="flex flex-col gap-1">
                  <span className="font-semibold">Connected {connectedName}</span>
                  <span className="text-xs text-muted-foreground">
                    Your {current.title} account is ready to serve requests.
                  </span>
                </div>
              </div>
              <div className="flex flex-wrap items-center justify-end gap-2 border-t pt-4">
                <Button
                  variant="outline"
                  onClick={() => {
                    setConnectedName(null);
                    setNamed(false);
                  }}
                >
                  <PlusIcon />
                  Add another
                </Button>
                {onViewAccounts ? <Button onClick={onViewAccounts}>View accounts</Button> : null}
              </div>
            </div>
          ) : (
            <form onSubmit={submit} className="flex flex-col gap-5">
              {current.methods.length > 1 ? (
                <fieldset className="flex flex-col">
                  <legend className="mb-2 font-medium">Method</legend>
                  <div className="overflow-hidden rounded-[10px] border">
                    {current.methods.map((entry) => (
                      <label
                        key={entry.method}
                        className="flex cursor-pointer items-center gap-3 border-t px-3.5 py-3 first:border-t-0 hover:bg-muted/40 has-[:checked]:bg-muted/60"
                      >
                        <input
                          type="radio"
                          name="method"
                          value={entry.method}
                          checked={entry.method === method.method}
                          onChange={() => {
                            create.reset();
                            setMethodKey(entry.method);
                            setNamed(false);
                            setDetected(null);
                          }}
                          className="size-4 accent-foreground"
                        />
                        <span className="flex min-w-0 flex-1 flex-col">
                          <span className="font-medium">{entry.label}</span>
                          {entry.hint ? <span className="text-xs text-muted-foreground">{entry.hint}</span> : null}
                        </span>
                        <span className="shrink-0 text-[11px] text-muted-foreground">
                          {entry.billing === "subscription" ? "Subscription" : "Pay as you go"}
                        </span>
                      </label>
                    ))}
                  </div>
                </fieldset>
              ) : null}

              {method.custom ? (
                <>
                  <Field
                    id="account-url"
                    label="Base URL"
                    error={fieldError?.field === "url" ? fieldError.message : undefined}
                  >
                    <Input
                      ref={urlRef}
                      id="account-url"
                      inputMode="url"
                      placeholder="https:// or http://localhost:11434"
                      value={url}
                      onChange={(event) => setUrl(event.target.value)}
                      className="font-mono text-xs"
                    />
                  </Field>
                  <Field
                    id="account-api"
                    label="API"
                    error={fieldError?.field === "api" ? fieldError.message : undefined}
                  >
                    <Select
                      label="API"
                      value={api}
                      onChange={setApi}
                      options={(catalog.data?.apis ?? []).map((entry) => ({ value: entry.id, label: entry.label }))}
                      className="h-9 w-full"
                    />
                  </Field>
                </>
              ) : null}

              {method.secret_label ? (
                <Field
                  id="account-secret"
                  label={method.secret_label}
                  hint={method.secret_hint}
                  error={fieldError?.field === "secret" ? fieldError.message : undefined}
                >
                  <Input
                    ref={secretRef}
                    id="account-secret"
                    type="password"
                    autoComplete="off"
                    value={secret}
                    onChange={(event) => setSecret(event.target.value)}
                    className="font-mono text-xs"
                  />
                </Field>
              ) : null}

              <Field
                id="account-name"
                label="Account name"
                error={fieldError?.field === "name" ? fieldError.message : undefined}
              >
                <Input
                  ref={nameRef}
                  id="account-name"
                  value={name}
                  onChange={(event) => {
                    setNamed(true);
                    setName(event.target.value);
                  }}
                />
              </Field>

              <div className="flex flex-wrap items-center justify-end gap-2 border-t pt-5">
                {onCancel ? (
                  <Button variant="ghost" onClick={onCancel} className="mr-auto">
                    Cancel
                  </Button>
                ) : null}
                {!method.flow ? (
                  <Button
                    variant="outline"
                    disabled={!ready || create.isPending}
                    onClick={() => submitWith(true)}
                  >
                    Add &amp; add another
                  </Button>
                ) : null}
                <Button type="submit" disabled={!ready || create.isPending}>
                  {method.flow ? "Continue to sign in" : "Add account"}
                </Button>
              </div>
            </form>
          )}
        </div>
      </section>
    </div>
  );
}

function Field({
  id,
  label,
  hint,
  error,
  children,
}: {
  id: string;
  label: string;
  hint?: string;
  error?: string;
  children: ReactNode;
}) {
  return (
    <div className="flex flex-col gap-1.5">
      <Label htmlFor={id}>{label}</Label>
      {children}
      {error ? <p className="text-xs text-bad">{error}</p> : hint ? <p className="text-xs text-muted-foreground">{hint}</p> : null}
    </div>
  );
}
