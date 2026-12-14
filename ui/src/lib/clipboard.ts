import { toast } from "sonner";

function legacyCopy(text: string): boolean {
  const area = document.createElement("textarea");
  area.value = text;
  area.setAttribute("readonly", "");
  area.style.position = "fixed";
  area.style.opacity = "0";
  document.body.append(area);
  area.select();
  const ok = document.execCommand("copy");
  area.remove();
  return ok;
}

export async function copy(text: string, label = "Copied") {
  let ok = false;
  if (window.isSecureContext && navigator.clipboard) {
    ok = await navigator.clipboard.writeText(text).then(
      () => true,
      () => false,
    );
  }
  if (!ok) ok = legacyCopy(text);
  if (ok) toast.success(label);
  else toast.error("Copy failed");
}
