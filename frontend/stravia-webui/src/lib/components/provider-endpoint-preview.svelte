<script lang="ts">
import { onDestroy } from 'svelte'
import CheckIcon from '@lucide/svelte/icons/check'
import CopyIcon from '@lucide/svelte/icons/copy'
import { toast } from 'svelte-sonner'

interface Props {
  baseUrl: string
  protocol?: string
  protocolMode?: string
  vendorId?: string
  channelId?: string
}

let { baseUrl, protocol = '', protocolMode = '', vendorId = '', channelId = '' }: Props = $props()

let copied = $state(false)
let copyTimer: ReturnType<typeof setTimeout> | undefined

onDestroy(() => {
  if (copyTimer) {
    clearTimeout(copyTimer)
    copyTimer = undefined
  }
})

function resolvePreview(
  rawUrl: string,
  proto: string,
  mode: string,
  vendor: string,
  channel: string,
): { url: string; hint: string } | null {
  const trimmed = rawUrl.trim()
  if (!trimmed) return null

  // Cherry Studio 约定：以 # 结尾时按原样使用（不自动追加路径）
  if (trimmed.endsWith('#')) {
    const exact = trimmed.slice(0, -1).trim()
    return exact ? { url: exact, hint: '已禁用路径补全（# 结尾）' } : null
  }

  const normalized = trimmed.replace(/\/+$/, '')
  const lower = normalized.toLowerCase()
  const hasVersionSegment = /\/v\d+[a-z]*$/.test(lower)
  const key = (mode || proto || channel || vendor).toLowerCase()

  const isAnthropic =
    key.includes('anthropic') || key.includes('claude') || proto.toLowerCase() === 'anthropic'
  const isResponses =
    key.includes('responses') || mode.toLowerCase() === 'openai-responses'
  const isGemini =
    key.includes('gemini') || key.includes('google') || key.includes('vertex')

  if (isAnthropic) {
    if (lower.endsWith('/v1/messages') || lower.endsWith('/messages')) {
      return { url: normalized, hint: 'Anthropic Messages' }
    }
    if (hasVersionSegment) {
      return { url: `${normalized}/messages`, hint: 'Anthropic Messages' }
    }
    return { url: `${normalized}/v1/messages`, hint: 'Anthropic Messages' }
  }

  if (isResponses) {
    if (lower.endsWith('/responses')) {
      return { url: normalized, hint: 'OpenAI Responses' }
    }
    if (hasVersionSegment) {
      return { url: `${normalized}/responses`, hint: 'OpenAI Responses' }
    }
    return { url: `${normalized}/v1/responses`, hint: 'OpenAI Responses' }
  }

  if (isGemini) {
    if (lower.includes(':generatecontent')) {
      return { url: normalized, hint: 'Gemini API' }
    }
    if (hasVersionSegment) {
      return { url: `${normalized}/models/{model}:generateContent`, hint: 'Gemini API' }
    }
    return { url: `${normalized}/v1beta/models/{model}:generateContent`, hint: 'Gemini API' }
  }

  // 默认 OpenAI Chat Completions 兼容协议
  if (lower.endsWith('/chat/completions')) {
    return { url: normalized, hint: 'OpenAI Chat Completions' }
  }
  if (hasVersionSegment) {
    return { url: `${normalized}/chat/completions`, hint: 'OpenAI Chat Completions' }
  }
  return { url: `${normalized}/v1/chat/completions`, hint: 'OpenAI Chat Completions' }
}

const preview = $derived(resolvePreview(baseUrl, protocol, protocolMode, vendorId, channelId))

async function copyPreview(): Promise<void> {
  if (!preview?.url) return
  try {
    await navigator.clipboard.writeText(preview.url)
    copied = true
    if (copyTimer) clearTimeout(copyTimer)
    copyTimer = setTimeout(() => {
      copied = false
    }, 1500)
    toast.success('已复制完整接口地址')
  } catch {
    toast.error('复制失败，请手动复制')
  }
}
</script>

{#if preview}
  <div class="mt-1 flex items-center gap-1.5 text-xs text-muted-foreground">
    <span class="shrink-0 select-none">预览：</span>
    <code
      class="font-technical min-w-0 flex-1 truncate rounded bg-muted/60 px-1.5 py-0.5 text-[11px] text-foreground/85"
      title={preview.url}>
      {preview.url}
    </code>
    <button
      type="button"
      class="inline-flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
      aria-label="复制完整接口地址"
      title="复制完整接口地址"
      onclick={() => void copyPreview()}>
      {#if copied}
        <CheckIcon class="size-3 text-emerald-500" />
      {:else}
        <CopyIcon class="size-3" />
      {/if}
    </button>
  </div>
{/if}
