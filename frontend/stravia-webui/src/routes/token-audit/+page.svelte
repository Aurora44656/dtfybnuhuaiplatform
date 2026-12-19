<script lang="ts">
import { createQuery } from '@tanstack/svelte-query'
import { goto } from '$app/navigation'
import { resolve } from '$app/paths'
import CalendarIcon from '@lucide/svelte/icons/calendar'
import ChevronDownIcon from '@lucide/svelte/icons/chevron-down'
import ChevronUpIcon from '@lucide/svelte/icons/chevron-up'
import DownloadIcon from '@lucide/svelte/icons/download'
import RefreshCwIcon from '@lucide/svelte/icons/refresh-cw'
import RotateCcwIcon from '@lucide/svelte/icons/rotate-ccw'
import SlidersHorizontalIcon from '@lucide/svelte/icons/sliders-horizontal'
import {
  tokenAuditApi,
  type TokenAuditQuery,
  type TokenAuditRecord,
} from '#lib/admin-client.js'
import { localizeBackendErrorMessage } from '#lib/backend-error.js'
import { formatLogTime } from '#lib/format.js'
import PageHeader from '#lib/components/page-header.svelte'
import RoutePage from '#lib/components/route-page.svelte'
import { settingsGroupHref } from '#lib/settings-groups.js'
import { Badge } from '#lib/components/ui/badge/index.js'
import { Button } from '#lib/components/ui/button/index.js'
import { Input } from '#lib/components/ui/input/index.js'
import { Spinner } from '#lib/components/ui/spinner/index.js'
import { Switch } from '#lib/components/ui/switch/index.js'

type TimePreset = '1h' | '6h' | '24h' | '7d' | 'all' | 'custom'

const HOUR_MS = 3_600_000

let timePreset = $state<TimePreset>('24h')
let customStart = $state('')
let customEnd = $state('')
let modelFilter = $state('')
let providerFilter = $state('')
let statusFilter = $state('')
let tokenizerFilter = $state('')
let onlyAnomalies = $state(false)
let minAbsDiff = $state('')
let showAdvanced = $state(false)
let page = $state(1)
let pageSize = $state(50)
let expandedKey = $state<string | null>(null)
let nowTick = $state(Date.now())

function toLocalDateTimeInput(ms: number): string {
  const d = new Date(ms)
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`
}

function formatRangeDisplay(ms: number): string {
  const d = new Date(ms)
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`
}

const resolvedRange = $derived.by((): { start_at?: number; end_at?: number } => {
  if (timePreset === 'all') return {}
  if (timePreset === 'custom') {
    const startMs = customStart ? Date.parse(customStart) : NaN
    const endMs = customEnd ? Date.parse(customEnd) : NaN
    return {
      start_at: Number.isFinite(startMs) ? startMs : undefined,
      end_at: Number.isFinite(endMs) ? endMs : undefined,
    }
  }
  const hours = timePreset === '1h' ? 1 : timePreset === '6h' ? 6 : timePreset === '24h' ? 24 : 168
  return {
    start_at: nowTick - hours * HOUR_MS,
  }
})

const rangeSummaryText = $derived.by(() => {
  if (timePreset === 'all') return '全部时间'
  const r = resolvedRange
  const left = r.start_at ? formatRangeDisplay(r.start_at) : '不限'
  const right = r.end_at ? formatRangeDisplay(r.end_at) : '现在'
  return `${left} ~ ${right}`
})

const queryParams = $derived.by((): TokenAuditQuery => {
  const parsedMinDiff = minAbsDiff.trim() !== '' ? Number(minAbsDiff) : NaN
  return {
    ...resolvedRange,
    model: modelFilter.trim() || undefined,
    provider: providerFilter || undefined,
    status: statusFilter || undefined,
    tokenizer: tokenizerFilter || undefined,
    only_anomalies: onlyAnomalies ? true : undefined,
    min_abs_diff: Number.isFinite(parsedMinDiff) && parsedMinDiff > 0 ? Math.floor(parsedMinDiff) : undefined,
    page,
    page_size: pageSize,
  }
})

