import { CheckIcon, PlusIcon, XIcon } from "lucide-react";
import { Popover } from "radix-ui";
import { useState } from "react";

import { Command, CommandEmpty, CommandItem, CommandList } from "@/components/ui/command";
import { Command as CommandPrimitive } from "cmdk";
import { cn } from "@/lib/utils";

export function Facet({
  label,
  value,
  options,
  onChange,
}: {
  label: string;
  value: string | undefined;
  options: { value: string; label: string }[];
  onChange: (value: string | undefined) => void;
}) {
  const [open, setOpen] = useState(false);
  const selected = options.find((option) => option.value === value);
  return (
    <div
      className={cn(
        "inline-flex h-9 shrink-0 items-center rounded-full border bg-background font-medium md:h-8 md:rounded-md",
        value ? "border-solid shadow-xs" : "border-dashed text-subtle-foreground",
      )}
    >
      <Popover.Root open={open} onOpenChange={setOpen}>
        <Popover.Trigger className="inline-flex h-full items-center gap-1.5 rounded-[inherit] px-2.5 outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50">
          {value ? null : <PlusIcon className="size-3.5" />}
          {label}
          {value ? (
            <>
              <span aria-hidden className="h-4 w-px bg-border" />
              <span className="max-w-40 truncate font-normal">{selected?.label ?? value}</span>
            </>
          ) : null}
        </Popover.Trigger>
        <Popover.Portal>
          <Popover.Content
            align="start"
            sideOffset={4}
            className="z-50 w-60 overflow-hidden rounded-lg border bg-popover shadow-lg data-[state=open]:animate-in data-[state=open]:fade-in-0"
          >
            <Command>
              {options.length > 7 ? (
                <CommandPrimitive.Input
                  placeholder={label}
                  className="h-10 w-full border-b bg-transparent px-3 outline-none placeholder:text-muted-foreground"
                />
              ) : null}
              <CommandList className="max-h-72 p-1">
                <CommandEmpty>No results</CommandEmpty>
                {options.map((option) => (
                  <CommandItem
                    key={option.value}
                    value={option.label}
                    onSelect={() => {
                      onChange(option.value === value ? undefined : option.value);
                      setOpen(false);
                    }}
                    className="h-8 text-foreground"
                  >
                    <CheckIcon className={cn("size-4", option.value === value ? "opacity-100" : "opacity-0")} />
                    <span className="truncate">{option.label}</span>
                  </CommandItem>
                ))}
              </CommandList>
            </Command>
          </Popover.Content>
        </Popover.Portal>
      </Popover.Root>
      {value ? (
        <button
          type="button"
          aria-label={`Clear ${label}`}
          onClick={() => onChange(undefined)}
          className="mr-1 inline-flex size-6 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground"
        >
          <XIcon className="size-3.5" />
        </button>
      ) : null}
    </div>
  );
}
