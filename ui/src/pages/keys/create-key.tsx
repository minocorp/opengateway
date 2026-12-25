import { CopyIcon } from "lucide-react";
import { type FormEvent, useState } from "react";

import { createKey, finishIssued } from "@/api/actions";
import type { IssuedKey } from "@/api/types";
import { useAction } from "@/components/use-action";
import { Button } from "@/components/ui/button";
import { Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Segmented } from "@/components/ui/segmented";
import { copy } from "@/lib/clipboard";

export function CreateKeyDialog({ open, onOpenChange, origin }: { open: boolean; onOpenChange: (open: boolean) => void; origin: string }) {
  const [name, setName] = useState("");
  const [url, setUrl] = useState("");
  const [issued, setIssued] = useState<IssuedKey | null>(null);
  const [client, setClient] = useState("");
  const create = useAction(({ name, url }: { name: string; url: string }) => createKey(name, url), {
    failure: "Could not create the key",
    invalidate: [["keys"]],
    onSuccess: (key) => {
      setIssued(key);
      setClient(key.snippets[0]?.client ?? "");
    },
  });
  const close = () => {
    if (issued) void finishIssued(issued.id).catch(() => undefined);
    setIssued(null);
    setName("");
    setUrl("");
    onOpenChange(false);
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (name.trim()) create.mutate({ name: name.trim(), url: url.trim() });
  };
  const snippet = issued?.snippets.find((entry) => entry.client === client) ?? issued?.snippets[0];
  return (
    <Dialog open={open} onOpenChange={(next) => !next && close()}>
      <DialogContent className="max-w-[600px]" onInteractOutside={(event) => issued && event.preventDefault()}>
        {issued ? (
          <>
            <DialogHeader>Key created</DialogHeader>
            <DialogBody>
              <div className="flex flex-col gap-2">
                <span className="font-medium">{issued.name}</span>
                <div className="flex gap-2">
                  <Input readOnly value={issued.key} aria-label="New key" className="bg-muted font-mono text-xs" onFocus={(event) => event.target.select()} />
                  <Button variant="outline" className="h-9" onClick={() => void copy(issued.key, "Key copied")}>
                    <CopyIcon />
                    Copy
                  </Button>
                </div>
                <span className="text-xs text-warn">Shown once.</span>
              </div>
              {snippet ? (
                <div className="flex flex-col gap-2.5">
                  <Segmented
                    label="Client"
                    value={snippet.client}
                    onChange={setClient}
                    className="[&>button]:h-8 md:[&>button]:h-7"
                    options={issued.snippets.map((entry) => ({ value: entry.client, label: entry.client }))}
                  />
                  {snippet.parts.map((part) => (
                    <div key={part.place} className="overflow-hidden rounded-[10px] border">
                      <div className="flex h-9 items-center border-b bg-muted pr-1.5 pl-3">
                        <span className="truncate font-mono text-xs text-subtle-foreground">{part.place}</span>
                        <Button variant="ghost" size="icon-sm" className="ml-auto" aria-label="Copy snippet" onClick={() => void copy(part.body, "Snippet copied")}>
                          <CopyIcon />
                        </Button>
                      </div>
                      <pre className="max-h-64 overflow-auto px-3.5 py-3 font-mono text-xs leading-relaxed">{part.body}</pre>
                    </div>
                  ))}
                </div>
              ) : null}
            </DialogBody>
            <DialogFooter>
              <Button onClick={close}>Done</Button>
            </DialogFooter>
          </>
        ) : (
          <form onSubmit={submit} className="flex min-h-0 flex-col">
            <DialogHeader>Create key</DialogHeader>
            <DialogBody>
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="key-name">Name</Label>
                <Input id="key-name" autoFocus value={name} onChange={(event) => setName(event.target.value)} />
              </div>
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="key-url">Gateway URL</Label>
                <Input id="key-url" inputMode="url" placeholder={origin} value={url} onChange={(event) => setUrl(event.target.value)} className="font-mono text-xs" />
              </div>
            </DialogBody>
            <DialogFooter>
              <Button variant="ghost" onClick={close}>
                Cancel
              </Button>
              <Button type="submit" disabled={create.isPending || !name.trim()}>
                Create key
              </Button>
            </DialogFooter>
          </form>
        )}
      </DialogContent>
    </Dialog>
  );
}
