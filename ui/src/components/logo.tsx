import { cn } from "@/lib/utils";
import logo from "@/logo.svg";

export function Logo({ className }: { className?: string }) {
  return <span aria-hidden className={cn("inline-block shrink-0 bg-current", className)} style={{ mask: `url("${logo}") center / contain no-repeat` }} />;
}
