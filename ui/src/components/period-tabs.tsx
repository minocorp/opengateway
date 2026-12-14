import type { Period } from "@/api/types";
import { Segmented } from "@/components/ui/segmented";
import { cn } from "@/lib/utils";

const OPTIONS: { value: Period; label: string }[] = [
  { value: "24h", label: "24h" },
  { value: "7d", label: "7d" },
  { value: "30d", label: "30d" },
];

export function PeriodTabs({
  value,
  onChange,
  fill,
  className,
}: {
  value: Period;
  onChange: (value: Period) => void;
  fill?: boolean;
  className?: string;
}) {
  return (
    <Segmented
      label="Period"
      value={value}
      onChange={onChange}
      options={OPTIONS}
      size={fill ? "touch" : "default"}
      className={cn(fill ? "w-full" : "w-auto [&>button]:flex-none [&>button]:px-3", className)}
    />
  );
}

export const PERIOD_SECS: Record<Period, number> = { "24h": 86_400, "7d": 604_800, "30d": 2_592_000 };
