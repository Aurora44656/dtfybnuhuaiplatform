<script lang="ts">
import CheckIcon from '@lucide/svelte/icons/check'
import CopyIcon from '@lucide/svelte/icons/copy'
import EyeIcon from '@lucide/svelte/icons/eye'
import EyeOffIcon from '@lucide/svelte/icons/eye-off'
import { onDestroy, type ComponentProps, type Snippet } from 'svelte'
import { toast } from 'svelte-sonner'

import * as m from '#lib/paraglide/messages.js'
import { Input } from '#lib/components/ui/input/index.js'
import * as InputGroup from '#lib/components/ui/input-group/index.js'

type Props = Omit<ComponentProps<typeof Input>, 'type' | 'files'> & {
  resetKey?: unknown
  showLabel?: string
  hideLabel?: string
  copyable?: boolean
  actions?: Snippet
}

let {
  value = $bindable(),
  ref = $bindable(null),
  resetKey,
  showLabel,
  hideLabel,
  copyable = false,
  actions,
  disabled,
  ...props
}: Props = $props()
let revealed = $state(false)
let copied = $state(false)
let copyTimer: ReturnType<typeof setTimeout> | undefined

onDestroy(() => {
  if (copyTimer) clearTimeout(copyTimer)
})

const canCopy = $derived(copyable && typeof value === 'string' && value.length > 0)

// 切换实体或编辑流程时隐藏值，不改动调用方的草稿。
$effect(() => {
  void resetKey
  revealed = false
  copied = false
})

async function copySecret(): Promise<void> {
  if (typeof value !== 'string' || !value) return
  try {
    await navigator.clipboard.writeText(value)
    copied = true
    if (copyTimer) clearTimeout(copyTimer)
    copyTimer = setTimeout(() => {
      copied = false
    }, 1500)
    toast.success('已复制密钥')
  } catch {
    toast.error('复制失败，请手动复制')
  }
}
</script>

<InputGroup.Root>
  <InputGroup.Input {...props} bind:value bind:ref {disabled} type={revealed ? 'text' : 'password'} />
  <InputGroup.Addon align="inline-end">
    {#if canCopy}
      <InputGroup.Button
        type="button"
        size="icon-sm"
        {disabled}
        aria-label="复制密钥"
        title="复制密钥"
        onclick={() => void copySecret()}>
        {#if copied}<CheckIcon class="text-emerald-500" />{:else}<CopyIcon />{/if}
      </InputGroup.Button>
    {/if}
    <InputGroup.Button
      type="button"
      size="icon-sm"
      {disabled}
      aria-label={revealed ? (hideLabel ?? m.common_hide_secret()) : (showLabel ?? m.common_show_secret())}
      aria-pressed={revealed}
      aria-controls={props.id}
      onclick={() => (revealed = !revealed)}>
      {#if revealed}<EyeOffIcon />{:else}<EyeIcon />{/if}
    </InputGroup.Button>
    {@render actions?.()}
  </InputGroup.Addon>
</InputGroup.Root>
