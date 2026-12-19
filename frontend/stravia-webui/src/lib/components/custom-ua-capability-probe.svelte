<script lang="ts">
import { createQuery } from '@tanstack/svelte-query'
import {
  admin,
  cliManagerApi,
  type CustomUaProbeItemResult,
  type CustomUaProbeKind,
  type CustomUaProbeResponse,
  type CustomUaProbeStatus,
} from '#lib/admin-client.js'
import { Badge } from '#lib/components/ui/badge/index.js'
import { Button } from '#lib/components/ui/button/index.js'
import { Input } from '#lib/components/ui/input/index.js'

interface Props {
  providerId?: string | null
  baseUrl: string
  values: Record<string, unknown>
  disabled?: boolean
}

let { providerId = null, baseUrl, values, disabled = false }: Props = $props()

let modelInput = $state('')
let selectedTests = $state<Record<CustomUaProbeKind, boolean>>({
  basic: true,
  web_search: true,
  vision: true,
  tool_calling: true,
})
let probing = $state(false)
let probeError = $state('')
let probeResult = $state<CustomUaProbeResponse | null>(null)

const modelsQuery = createQuery(() => ({
  queryKey: ['provider-models', providerId ?? ''],
  queryFn: () => admin.providers.models(providerId!),
  enabled: Boolean(providerId),
  staleTime: 30_000,
}))

const discoveredModelIds = $derived(
  (modelsQuery.data?.models ?? []).map((m) => m.id).filter(Boolean),
)

const datalistId = $derived(`custom-ua-probe-models-${providerId ?? 'draft'}`)

const TEST_OPTIONS: { kind: CustomUaProbeKind; label: string }[] = [
  { kind: 'basic', label: '基础连通' },
  { kind: 'web_search', label: '联网搜索穿透' },
  { kind: 'vision', label: '图片识别' },
  { kind: 'tool_calling', label: '工具调用' },
]

function kindLabel(kind: CustomUaProbeKind): string {
  switch (kind) {
    case 'basic':
      return '基础连通'
    case 'web_search':
      return '联网搜索穿透'
    case 'vision':
      return '图片识别 (Vision)'
    case 'tool_calling':
      return '工具调用 (Tools)'
  }
}

function statusBadge(status: CustomUaProbeStatus): { label: string; className: string } {
  switch (status) {
    case 'supported':
      return {
        label: '支持',
        className: 'border-emerald-500/40 bg-emerald-500/15 text-emerald-600 dark:text-emerald-400',
      }
    case 'degraded':
      return {
        label: '静默忽略 / 降级',
        className: 'border-amber-500/40 bg-amber-500/15 text-amber-600 dark:text-amber-400',
      }
    case 'unsupported':
      return {
        label: '不支持',
        className: 'border-destructive/40 bg-destructive/15 text-destructive',
      }
    case 'error':
      return {
        label: '请求失败',
        className: 'border-destructive/40 bg-destructive/15 text-destructive',
      }
  }
}

async function runProbe(): Promise<void> {
  if (probing) return
  const model = modelInput.trim()
  if (!model) {
    probeError = '请先输入或选择要测试的模型 ID（例如 gpt-5.4、claude-sonnet-4-6）'
    return
  }
  const tests = TEST_OPTIONS.map((t) => t.kind).filter((k) => selectedTests[k])
  if (tests.length === 0) {
    probeError = '请至少勾选一项探测能力'
    return
  }
  probeError = ''
  probing = true
  try {
    const strVal = (key: string): string => {
      const v = values[key]
      return typeof v === 'string' ? v.trim() : ''
    }
    probeResult = await cliManagerApi.probeCustomUa({
      provider_id: providerId || null,
      base_url: baseUrl.trim(),
      api_key: strVal('apiKey') || null,
      protocol_mode: strVal('protocolMode') || 'openai-chat',
      user_agent_preset: strVal('userAgentPreset') || 'claude-code',
      custom_user_agent: strVal('customUserAgent') || null,
      extra_headers: strVal('extraHeaders') || null,
      web_search_mode: strVal('webSearchMode') || 'disabled',
      model,
      tests,
    })
  } catch (err) {
    probeError = err instanceof Error ? err.message : String(err)
  } finally {
    probing = false
  }
}

function itemKey(item: CustomUaProbeItemResult): string {
  return `${item.kind}-${item.endpoint}`
}
</script>

