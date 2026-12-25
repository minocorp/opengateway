import { BoxIcon, ChartLineIcon, KeyRoundIcon, LayoutGridIcon, type LucideIcon, TextIcon, UsersIcon } from "lucide-react";

export interface NavItem {
  to: "/" | "/traffic" | "/logs" | "/accounts" | "/models" | "/keys";
  label: string;
  icon: LucideIcon;
}

export const NAV: { group: string; items: NavItem[] }[] = [
  {
    group: "Monitor",
    items: [
      { to: "/", label: "Overview", icon: LayoutGridIcon },
      { to: "/traffic", label: "Traffic", icon: ChartLineIcon },
      { to: "/logs", label: "Logs", icon: TextIcon },
    ],
  },
  {
    group: "Manage",
    items: [
      { to: "/accounts", label: "Accounts", icon: UsersIcon },
      { to: "/models", label: "Models", icon: BoxIcon },
      { to: "/keys", label: "Keys", icon: KeyRoundIcon },
    ],
  },
];
