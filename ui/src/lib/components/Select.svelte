<script lang="ts">
  import { Select as BitsSelect } from "bits-ui";

  export interface SelectOption {
    value: string;
    label: string;
  }

  interface Props {
    value: string;
    options: SelectOption[];
    ariaLabel: string;
    onchange?: (value: string) => void;
    disabled?: boolean;
  }

  let {
    value = $bindable(),
    options,
    ariaLabel,
    onchange,
    disabled = false,
  }: Props = $props();

  const currentLabel = $derived(
    options.find((opt) => opt.value === value)?.label ?? options[0]?.label ?? "",
  );

  function handleChange(next: string) {
    value = next;
    onchange?.(next);
  }
</script>

<BitsSelect.Root
  type="single"
  {value}
  onValueChange={handleChange}
  items={options}
  {disabled}
>
  <BitsSelect.Trigger class="select-trigger" aria-label={ariaLabel}>
    <span class="truncate">{currentLabel}</span>
    <svg
      class="select-chev"
      width="12"
      height="12"
      viewBox="0 0 12 12"
      fill="none"
      aria-hidden="true"
    >
      <path
        d="M3 4.5L6 7.5L9 4.5"
        stroke="currentColor"
        stroke-width="1.4"
        stroke-linecap="round"
        stroke-linejoin="round"
      />
    </svg>
  </BitsSelect.Trigger>
  <BitsSelect.Portal>
    <BitsSelect.Content class="select-content" sideOffset={4} align="start">
      <BitsSelect.Viewport class="select-viewport">
        {#each options as opt (opt.value)}
          <BitsSelect.Item class="select-item" value={opt.value} label={opt.label}>
            {#snippet children({ selected })}
              <span class="truncate">{opt.label}</span>
              {#if selected}
                <svg width="12" height="12" viewBox="0 0 12 12" fill="none" aria-hidden="true">
                  <path
                    d="M2.5 6.2L5 8.7L9.5 3.5"
                    stroke="currentColor"
                    stroke-width="1.5"
                    stroke-linecap="round"
                    stroke-linejoin="round"
                  />
                </svg>
              {/if}
            {/snippet}
          </BitsSelect.Item>
        {/each}
      </BitsSelect.Viewport>
    </BitsSelect.Content>
  </BitsSelect.Portal>
</BitsSelect.Root>
