import { XIcon } from "lucide-react";
import { Dialog as SheetPrimitive } from "radix-ui";
import type { ComponentProps, ReactNode } from "react";

import { cn } from "@/lib/utils";

export const Sheet = SheetPrimitive.Root;

export function SheetContent({
  className,
  children,
  side = "right",
  ...props
}: ComponentProps<typeof SheetPrimitive.Content> & { side?: "right" | "left" }) {
  return (
    <SheetPrimitive.Portal>
      <SheetPrimitive.Overlay className="fixed inset-0 z-50 bg-scrim data-[state=open]:animate-in data-[state=open]:fade-in-0 data-[state=closed]:animate-out data-[state=closed]:fade-out-0" />
      <SheetPrimitive.Content
        aria-describedby={undefined}
        className={cn(
          "fixed inset-y-0 z-50 flex flex-col bg-background shadow-2xl outline-none data-[state=open]:animate-in data-[state=open]:duration-200 data-[state=closed]:animate-out data-[state=closed]:duration-150",
          side === "right"
            ? "right-0 w-full border-l sm:w-[480px] data-[state=open]:slide-in-from-right data-[state=closed]:slide-out-to-right"
            : "left-0 w-[300px] max-w-[85vw] bg-sidebar data-[state=open]:slide-in-from-left data-[state=closed]:slide-out-to-left",
          className,
        )}
        {...props}
      >
        {children}
      </SheetPrimitive.Content>
    </SheetPrimitive.Portal>
  );
}

export function SheetHeader({ children, title }: { children?: ReactNode; title: ReactNode }) {
  return (
    <div className="flex min-h-14 shrink-0 items-center gap-2.5 border-b pr-3 pl-5">
      <SheetPrimitive.Title className="min-w-0 truncate text-[15px] font-semibold">{title}</SheetPrimitive.Title>
      {children}
      <SheetPrimitive.Close
        aria-label="Close"
        className="ml-auto inline-flex size-9 shrink-0 items-center justify-center rounded-md text-subtle-foreground outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50"
      >
        <XIcon className="size-4" />
      </SheetPrimitive.Close>
    </div>
  );
}

export function SheetBody({ className, ...props }: ComponentProps<"div">) {
  return <div className={cn("flex flex-1 flex-col gap-6 overflow-y-auto p-5", className)} {...props} />;
}

export function SheetFooter({ className, ...props }: ComponentProps<"div">) {
  return (
    <div
      className={cn("flex shrink-0 flex-wrap gap-2 border-t px-5 py-3.5 pb-[max(14px,env(safe-area-inset-bottom))]", className)}
      {...props}
    />
  );
}

export const SheetTitle = SheetPrimitive.Title;