const auditQuery = createQuery(() => ({
  queryKey: ['token-audit', queryParams],
  queryFn: () => tokenAuditApi.list(queryParams),
  refetchInterval: 10_000,
}))

const auditPage = $derived(auditQuery.data)
const records = $derived(auditPage?.items ?? [])
const summary = $derived(auditPage?.summary)
const totalPages = $derived(Math.max(1, Math.ceil((auditPage?.total ?? 0) / pageSize)))

function selectPreset(preset: TimePreset): void {
  timePreset = preset
  nowTick = Date.now()
  if (preset === 'custom' && !customStart && !customEnd) {
    customStart = toLocalDateTimeInput(nowTick - 24 * HOUR_MS)
    customEnd = toLocalDateTimeInput(nowTick)
  }
  page = 1
}

function resetFilters(): void {
  timePreset = '24h'
  nowTick = Date.now()
  customStart = ''
  customEnd = ''
  modelFilter = ''
  providerFilter = ''
  statusFilter = ''
  tokenizerFilter = ''
  onlyAnomalies = false
  minAbsDiff = ''
  page = 1
}

function refreshNow(): void {
  if (timePreset !== 'custom' && timePreset !== 'all') {
    nowTick = Date.now()
  }
  void auditQuery.refetch()
}

function formatSignedDiff(diff: number | null): string {
  if (diff == null) return '—'
  if (diff > 0) return `+${diff}`
  return `${diff}`
}

function statusLabel(status: TokenAuditRecord['status']): string {
  switch (status) {
    case 'verified_ok':
      return '校验正常'
    case 'tamper_suspected':
      return '疑似篡改'
    case 'cache_anomaly':
      return '缓存异常'
    case 'usage_missing':
      return '缺少 Usage'
  }
}

function statusClass(status: TokenAuditRecord['status']): string {
  switch (status) {
    case 'verified_ok':
      return 'text-emerald-500'
    case 'tamper_suspected':
      return 'text-destructive'
    case 'cache_anomaly':
      return 'text-amber-500'
    case 'usage_missing':
      return 'text-muted-foreground'
  }
}

function tokenizerDisplay(profile: string): string {
  switch (profile) {
    case 'deepseek_v41':
      return 'DeepSeek V4.1'
    case 'o200k_base':
      return 'o200k_base'
    case 'cl100k_base':
      return 'cl100k_base'
    default:
      return profile
  }
}

function rowKey(rec: TokenAuditRecord): string {
  return `${rec.model_turn_id}::${rec.timestamp}`
}

function toggleExpand(rec: TokenAuditRecord): void {
  const k = rowKey(rec)
  expandedKey = expandedKey === k ? null : k
}

function exportCsv(): void {
  if (records.length === 0) return
  const headers = [
    'timestamp',
    'provider_name',
    'actual_model',
    'logical_model',
    'tokenizer_profile',
    'tokenizer_exact',
    'tokenizer_auto_selected',
    'local_prompt_tokens',
    'upstream_prompt_tokens',
    'prompt_diff',
    'local_completion_tokens',
    'upstream_completion_tokens',
    'completion_diff',
    'local_cache_lcp_tokens',
    'upstream_cache_read_tokens',
    'cache_vs_lcp_diff',
    'status',
    'anomalies',
  ]
  const esc = (v: unknown) => {
    const s = v == null ? '' : String(v)
    return s.includes(',') || s.includes('"') || s.includes('\n') || s.includes('\r') ? `"${s.replaceAll('"', '""')}"` : s
  }
  const lines = [
    headers.join(','),
    ...records.map((r) =>
      [
        r.timestamp,
        r.provider_name || r.provider_id,
        r.actual_model,
        r.logical_model,
        r.tokenizer_profile,
        r.tokenizer_exact,
        r.tokenizer_auto_selected,
        r.local_prompt_tokens,
        r.upstream_prompt_tokens,
        r.prompt_diff,
        r.local_completion_tokens,
        r.upstream_completion_tokens,
        r.completion_diff,
        r.local_cache_lcp_tokens,
        r.upstream_cache_read_tokens ?? '',
        r.cache_vs_lcp_diff ?? '',
        r.status,
        r.anomalies.join(' | '),
      ]
        .map(esc)
        .join(','),
    ),
  ]
  const blob = new Blob([`\uFEFF${lines.join('\n')}`], { type: 'text/csv;charset=utf-8;' })
  const url = URL.createObjectURL(blob)
  const a = document.createElement('a')
  a.href = url
  a.download = `stravia-token-audit-${new Date().toISOString().slice(0, 19).replaceAll(':', '-')}.csv`
  a.click()
  URL.revokeObjectURL(url)
}
</script>

