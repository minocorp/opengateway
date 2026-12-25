import { useQuery } from "@tanstack/react-query";

import { authStatus } from "@/api/queries";
import { Toaster } from "@/components/ui/sonner";

import { Login } from "./login";
import { Shell } from "./shell";

export function Root() {
  const auth = useQuery(authStatus());
  return (
    <>
      {auth.data?.authenticated ? <Shell /> : auth.data ? <Login /> : null}
      <Toaster />
    </>
  );
}
