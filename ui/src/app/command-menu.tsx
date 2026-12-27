import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { BoxIcon, KeyRoundIcon, PlusIcon } from "lucide-react";
import { Dialog as DialogPrimitive } from "radix-ui";

import { accounts, keys, methods, models } from "@/api/queries";
import { ProviderIcon } from "@/components/provider-icon";
import { Command, CommandEmpty, CommandGroup, CommandInput, CommandItem, CommandList } from "@/components/ui/command";

import { NAV } from "./nav";

export function CommandMenu({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const navigate = useNavigate();
  const accountList = useQuery({ ...accounts(), enabled: open }).data?.accounts ?? [];
  const modelList = useQuery({ ...models(), enabled: open }).data?.rows ?? [];
  const keyList = useQuery({ ...keys(), enabled: open }).data?.rows ?? [];
  const providerList = useQuery({ ...methods(), enabled: open }).data?.providers ?? [];
  const go = (action: () => Promise<void>) => {
    onOpenChange(false);
    void action();
  };
  return (
    <DialogPrimitive.Root open={open} onOpenChange={onOpenChange}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="fixed inset-0 z-50 bg-scrim data-[state=open]:animate-in data-[state=open]:fade-in-0" />
        <DialogPrimitive.Content
          aria-describedby={undefined}
          className="fixed top-[max(16px,12vh)] left-1/2 z-50 w-[calc(100%-32px)] max-w-[600px] -translate-x-1/2 overflow-hidden rounded-2xl border bg-popover shadow-2xl outline-none data-[state=open]:animate-in data-[state=open]:fade-in-0 data-[state=open]:zoom-in-[0.98]"
        >
          <DialogPrimitive.Title className="sr-only">Search</DialogPrimitive.Title>
          <Command loop>
            <CommandInput placeholder="Search" />
            <CommandList>
              <CommandEmpty>No results</CommandEmpty>
              <CommandGroup heading="Pages">
                {NAV.flatMap((section) => section.items).map((item) => (
                  <CommandItem key={item.to} value={`page ${item.label}`} onSelect={() => go(() => navigate({ to: item.to }))}>
                    <item.icon />
                    <span className="text-foreground">{item.label}</span>
                  </CommandItem>
                ))}
                <CommandItem value="add account new provider" onSelect={() => go(() => navigate({ to: "/accounts/new" }))}>
                  <PlusIcon />
                  <span className="text-foreground">Add account</span>
                </CommandItem>
              </CommandGroup>
              {accountList.length ? (
                <CommandGroup heading="Accounts">
                  {accountList.map((account) => (
                    <CommandItem
                      key={account.id}
                      value={`account ${account.name} ${account.provider_title}`}
                      onSelect={() => go(() => navigate({ to: "/accounts", search: { account: account.id } }))}
                    >
                      <ProviderIcon provider={account.provider} />
                      <span className="text-foreground">{account.name}</span>
                      <span className="ml-auto text-xs text-muted-foreground">{account.provider_title}</span>
                    </CommandItem>
                  ))}
                </CommandGroup>
              ) : null}
              {modelList.length ? (
                <CommandGroup heading="Models">
                  {modelList.map((model) => (
                    <CommandItem
                      key={model.id}
                      value={`model ${model.id}`}
                      onSelect={() => go(() => navigate({ to: "/models", search: { q: model.id } }))}
                    >
                      <BoxIcon />
                      <span className="text-foreground">{model.id}</span>
                    </CommandItem>
                  ))}
                </CommandGroup>
              ) : null}
              {keyList.length ? (
                <CommandGroup heading="Keys">
                  {keyList.map((key) => (
                    <CommandItem
                      key={key.id}
                      value={`key ${key.name}`}
                      onSelect={() => go(() => navigate({ to: "/logs", search: { key: key.name } }))}
                    >
                      <KeyRoundIcon />
                      <span className="text-foreground">{key.name}</span>
                    </CommandItem>
                  ))}
                </CommandGroup>
              ) : null}
              {providerList.length ? (
                <CommandGroup heading="Add account">
                  {providerList.map((entry) => (
                    <CommandItem
                      key={entry.provider}
                      value={`add account provider ${entry.title} ${entry.provider}`}
                      onSelect={() => go(() => navigate({ to: "/accounts/new", search: { provider: entry.provider } }))}
                    >
                      <ProviderIcon provider={entry.provider} />
                      <span className="text-foreground">Add {entry.title}</span>
                    </CommandItem>
                  ))}
                </CommandGroup>
              ) : null}
            </CommandList>
          </Command>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
