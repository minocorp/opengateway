export interface ToastMessage {
  id: number;
  tone: "ok" | "warn" | "bad" | "neutral";
  text: string;
}

class ToastStore {
  items = $state<ToastMessage[]>([]);
  private nextId = 1;

  push(text: string, tone: ToastMessage["tone"] = "neutral", ms = 3600) {
    const id = this.nextId++;
    this.items = [...this.items, { id, tone, text }];
    setTimeout(() => {
      this.dismiss(id);
    }, ms);
  }

  dismiss(id: number) {
    this.items = this.items.filter((item) => item.id !== id);
  }
}

export const toast = new ToastStore();
