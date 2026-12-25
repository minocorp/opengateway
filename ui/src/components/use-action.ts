import { useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { errorMessage } from "@/api/client";

export function useAction<Input, Output extends { message?: string; warn?: boolean } | unknown>(
  run: (input: Input) => Promise<Output>,
  options: { failure: string; invalidate?: string[][]; onSuccess?: (output: Output, input: Input) => void },
) {
  const client = useQueryClient();
  return useMutation({
    mutationFn: run,
    onSuccess: async (output, input) => {
      const result = output as { message?: string; warn?: boolean } | null;
      if (result?.message) {
        if (result.warn) toast.warning(result.message);
        else toast.success(result.message);
      }
      await Promise.all((options.invalidate ?? []).map((queryKey) => client.invalidateQueries({ queryKey })));
      options.onSuccess?.(output, input);
    },
    onError: (failure) => {
      toast.error(errorMessage(failure, options.failure));
    },
  });
}
