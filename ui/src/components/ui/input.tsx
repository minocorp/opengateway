import type { ComponentProps } from "react";

import { cn } from "@/lib/utils";

export function Input({ className, autoComplete = "off", ...props }: ComponentProps<"input">) {
  const ignore = autoComplete === "off" ? true : undefined;
  return (
    <input
      data-slot="input"
      autoComplete={autoComplete}
      data-1p-ignore={ignore}
      data-lpignore={ignore}
      data-bwignore={ignore}
      className={cn(
        "h-9 w-full min-w-0 rounded-md border bg-background px-2.5 shadow-xs outline-none transition-[color,box-shadow] placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/30 disabled:opacity-50 aria-invalid:border-bad",
        className,
      )}
      {...props}
    />
  );
}