<div class="mt-4 rounded-lg border border-border/80 bg-muted/20 p-4">
  <div class="flex flex-wrap items-center justify-between gap-2">
    <div>
      <div class="text-sm font-medium">渠道模型能力探测</div>
      <p class="mt-0.5 text-xs text-muted-foreground">
        使用上方当前表单的 Base URL、Key、协议与 UA 预设实测指定模型是否支持联网搜索穿透、图片识别与工具调用。
      </p>
    </div>
    <Button
      type="button"
      size="sm"
      variant="secondary"
      disabled={disabled || probing}
      onclick={runProbe}>
      {probing ? '探测中…' : '开始探测'}
    </Button>
  </div>

  <div class="mt-3 grid gap-3 sm:grid-cols-[1fr_auto] sm:items-end">
    <div class="flex flex-col gap-1">
      <label class="text-xs font-medium text-muted-foreground" for={`${datalistId}-input`}>
        测试模型 ID {discoveredModelIds.length > 0 ? `（可下拉选择已同步的 ${discoveredModelIds.length} 个模型，或直接输入）` : '（可直接输入上游模型 ID）'}
      </label>
      <Input
        id={`${datalistId}-input`}
        list={discoveredModelIds.length > 0 ? datalistId : undefined}
        class="h-9 font-mono text-xs"
        bind:value={modelInput}
        placeholder="例如 gpt-5.4 / claude-sonnet-4-6 / deepseek-v4.1-flash"
        disabled={disabled || probing} />
      {#if discoveredModelIds.length > 0}
        <datalist id={datalistId}>
          {#each discoveredModelIds as mid (mid)}
            <option value={mid}></option>
          {/each}
        </datalist>
      {/if}
    </div>

    <div class="flex flex-wrap items-center gap-3 pb-1 text-xs">
      {#each TEST_OPTIONS as opt (opt.kind)}
        <label class="inline-flex cursor-pointer items-center gap-1.5 select-none">
          <input
            type="checkbox"
            class="size-3.5 accent-primary"
            bind:checked={selectedTests[opt.kind]}
            disabled={disabled || probing} />
          <span>{opt.label}</span>
        </label>
      {/each}
    </div>
  </div>

  {#if probeError}
    <div class="mt-3 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive">
      {probeError}
    </div>
  {/if}

  {#if probeResult}
    <div class="mt-3 space-y-2 border-t border-border/60 pt-3">
      <div class="flex flex-wrap items-center gap-2 text-[11px] text-muted-foreground">
        <span>模型：<code class="font-mono text-foreground">{probeResult.model}</code></span>
        <span>·</span>
        <span>协议：<code class="font-mono text-foreground">{probeResult.protocol_mode}</code></span>
        {#if probeResult.resolved_user_agent}
          <span>·</span>
          <span class="truncate" title={probeResult.resolved_user_agent}>
            UA：<code class="font-mono text-foreground">{probeResult.resolved_user_agent}</code>
          </span>
        {/if}
      </div>

      <div class="grid gap-2">
        {#each probeResult.results as item (itemKey(item))}
          {@const badge = statusBadge(item.status)}
          <div class="rounded-md border border-border/70 bg-background/80 p-2.5 text-xs">
            <div class="flex flex-wrap items-center justify-between gap-2">
              <div class="flex items-center gap-2">
                <span class="font-medium">{kindLabel(item.kind)}</span>
                <Badge variant="outline" class={`px-1.5 py-0 text-[11px] ${badge.className}`}>
                  {badge.label}
                </Badge>
              </div>
              <div class="flex items-center gap-2 font-mono text-[11px] text-muted-foreground">
                {#if item.http_status !== null}
                  <span>HTTP {item.http_status}</span>
                {/if}
                <span>{item.latency_ms} ms</span>
              </div>
            </div>
            <p class="mt-1 text-xs text-muted-foreground">{item.summary}</p>
            {#if item.detail}
              <details class="mt-1.5">
                <summary class="cursor-pointer text-[11px] text-muted-foreground hover:text-foreground">
                  查看响应摘要（{item.endpoint}）
                </summary>
                <pre class="mt-1 max-h-40 overflow-auto rounded bg-muted/40 p-2 font-mono text-[11px] whitespace-pre-wrap break-all">{item.detail}</pre>
              </details>
            {/if}
          </div>
        {/each}
      </div>
    </div>
  {/if}
</div>
