import type { LucideIcon } from "lucide-react";
import type { ReactNode } from "react";

export function Empty({ icon: Icon, title, children }: { icon: LucideIcon; title: string; children?: ReactNode }) {
  return (
    <div className="flex flex-col items-center justify-center gap-3.5 px-6 py-20 text-center">
      <div className="flex size-12 items-center justify-center rounded-xl border text-subtle-foreground shadow-xs">
        <Icon className="size-5" />
      </div>
      <h2 className="text-base font-semibold">{title}</h2>
      {children}
    </div>
  );
}

export function ErrorState({ message, onRetry }: { message: string; onRetry?: () => void }) {
  return (
    <div className="flex flex-col items-center gap-3 rounded-xl border border-dashed px-6 py-12 text-center">
      <p className="text-subtle-foreground">{message}</p>
      {onRetry ? (
        <button type="button" onClick={onRetry} className="font-medium text-link hover:underline">
          Try again
        </button>
      ) : null}
    </div>
  );
}
