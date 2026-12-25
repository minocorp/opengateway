import { Toaster as Sonner } from "sonner";

import { useTheme } from "@/lib/theme";

export function Toaster() {
  const theme = useTheme();
  return (
    <Sonner
      theme={theme}
      position="bottom-right"
      toastOptions={{
        className: "!rounded-xl !border !border-border !bg-popover !text-popover-foreground !shadow-lg !text-[13px]",
      }}
    />
  );
}
