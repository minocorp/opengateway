import type { ComponentProps } from "react";

import { cn } from "@/lib/utils";

export function TableFrame({ className, ...props }: ComponentProps<"div">) {
  return <div className={cn("overflow-x-auto rounded-xl border bg-background shadow-xs", className)} {...props} />;
}

export function Table({ className, ...props }: ComponentProps<"table">) {
  return <table className={cn("w-full border-separate border-spacing-0", className)} {...props} />;
}

export function Th({ className, align, ...props }: ComponentProps<"th"> & { align?: "right" }) {
  return (
    <th
      scope="col"
      className={cn(
        "h-[38px] border-b px-3.5 text-left text-xs font-medium whitespace-nowrap text-muted-foreground",
        align === "right" && "text-right",
        className,
      )}
      {...props}
    />
  );
}

export function Tr({ className, ...props }: ComponentProps<"tr">) {
  return <tr className={cn("group/row [&:last-child>td]:border-b-0", className)} {...props} />;
}

export function Td({ className, align, ...props }: ComponentProps<"td"> & { align?: "right" }) {
  return (
    <td
      className={cn(
        "h-[46px] border-b px-3.5 whitespace-nowrap group-hover/row:bg-muted/60 group-data-[selected=true]/row:bg-muted",
        align === "right" && "text-right",
        className,
      )}
      {...props}
    />
  );
}