<RoutePage class="flex flex-col gap-5">
  <PageHeader
    title="本地分词实时校验"
    description="离线本地分词与链式块哈希缓存前缀上界（LCP）校验，实时对比供应商返回 Usage（支持 DeepSeek V4.1 / GPT-6.2 Sol / GPT-5 / 4o 等多模型与自动择优）">
    {#snippet actions()}
      <div class="flex flex-wrap items-center gap-2">
        <Button
          type="button"
          variant="outline"
          size="sm"
          onclick={() => void goto(resolve(settingsGroupHref('token-audit') as '/'))}>
          <SlidersHorizontalIcon class="mr-1.5 size-3.5" />
          分词与容差规则
        </Button>
        <Button type="button" variant="outline" size="sm" disabled={records.length === 0} onclick={exportCsv}>
          <DownloadIcon class="mr-1.5 size-3.5" />
          导出 CSV
        </Button>
        <Button type="button" variant="outline" size="sm" disabled={auditQuery.isFetching} onclick={refreshNow}>
          <RefreshCwIcon class="mr-1.5 size-3.5 {auditQuery.isFetching ? 'animate-spin' : ''}" />
          刷新
        </Button>
      </div>
    {/snippet}
  </PageHeader>

  <!-- 汇总指标条 -->
  <div class="grid grid-cols-2 gap-3 lg:grid-cols-4">
    <div class="rounded-lg border border-border bg-card px-4 py-3">
      <div class="text-xs text-muted-foreground">筛选命中校验数</div>
      <div class="font-technical mt-1 text-2xl font-semibold tabular-nums">
        {summary?.total_count ?? 0}
      </div>
    </div>
    <div class="rounded-lg border border-border bg-card px-4 py-3">
      <div class="text-xs text-muted-foreground">校验正常</div>
      <div class="font-technical mt-1 text-2xl font-semibold text-emerald-500 tabular-nums">
        {summary?.verified_ok_count ?? 0}
      </div>
    </div>
    <div class="rounded-lg border border-border bg-card px-4 py-3">
      <div class="text-xs text-muted-foreground">疑似篡改</div>
      <div class="font-technical mt-1 text-2xl font-semibold text-destructive tabular-nums">
        {summary?.tamper_suspected_count ?? 0}
      </div>
    </div>
    <div class="rounded-lg border border-border bg-card px-4 py-3">
      <div class="text-xs text-muted-foreground">缓存异常（疑似吞缓存）</div>
      <div class="font-technical mt-1 flex items-baseline gap-2 tabular-nums">
        <span class="text-2xl font-semibold text-amber-500">{summary?.cache_anomaly_count ?? 0}</span>
        {#if (summary?.suspected_swallowed_cache_tokens ?? 0) > 0}
          <span class="text-xs text-amber-500/90">
            ≈ {summary?.suspected_swallowed_cache_tokens.toLocaleString()} tok
          </span>
        {/if}
      </div>
    </div>
  </div>

  <!-- 顶部主筛选栏（紧凑圆角风格，对应参考图布局） -->
  <div class="flex flex-col gap-3 rounded-xl border border-border bg-card/70 p-3">
    <div class="flex flex-wrap items-center gap-2.5">
      <!-- 时间范围胶囊 -->
      <button
        type="button"
        class="inline-flex h-9 items-center gap-2 rounded-full border border-input bg-background px-3.5 text-xs text-foreground transition hover:bg-accent/50"
        onclick={() => {
          showAdvanced = true
          if (timePreset !== 'custom') selectPreset('custom')
        }}>
        <CalendarIcon class="size-3.5 text-muted-foreground" />
        <span class="font-technical tabular-nums">{rangeSummaryText}</span>
      </button>

      <!-- 快捷时间切换 -->
      <div class="inline-flex items-center rounded-full border border-border bg-background p-0.5 text-xs">
        {#each [
          { key: '1h', label: '1h' },
          { key: '6h', label: '6h' },
          { key: '24h', label: '24h' },
          { key: '7d', label: '7d' },
          { key: 'all', label: '全部' },
        ] as opt (opt.key)}
          <button
            type="button"
            class="rounded-full px-2.5 py-1 transition {timePreset === opt.key
              ? 'bg-primary text-primary-foreground font-medium'
              : 'text-muted-foreground hover:text-foreground'}"
            onclick={() => selectPreset(opt.key as TimePreset)}>
            {opt.label}
          </button>
        {/each}
      </div>

      <!-- 模型名称输入框（支持关键词或下拉候选） -->
      <div class="relative min-w-[170px] flex-1 sm:max-w-[220px]">
        <Input
          list="token-audit-models"
          placeholder="模型名称"
          value={modelFilter}
          oninput={(e) => {
            modelFilter = (e.currentTarget as HTMLInputElement).value
            page = 1
          }}
          class="h-9 rounded-full px-3.5 text-xs" />
        <datalist id="token-audit-models">
          {#each auditPage?.available_models ?? [] as m (m)}
            <option value={m}></option>
          {/each}
        </datalist>
      </div>

      <!-- 分组（供应商）下拉 -->
      <select
        aria-label="供应商分组"
        class="h-9 min-w-[140px] rounded-full border border-input bg-background px-3.5 text-xs text-foreground outline-none focus:border-ring"
        value={providerFilter}
        onchange={(e) => {
          providerFilter = (e.currentTarget as HTMLSelectElement).value
          page = 1
        }}>
        <option value="">全部分组</option>
        {#each auditPage?.available_providers ?? [] as p (p)}
          <option value={p}>{p}</option>
        {/each}
      </select>

      <!-- 状态 / 类型下拉 -->
      <select
        aria-label="校验状态类型"
        class="h-9 min-w-[130px] rounded-full border border-input bg-background px-3.5 text-xs text-foreground outline-none focus:border-ring"
        value={statusFilter}
        onchange={(e) => {
          statusFilter = (e.currentTarget as HTMLSelectElement).value
          page = 1
        }}>
        <option value="">所有类型</option>
        <option value="verified_ok">校验正常</option>
        <option value="tamper_suspected">疑似篡改</option>
        <option value="cache_anomaly">缓存异常</option>
        <option value="usage_missing">缺少 Usage</option>
      </select>

      <!-- 展开 / 收起高级筛选 -->
      <button
        type="button"
        class="ml-auto inline-flex h-9 items-center gap-1 rounded-full px-3 text-xs text-muted-foreground transition hover:bg-accent hover:text-foreground"
        onclick={() => (showAdvanced = !showAdvanced)}>
        {showAdvanced ? '收起' : '展开'}
        {#if showAdvanced}
          <ChevronUpIcon class="size-3.5" />
        {:else}
          <ChevronDownIcon class="size-3.5" />
        {/if}
      </button>
    </div>

    <!-- 展开后的高级筛选区 -->
    {#if showAdvanced}
      <div class="flex flex-wrap items-end gap-3 border-t border-border/70 pt-3 text-xs">
        <label class="flex flex-col gap-1">
          <span class="text-muted-foreground">开始时间</span>
          <Input
            type="datetime-local"
            value={customStart}
            oninput={(e) => {
              customStart = (e.currentTarget as HTMLInputElement).value
              timePreset = 'custom'
              page = 1
            }}
            class="h-8 w-48 font-technical text-xs" />
        </label>

        <label class="flex flex-col gap-1">
          <span class="text-muted-foreground">结束时间</span>
          <Input
            type="datetime-local"
            value={customEnd}
            oninput={(e) => {
              customEnd = (e.currentTarget as HTMLInputElement).value
              timePreset = 'custom'
              page = 1
            }}
            class="h-8 w-48 font-technical text-xs" />
        </label>

        <label class="flex flex-col gap-1">
          <span class="text-muted-foreground">分词器</span>
          <select
            class="h-8 min-w-[140px] rounded-md border border-input bg-background px-2.5 text-xs text-foreground outline-none focus:border-ring"
            value={tokenizerFilter}
            onchange={(e) => {
              tokenizerFilter = (e.currentTarget as HTMLSelectElement).value
              page = 1
            }}>
            <option value="">全部分词器</option>
            <option value="deepseek_v41">DeepSeek V4.1</option>
            <option value="o200k_base">o200k_base</option>
            <option value="cl100k_base">cl100k_base</option>
          </select>
        </label>

        <label class="flex flex-col gap-1">
          <span class="text-muted-foreground">最小绝对差值（Token）</span>
          <Input
            type="number"
            min="0"
            placeholder="例如 50"
            value={minAbsDiff}
            oninput={(e) => {
              minAbsDiff = (e.currentTarget as HTMLInputElement).value
              page = 1
            }}
            class="h-8 w-32 font-technical text-xs tabular-nums" />
        </label>

        <div class="flex h-8 items-center gap-2 rounded-md border border-border px-2.5">
          <Switch
            id="ta-only-anomalies"
            bind:checked={
              () => onlyAnomalies,
              (v: boolean) => {
                onlyAnomalies = v
                page = 1
              }
            } />
          <label for="ta-only-anomalies" class="cursor-pointer select-none text-xs">仅看异常</label>
        </div>

        <Button type="button" variant="ghost" size="sm" class="ml-auto h-8 text-xs" onclick={resetFilters}>
          <RotateCcwIcon class="mr-1 size-3.5" />
          重置筛选
        </Button>
      </div>
    {/if}
  </div>

  <!-- 校验明细表 -->
  {#if auditQuery.isPending}
    <div class="flex items-center justify-center gap-2 rounded-lg border border-border py-12 text-sm text-muted-foreground">
      <Spinner /> 正在加载校验记录…
    </div>
  {:else if auditQuery.isError}
    <div class="rounded-lg border border-destructive/40 bg-destructive/5 p-4 text-sm text-destructive">
      加载本地分词校验记录失败：{localizeBackendErrorMessage(auditQuery.error)}
    </div>
  {:else if records.length === 0}
    <div class="rounded-lg border border-border bg-card/40 p-10 text-center text-sm text-muted-foreground">
      当前筛选条件下暂无本地分词校验记录。发起请求后会自动记录并支持实时筛选。
    </div>
  {:else}
    <div class="overflow-x-auto rounded-lg border border-border bg-card">
      <table class="w-full text-left text-xs">
        <thead class="border-b border-border bg-muted/40 text-muted-foreground">
          <tr>
            <th class="px-3 py-2.5 font-medium">时间</th>
            <th class="px-3 py-2.5 font-medium">分组</th>
            <th class="px-3 py-2.5 font-medium">模型与分词器</th>
            <th class="px-3 py-2.5 font-medium">输入（本地 / 上游 / 差值）</th>
            <th class="px-3 py-2.5 font-medium">输出（本地 / 上游 / 差值）</th>
            <th class="px-3 py-2.5 font-medium">缓存（LCP / 上游 / 差值）</th>
            <th class="px-3 py-2.5 font-medium">状态与异常明细</th>
          </tr>
        </thead>
        <tbody class="divide-y divide-border font-technical tabular-nums">
          {#each records as rec (rowKey(rec))}
            {@const isExpanded = expandedKey === rowKey(rec)}
            <tr
              class="cursor-pointer transition hover:bg-muted/30 {isExpanded ? 'bg-muted/25' : ''}"
              onclick={() => toggleExpand(rec)}>
              <td class="whitespace-nowrap px-3 py-2.5 text-muted-foreground">
                {formatLogTime(rec.timestamp)}
              </td>
              <td class="whitespace-nowrap px-3 py-2.5 font-sans">
                <span class="rounded bg-muted px-1.5 py-0.5 text-[11px] text-foreground">
                  {rec.provider_name || rec.provider_id || '—'}
                </span>
              </td>
              <td class="px-3 py-2.5">
                <div class="font-medium text-foreground">{rec.actual_model}</div>
                <div class="mt-0.5 flex flex-wrap items-center gap-1 font-sans text-[10px]">
                  <Badge variant="outline" class="h-4 px-1.5 text-[10px]">
                    {tokenizerDisplay(rec.tokenizer_profile)}
                  </Badge>
                  {#if rec.tokenizer_auto_selected}
                    <Badge variant="secondary" class="h-4 px-1.5 text-[10px]">自动择优</Badge>
                  {/if}
                  <Badge variant="outline" class="h-4 px-1.5 text-[10px] {rec.tokenizer_exact ? 'border-emerald-500/40 text-emerald-500' : 'border-amber-500/40 text-amber-500'}">
                    {rec.tokenizer_exact ? '精确' : '参考'}
                  </Badge>
                </div>
              </td>
              <td class="whitespace-nowrap px-3 py-2.5">
                {rec.local_prompt_tokens} / {rec.upstream_prompt_tokens}
                <span class={rec.status === 'tamper_suspected' && Math.abs(rec.prompt_diff) > 16 ? 'font-semibold text-destructive' : 'text-muted-foreground'}>
                  ({formatSignedDiff(rec.prompt_diff)})
                </span>
              </td>
              <td class="whitespace-nowrap px-3 py-2.5">
                {rec.local_completion_tokens} / {rec.upstream_completion_tokens}
                <span class={rec.status === 'tamper_suspected' && Math.abs(rec.completion_diff) > 12 ? 'font-semibold text-destructive' : 'text-muted-foreground'}>
                  ({formatSignedDiff(rec.completion_diff)})
                </span>
              </td>
              <td class="whitespace-nowrap px-3 py-2.5">
                {rec.local_cache_lcp_tokens} / {rec.upstream_cache_read_tokens ?? '—'}
                <span class={rec.status === 'cache_anomaly' ? 'font-semibold text-amber-500' : 'text-muted-foreground'}>
                  ({formatSignedDiff(rec.cache_vs_lcp_diff)})
                </span>
              </td>
              <td class="px-3 py-2.5 font-sans">
                <span class="font-semibold {statusClass(rec.status)}">
                  {statusLabel(rec.status)}
                </span>
                {#if rec.anomalies.length > 0}
                  <div class="font-technical mt-0.5 max-w-[360px] truncate text-[11px] text-muted-foreground" title={rec.anomalies.join(' · ')}>
                    {rec.anomalies.join(' · ')}
                  </div>
                {/if}
              </td>
            </tr>

            {#if isExpanded}
              <tr class="bg-muted/15 font-sans">
                <td colspan="7" class="px-4 py-3">
                  <div class="grid gap-3 md:grid-cols-2">
                    <div class="flex flex-col gap-1.5 text-xs">
                      <div class="font-medium text-foreground">请求与输出拆解</div>
                      <div class="font-technical grid grid-cols-2 gap-x-4 gap-y-1 text-[11px] text-muted-foreground">
                        <span>Turn ID：<strong class="text-foreground">{rec.model_turn_id}</strong></span>
                        <span>逻辑模型：<strong class="text-foreground">{rec.logical_model}</strong></span>
                        <span>可见正文：<strong class="text-foreground">{rec.local_visible_tokens}</strong> tok</span>
                        <span>本地思考链：<strong class="text-foreground">{rec.local_reasoning_tokens}</strong> tok</span>
                        <span>工具调用：<strong class="text-foreground">{rec.local_tool_call_tokens}</strong> tok</span>
                        <span>上游思考链：<strong class="text-foreground">{rec.upstream_reasoning_tokens ?? '—'}</strong></span>
                      </div>
                      {#if rec.anomalies.length > 0}
                        <div class="mt-1">
                          <div class="text-[11px] font-medium text-foreground">完整异常明细：</div>
                          <ul class="font-technical mt-0.5 list-disc space-y-0.5 pl-4 text-[11px] text-muted-foreground">
                            {#each rec.anomalies as item (item)}
                              <li>{item}</li>
                            {/each}
                          </ul>
                        </div>
                      {/if}
                    </div>

                    {#if rec.candidate_comparisons && rec.candidate_comparisons.length > 0}
                      <div class="flex flex-col gap-1.5 text-xs">
                        <div class="font-medium text-foreground">自动择优候选分词器对比（偏差最小优先）</div>
                        <div class="overflow-hidden rounded border border-border">
                          <table class="w-full text-left text-[11px]">
                            <thead class="bg-muted/40 text-muted-foreground">
                              <tr>
                                <th class="px-2 py-1 font-medium">分词器</th>
                                <th class="px-2 py-1 font-medium">本地输入</th>
                                <th class="px-2 py-1 font-medium">本地输出</th>
                                <th class="px-2 py-1 font-medium">总绝对偏差</th>
                              </tr>
                            </thead>
                            <tbody class="divide-y divide-border font-technical tabular-nums">
                              {#each rec.candidate_comparisons as cand (cand.tokenizer)}
                                <tr class={cand.tokenizer === rec.tokenizer_profile ? 'bg-emerald-500/10 font-semibold text-foreground' : 'text-muted-foreground'}>
                                  <td class="px-2 py-1">
                                    {tokenizerDisplay(cand.tokenizer)}
                                    {#if cand.tokenizer === rec.tokenizer_profile}
                                      <span class="ml-1 font-sans text-[10px] text-emerald-500">已选中</span>
                                    {/if}
                                  </td>
                                  <td class="px-2 py-1">{cand.local_prompt_tokens}</td>
                                  <td class="px-2 py-1">{cand.local_completion_tokens}</td>
                                  <td class="px-2 py-1">{cand.total_abs_diff}</td>
                                </tr>
                              {/each}
                            </tbody>
                          </table>
                        </div>
                      </div>
                    {/if}
                  </div>
                </td>
              </tr>
            {/if}
          {/each}
        </tbody>
      </table>
    </div>

    <!-- 分页条 -->
    <div class="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
      <div class="font-technical tabular-nums">
        共 <strong class="text-foreground">{auditPage?.total ?? 0}</strong> 条记录，第
        <strong class="text-foreground">{page}</strong> / {totalPages} 页
      </div>
      <div class="flex items-center gap-2">
        <select
          aria-label="每页条数"
          class="h-8 rounded-md border border-input bg-background px-2 text-xs text-foreground"
          value={String(pageSize)}
          onchange={(e) => {
            pageSize = Number((e.currentTarget as HTMLSelectElement).value) || 50
            page = 1
          }}>
          <option value="25">25 条/页</option>
          <option value="50">50 条/页</option>
          <option value="100">100 条/页</option>
        </select>
        <Button type="button" variant="outline" size="sm" class="h-8" disabled={page <= 1} onclick={() => (page -= 1)}>
          上一页
        </Button>
        <Button
          type="button"
          variant="outline"
          size="sm"
          class="h-8"
          disabled={page >= totalPages}
          onclick={() => (page += 1)}>
          下一页
        </Button>
      </div>
    </div>
  {/if}
</RoutePage>
