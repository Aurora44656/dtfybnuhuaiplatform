<script lang="ts">
import ChevronDownIcon from '@lucide/svelte/icons/chevron-down'
import XIcon from '@lucide/svelte/icons/x'
import { Input } from '#lib/components/ui/input/index.js'

export interface ModelComboboxOption {
  id: string
  name?: string
}

interface Props {
  id?: string
  value: string
  options: ModelComboboxOption[]
  placeholder?: string
  disabled?: boolean
  class?: string
}

let {
  id,
  value = $bindable(''),
  options = [],
  placeholder = '',
  disabled = false,
  class: className = '',
}: Props = $props()

let open = $state(false)
let userTyping = $state(false)
let containerEl: HTMLDivElement | null = $state(null)

const uniqueOptions = $derived.by(() => {
  const seen = new Set<string>()
  const out: ModelComboboxOption[] = []
  for (const o of options) {
    const k = o.id.trim()
    if (!k || seen.has(k)) continue
    seen.add(k)
    out.push({ id: k, name: o.name })
  }
  return out
})

const filteredOptions = $derived.by(() => {
  if (!userTyping) return uniqueOptions
  const q = value.trim().toLowerCase()
  if (!q) return uniqueOptions
  // 若当前值已精确匹配某一项，仍然展示全部选项方便用户切换到其他模型
  if (uniqueOptions.some((o) => o.id.toLowerCase() === q)) return uniqueOptions
  const matched = uniqueOptions.filter(
    (o) => o.id.toLowerCase().includes(q) || (o.name?.toLowerCase().includes(q) ?? false),
  )
  return matched.length > 0 ? matched : uniqueOptions
})

function handleFocus(): void {
  if (disabled || uniqueOptions.length === 0) return
  userTyping = false
  open = true
}

function handleInput(): void {
  userTyping = true
  if (uniqueOptions.length > 0) open = true
}

function toggleDropdown(event: MouseEvent): void {
  event.stopPropagation()
  if (disabled || uniqueOptions.length === 0) return
  userTyping = false
  open = !open
}

function selectOption(optId: string): void {
  value = optId
  userTyping = false
  open = false
}

function clearValue(event: MouseEvent): void {
  event.stopPropagation()
  value = ''
  userTyping = false
  if (uniqueOptions.length > 0) open = true
}

function handleKeydown(event: KeyboardEvent): void {
  if (event.key === 'Escape') {
    open = false
  }
}

function handleWindowClick(event: MouseEvent): void {
  if (!open || !containerEl) return
  const target = event.target as Node | null
  if (target && !containerEl.contains(target)) {
    open = false
  }
}
</script>

<svelte:window onclick={handleWindowClick} />

<div bind:this={containerEl} class={`relative w-full ${className}`}>
  <Input
    {id}
    class={`h-9 w-full font-mono text-xs ${uniqueOptions.length > 0 ? 'pr-14' : value ? 'pr-8' : ''}`}
    bind:value
    {placeholder}
    {disabled}
    autocomplete="off"
    onfocus={handleFocus}
    oninput={handleInput}
    onkeydown={handleKeydown} />

  <div class="absolute inset-y-0 right-1 flex items-center gap-0.5">
    {#if value && !disabled}
      <button
        type="button"
        class="inline-flex size-6 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
        title="清空"
        aria-label="清空"
        onclick={clearValue}>
        <XIcon class="size-3.5" />
      </button>
    {/if}
    {#if uniqueOptions.length > 0}
      <button
        type="button"
        class="inline-flex size-6 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-50"
        title="选择模型"
        aria-label="选择模型"
        {disabled}
        onclick={toggleDropdown}>
        <ChevronDownIcon class={`size-3.5 transition-transform ${open ? 'rotate-180' : ''}`} />
      </button>
    {/if}
  </div>

  {#if open && filteredOptions.length > 0}
    <div
      class="absolute left-0 right-0 top-full z-50 mt-1 max-h-60 overflow-auto rounded-md border border-border bg-popover p-1 text-popover-foreground shadow-md">
      {#each filteredOptions as opt (opt.id)}
        {@const active = value.trim() === opt.id}
        <button
          type="button"
          class={`flex w-full flex-col items-start rounded-sm px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-accent hover:text-accent-foreground ${active ? 'bg-accent/70 font-medium' : ''}`}
          onclick={() => selectOption(opt.id)}>
          <span class="w-full truncate font-mono">{opt.id}</span>
          {#if opt.name && opt.name !== opt.id}
            <span class="w-full truncate text-[11px] text-muted-foreground">{opt.name}</span>
          {/if}
        </button>
      {/each}
    </div>
  {/if}
</div>
