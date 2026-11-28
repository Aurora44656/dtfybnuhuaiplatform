<script lang="ts">
import { createQuery, useQueryClient } from '@tanstack/svelte-query'
import { toast } from 'svelte-sonner'
import PlusIcon from '@lucide/svelte/icons/plus'
import RotateCcwIcon from '@lucide/svelte/icons/rotate-ccw'
import Trash2Icon from '@lucide/svelte/icons/trash-2'
import {
  admin,
  tokenAuditApi,
  type ModelAuditRule,
  type TokenAuditConfig,
  type TokenAuditStorageMode,
  type TokenizerSelection,
} from '#lib/admin-client.js'
import { localizeBackendErrorMessage } from '#lib/backend-error.js'
import { formatLogTime } from '#lib/format.js'
import SettingRow from '#lib/components/setting-row.svelte'
import SettingsSection from '#lib/components/settings/settings-section.svelte'
import { Button } from '#lib/components/ui/button/index.js'
import { Input } from '#lib/components/ui/input/index.js'
import { SegmentedControl, type SegmentedControlOption } from '#lib/components/ui/segmented-control/index.js'
import { Spinner } from '#lib/components/ui/spinner/index.js'
import { Switch } from '#lib/components/ui/switch/index.js'

const queryClient = useQueryClient()

const storageOptions: readonly SegmentedControlOption<TokenAuditStorageMode>[] = [
  { value: 'memory_only', label: '纯内存（不落盘）' },
  { value: 'flush_on_exit', label: '主内存（退出落盘）' },
  { value: 'persistent', label: '普通落盘' },
]

const TOKENIZER_OPTIONS: readonly { value: TokenizerSelection; label: string }[] = [
  { value: 'auto_best', label: '自动择优（选偏差最小）' },
  { value: 'deepseek_v41', label: 'DeepSeek V4.1 官方分词表' },
  { value: 'o200k_base', label: 'OpenAI o200k_base（GPT-4o/5/6 参考）' },
  { value: 'cl100k_base', label: 'OpenAI cl100k_base（旧版）' },
  { value: 'disabled', label: '禁用此模型校验' },
]

function buildDefaultRules(): ModelAuditRule[] {
  return [
    {
      pattern: 'deepseek-flash,v4.1-flash,v41-flash',
      tokenizer: 'deepseek_v41',
      exact_mode: true,
      prompt_tol_min_tokens: 10,
      prompt_tol_percent: 5,
      completion_tol_min_tokens: 8,
      completion_tol_percent: 5,
      cache_block_size: 64,
      cache_min_threshold: 128,
      cache_margin_min_tokens: 128,
      cache_margin_percent: 2,
      deduct_hidden_reasoning: false,
    },
    {
      pattern: 'gpt-6,gpt-6.2-sol,gpt-6.2-astra,gpt-6.1-terra,gpt-6-luna',
      tokenizer: 'auto_best',
      exact_mode: false,
      prompt_tol_min_tokens: 32,
      prompt_tol_percent: 15,
      completion_tol_min_tokens: 24,
      completion_tol_percent: 15,
      cache_block_size: 128,
      cache_min_threshold: 1024,
      cache_margin_min_tokens: 256,
      cache_margin_percent: 5,
      deduct_hidden_reasoning: true,
    },
    {
      pattern: 'gpt-5,gpt-4o,gpt-4.1,o3,o4-mini',
      tokenizer: 'o200k_base',
      exact_mode: true,
      prompt_tol_min_tokens: 16,
      prompt_tol_percent: 5,
      completion_tol_min_tokens: 12,
      completion_tol_percent: 5,
      cache_block_size: 128,
      cache_min_threshold: 1024,
      cache_margin_min_tokens: 128,
      cache_margin_percent: 3,
      deduct_hidden_reasoning: true,
    },
  ]
}

const configQuery = createQuery(() => ({
  queryKey: ['token-audit-config'],
  queryFn: () => tokenAuditApi.getConfig(),
}))

const statsQuery = createQuery(() => ({
  queryKey: ['token-audit-stats'],
  queryFn: () => tokenAuditApi.stats(),
  refetchInterval: 10_000,
}))

// 存储与上限状态
let storageMode = $state<TokenAuditStorageMode>('flush_on_exit')
let unlimitedMemory = $state(false)
let maxMemoryMb = $state('2048')
let enableTtl = $state(true)
let ttlMinutes = $state('360')
let unlimitedRecords = $state(false)
let maxRecords = $state('2000')

// 全局分词器与容差配置
let autoAuditUnknownModels = $state(true)
let defaultTokenizer = $state<TokenizerSelection>('auto_best')
let promptTolMin = $state('16')
let promptTolPercent = $state('5')
let completionTolMin = $state('12')
let completionTolPercent = $state('5')
let cacheBlockSize = $state('64')
let cacheMinThreshold = $state('128')
let cacheMarginMin = $state('128')
let cacheMarginPercent = $state('2')
let deductHiddenReasoning = $state(true)
let modelRules = $state<ModelAuditRule[]>(buildDefaultRules())

let hydrated = $state(false)
let savingConfig = $state(false)
let flushing = $state(false)
let clearing = $state(false)

function applyConfigToState(cfg: TokenAuditConfig): void {
  storageMode = cfg.storage_mode
  unlimitedMemory = cfg.unlimited_memory
  maxMemoryMb = String(cfg.max_memory_mb)
  enableTtl = cfg.enable_ttl
  ttlMinutes = String(cfg.ttl_minutes)
  unlimitedRecords = cfg.unlimited_records
  maxRecords = String(cfg.max_records)
  autoAuditUnknownModels = cfg.auto_audit_unknown_models
  defaultTokenizer = cfg.default_tokenizer
  promptTolMin = String(cfg.prompt_tol_min_tokens)
  promptTolPercent = String(cfg.prompt_tol_percent)
  completionTolMin = String(cfg.completion_tol_min_tokens)
  completionTolPercent = String(cfg.completion_tol_percent)
  cacheBlockSize = String(cfg.cache_block_size)
  cacheMinThreshold = String(cfg.cache_min_threshold)
  cacheMarginMin = String(cfg.cache_margin_min_tokens)
  cacheMarginPercent = String(cfg.cache_margin_percent)
  deductHiddenReasoning = cfg.deduct_hidden_reasoning_for_openai
  modelRules = cfg.model_rules.map((r) => ({ ...r }))
}

$effect(() => {
  const cfg = configQuery.data
  if (cfg && !hydrated) {
    applyConfigToState(cfg)
    hydrated = true
  }
})

function formatMemoryBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`
}

function parseOptionalInt(val: string): number | null {
  const t = val.trim()
  if (t === '') return null
  const n = Number(t)
  return Number.isFinite(n) ? Math.max(0, Math.floor(n)) : null
}

function parseOptionalFloat(val: string): number | null {
  const t = val.trim()
  if (t === '') return null
  const n = Number(t)
  return Number.isFinite(n) ? Math.max(0, n) : null
}

function addModelRule(): void {
  modelRules = [
    ...modelRules,
    {
      pattern: '',
      tokenizer: 'auto_best',
      exact_mode: false,
      prompt_tol_min_tokens: null,
      prompt_tol_percent: null,
      completion_tol_min_tokens: null,
      completion_tol_percent: null,
      cache_block_size: null,
      cache_min_threshold: null,
      cache_margin_min_tokens: null,
      cache_margin_percent: null,
      deduct_hidden_reasoning: null,
    },
  ]
}

function removeModelRule(index: number): void {
  modelRules = modelRules.filter((_, i) => i !== index)
}

function restoreDefaultRules(): void {
  modelRules = buildDefaultRules()
  toast.success('已恢复默认模型规则（点击下方「保存所有校验配置」生效）')
}

async function saveAuditConfig(): Promise<void> {
  if (savingConfig) return
  savingConfig = true
  try {
    const payload: TokenAuditConfig = {
      storage_mode: storageMode,
      unlimited_memory: unlimitedMemory,
      max_memory_mb: Math.max(16, Math.floor(Number(maxMemoryMb) || 2048)),
      enable_ttl: enableTtl,
      ttl_minutes: Math.max(1, Math.floor(Number(ttlMinutes) || 360)),
      unlimited_records: unlimitedRecords,
      max_records: Math.max(10, Math.floor(Number(maxRecords) || 2000)),
      auto_audit_unknown_models: autoAuditUnknownModels,
      default_tokenizer: defaultTokenizer,
      prompt_tol_min_tokens: Math.max(0, Math.floor(Number(promptTolMin) || 0)),
      prompt_tol_percent: Math.max(0, Number(promptTolPercent) || 0),
      completion_tol_min_tokens: Math.max(0, Math.floor(Number(completionTolMin) || 0)),
      completion_tol_percent: Math.max(0, Number(completionTolPercent) || 0),
      cache_block_size: Math.max(16, Math.floor(Number(cacheBlockSize) || 64)),
      cache_min_threshold: Math.max(0, Math.floor(Number(cacheMinThreshold) || 128)),
      cache_margin_min_tokens: Math.max(0, Math.floor(Number(cacheMarginMin) || 128)),
      cache_margin_percent: Math.max(0, Number(cacheMarginPercent) || 0),
      deduct_hidden_reasoning_for_openai: deductHiddenReasoning,
      model_rules: modelRules.filter((r) => r.pattern.trim() !== ''),
    }
    const saved = await tokenAuditApi.setConfig(payload)
    applyConfigToState(saved)
    queryClient.setQueryData(['token-audit-config'], saved)
    void statsQuery.refetch()
    void queryClient.invalidateQueries({ queryKey: ['token-audit'] })
    toast.success('本地分词校验配置已保存')
  } catch (error) {
    toast.error(`保存失败：${localizeBackendErrorMessage(error)}`)
  } finally {
    savingConfig = false
  }
}

async function flushSnapshot(): Promise<void> {
  if (flushing) return
  flushing = true
  try {
    const nextStats = await tokenAuditApi.flush()
    queryClient.setQueryData(['token-audit-stats'], nextStats)
    toast.success('已将当前内存缓存与校验记录写入硬盘快照')
  } catch (error) {
    toast.error(`手动落盘失败：${localizeBackendErrorMessage(error)}`)
  } finally {
    flushing = false
  }
}

async function clearAuditData(): Promise<void> {
  if (clearing) return
  clearing = true
  try {
    const nextStats = await tokenAuditApi.clear()
    queryClient.setQueryData(['token-audit-stats'], nextStats)
    void queryClient.invalidateQueries({ queryKey: ['token-audit'] })
    toast.success('已清空本地分词校验记录与缓存块索引')
  } catch (error) {
    toast.error(`清空失败：${localizeBackendErrorMessage(error)}`)
  } finally {
    clearing = false
  }
}

// ── 后台主动外联开关（全部默认关闭） ──
const OUTBOUND_KEYS = [
  {
    key: 'product_update_auto_check_enabled',
    id: 'bg-auto-update',
    title: '自动检查软件更新',
    description: '默认关闭；关闭后启动与后台不再自动联网检查软件更新，仍可在「通用 -> 更新」手动点击检查。',
  },
  {
    key: 'bg_marketplace_auto_refresh_enabled',
    id: 'bg-marketplace-refresh',
    title: '启动与后台自动刷新插件市场',
    description: '默认关闭；关闭后启动及定时任务不会主动连接 GitHub 插件市场，需要时可在插件页手动刷新。',
  },
  {
    key: 'bg_catalog_auto_refresh_enabled',
    id: 'bg-catalog-refresh',
    title: '启动与后台自动同步远程模型目录',
    description: '默认关闭；关闭后直接使用内置离线模型与供应商目录，启动时不向外请求远程目录。',
  },
  {
    key: 'bg_provider_auto_sync_enabled',
    id: 'bg-provider-sync',
    title: '后台自动采样供应商余额与模型清单',
    description: '默认关闭；关闭后后台不再定时轮询已配置供应商的余额接口和模型列表，仅在手动查看或刷新时请求。',
  },
] as const

const autoUpdateQ = createQuery(() => ({
  queryKey: ['setting', 'product_update_auto_check_enabled'],
  queryFn: () => admin.settings.get('product_update_auto_check_enabled'),
}))
const marketplaceQ = createQuery(() => ({
  queryKey: ['setting', 'bg_marketplace_auto_refresh_enabled'],
  queryFn: () => admin.settings.get('bg_marketplace_auto_refresh_enabled'),
}))
const catalogQ = createQuery(() => ({
  queryKey: ['setting', 'bg_catalog_auto_refresh_enabled'],
  queryFn: () => admin.settings.get('bg_catalog_auto_refresh_enabled'),
}))
const providerSyncQ = createQuery(() => ({
  queryKey: ['setting', 'bg_provider_auto_sync_enabled'],
  queryFn: () => admin.settings.get('bg_provider_auto_sync_enabled'),
}))

const outboundQueries: Record<string, { data: string | null | undefined; isPending: boolean }> = {
  get product_update_auto_check_enabled() {
    return autoUpdateQ
  },
  get bg_marketplace_auto_refresh_enabled() {
    return marketplaceQ
  },
  get bg_catalog_auto_refresh_enabled() {
    return catalogQ
  },
  get bg_provider_auto_sync_enabled() {
    return providerSyncQ
  },
}

let savingOutboundKey = $state<string | null>(null)

function isOutboundEnabled(key: string): boolean {
  const raw = outboundQueries[key]?.data ?? ''
  return raw.trim().toLowerCase() === 'true'
}

async function toggleOutbound(key: string, enabled: boolean): Promise<void> {
  if (savingOutboundKey) return
  savingOutboundKey = key
  const serialized = enabled ? 'true' : 'false'
  try {
    await admin.settings.set(key, serialized)
    queryClient.setQueryData(['setting', key], serialized)
  } catch (error) {
    toast.error(`保存外联设置失败：${localizeBackendErrorMessage(error)}`)
  } finally {
    savingOutboundKey = null
  }
}
</script>

<SettingsSection id="token-audit-global-rules" title="全局默认分词器与偏差容差">
  <SettingRow
    title="自动校验未配置规则的模型"
    description="开启后，即使模型未在下方规则表中显式配置，也会按下方默认分词器自动计算并记录校验结果。"
    labelFor="ta-auto-unknown"
    layout="inline">
    <Switch
      id="ta-auto-unknown"
      bind:checked={() => autoAuditUnknownModels, (v: boolean) => (autoAuditUnknownModels = v)}
      disabled={savingConfig} />
  </SettingRow>

  <SettingRow
    title="默认分词器策略"
    description="「自动择优」会同时运行内置离线分词表，自动选择与上游 Usage 总偏差最小的分词表，并在校验详情中列出候选对比。"
    labelFor="ta-default-tokenizer">
    <select
      id="ta-default-tokenizer"
      class="h-9 min-w-[260px] rounded-md border border-input bg-background px-3 text-sm text-foreground outline-none focus:border-ring"
      value={defaultTokenizer}
      disabled={savingConfig}
      onchange={(e) => (defaultTokenizer = (e.currentTarget as HTMLSelectElement).value as TokenizerSelection)}>
      {#each TOKENIZER_OPTIONS as opt (opt.value)}
        <option value={opt.value}>{opt.label}</option>
      {/each}
    </select>
  </SettingRow>

  <SettingRow
    title="输入 Token 偏差容差（最小 Token / 百分比）"
    description="允许偏差取 max(最小 Token, 本地输入 × 百分比%)；超出时标记为疑似篡改。"
    controlSize="setting">
    <div class="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
      <Input type="number" min="0" bind:value={promptTolMin} disabled={savingConfig} class="w-24 font-technical tabular-nums" />
      <span>tok 或</span>
      <Input type="number" min="0" step="0.5" bind:value={promptTolPercent} disabled={savingConfig} class="w-24 font-technical tabular-nums" />
      <span>%</span>
    </div>
  </SettingRow>

  <SettingRow
    title="输出 Token 偏差容差（最小 Token / 百分比）"
    description="允许偏差取 max(最小 Token, 本地输出 × 百分比%)；超出时标记为疑似篡改。"
    controlSize="setting">
    <div class="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
      <Input type="number" min="0" bind:value={completionTolMin} disabled={savingConfig} class="w-24 font-technical tabular-nums" />
      <span>tok 或</span>
      <Input type="number" min="0" step="0.5" bind:value={completionTolPercent} disabled={savingConfig} class="w-24 font-technical tabular-nums" />
      <span>%</span>
    </div>
  </SettingRow>

  <SettingRow
    title="缓存块对齐粒度 & 最低缓存触发阈值"
    description="DeepSeek 为 64-token 对齐 / 128 阈值；OpenAI 为 128-token 对齐 / 1024 阈值（可在下方按模型覆盖）。"
    controlSize="setting">
    <div class="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
      <span>块大小</span>
      <Input type="number" min="16" step="16" bind:value={cacheBlockSize} disabled={savingConfig} class="w-24 font-technical tabular-nums" />
      <span>最低阈值</span>
      <Input type="number" min="0" step="64" bind:value={cacheMinThreshold} disabled={savingConfig} class="w-24 font-technical tabular-nums" />
    </div>
  </SettingRow>

  <SettingRow
    title="缓存超界余量（最小 Token / 百分比）"
    description="上游回报缓存超过本地 LCP + 余量时触发 CACHE_EXCEEDS_LOCAL_LCP 告警。"
    controlSize="setting">
    <div class="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
      <Input type="number" min="0" step="16" bind:value={cacheMarginMin} disabled={savingConfig} class="w-24 font-technical tabular-nums" />
      <span>tok 或</span>
      <Input type="number" min="0" step="0.5" bind:value={cacheMarginPercent} disabled={savingConfig} class="w-24 font-technical tabular-nums" />
      <span>%</span>
    </div>
  </SettingRow>

  <SettingRow
    title="OpenAI 系列自动扣除隐藏思考链 Token"
    description="当上游返回了 reasoning_tokens 且响应体未包含明文思考内容时，输出对比自动扣除隐藏思考链避免误报。"
    labelFor="ta-deduct-reasoning"
    layout="inline">
    <Switch
      id="ta-deduct-reasoning"
      bind:checked={() => deductHiddenReasoning, (v: boolean) => (deductHiddenReasoning = v)}
      disabled={savingConfig} />
  </SettingRow>
</SettingsSection>

<SettingsSection id="token-audit-model-rules" title="按模型自定义分词表与容差规则">
  <div class="mb-3 flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
    <span>按从上到下顺序匹配模型名（逗号分隔多个关键词，不区分大小写）；单个容差留空则继承上方全局默认。</span>
    <div class="flex items-center gap-2">
      <Button type="button" variant="outline" size="sm" onclick={addModelRule}>
        <PlusIcon class="mr-1 size-3.5" />
        新增模型规则
      </Button>
      <Button type="button" variant="ghost" size="sm" onclick={restoreDefaultRules}>
        <RotateCcwIcon class="mr-1 size-3.5" />
        恢复默认规则
      </Button>
    </div>
  </div>

  <div class="flex flex-col gap-3">
    {#each modelRules as rule, idx (idx)}
      <div class="rounded-lg border border-border bg-card/60 p-3.5">
        <div class="flex flex-wrap items-center gap-2.5">
          <div class="min-w-[220px] flex-1">
            <label for={`rule-pattern-${idx}`} class="mb-1 block text-[11px] text-muted-foreground">模型关键词（逗号分隔）</label>
            <Input
              id={`rule-pattern-${idx}`}
              placeholder="例如 gpt-6.2-sol,gpt-6"
              value={rule.pattern}
              oninput={(e) => (rule.pattern = (e.currentTarget as HTMLInputElement).value)}
              class="h-8 font-technical text-xs" />
          </div>

          <div class="min-w-[210px]">
            <label for={`rule-tok-${idx}`} class="mb-1 block text-[11px] text-muted-foreground">分词表</label>
            <select
              id={`rule-tok-${idx}`}
              class="h-8 w-full rounded-md border border-input bg-background px-2.5 text-xs text-foreground outline-none focus:border-ring"
              value={rule.tokenizer}
              onchange={(e) => (rule.tokenizer = (e.currentTarget as HTMLSelectElement).value as TokenizerSelection)}>
              {#each TOKENIZER_OPTIONS as opt (opt.value)}
                <option value={opt.value}>{opt.label}</option>
              {/each}
            </select>
          </div>

          <div class="flex items-center gap-2 pt-4">
            <Switch
              id={`rule-exact-${idx}`}
              bind:checked={() => rule.exact_mode, (v: boolean) => (rule.exact_mode = v)} />
            <label for={`rule-exact-${idx}`} class="cursor-pointer text-xs">
              {rule.exact_mode ? '精确模式' : '参考模式'}
            </label>
          </div>

          <Button
            type="button"
            variant="ghost"
            size="sm"
            class="ml-auto mt-4 h-8 text-destructive hover:text-destructive"
            onclick={() => removeModelRule(idx)}>
            <Trash2Icon class="size-3.5" />
          </Button>
        </div>

        <div class="mt-3 grid grid-cols-2 gap-2 border-t border-border/60 pt-2.5 text-[11px] sm:grid-cols-4">
          <label class="flex flex-col gap-1 text-muted-foreground">
            <span>输入容差(tok)</span>
            <Input
              type="number"
              min="0"
              placeholder="继承"
              value={rule.prompt_tol_min_tokens ?? ''}
              oninput={(e) => (rule.prompt_tol_min_tokens = parseOptionalInt((e.currentTarget as HTMLInputElement).value))}
              class="h-7 font-technical text-xs" />
          </label>
          <label class="flex flex-col gap-1 text-muted-foreground">
            <span>输入容差(%)</span>
            <Input
              type="number"
              min="0"
              step="0.5"
              placeholder="继承"
              value={rule.prompt_tol_percent ?? ''}
              oninput={(e) => (rule.prompt_tol_percent = parseOptionalFloat((e.currentTarget as HTMLInputElement).value))}
              class="h-7 font-technical text-xs" />
          </label>
          <label class="flex flex-col gap-1 text-muted-foreground">
            <span>输出容差(tok)</span>
            <Input
              type="number"
              min="0"
              placeholder="继承"
              value={rule.completion_tol_min_tokens ?? ''}
              oninput={(e) => (rule.completion_tol_min_tokens = parseOptionalInt((e.currentTarget as HTMLInputElement).value))}
              class="h-7 font-technical text-xs" />
          </label>
          <label class="flex flex-col gap-1 text-muted-foreground">
            <span>输出容差(%)</span>
            <Input
              type="number"
              min="0"
              step="0.5"
              placeholder="继承"
              value={rule.completion_tol_percent ?? ''}
              oninput={(e) => (rule.completion_tol_percent = parseOptionalFloat((e.currentTarget as HTMLInputElement).value))}
              class="h-7 font-technical text-xs" />
          </label>
          <label class="flex flex-col gap-1 text-muted-foreground">
            <span>缓存块大小</span>
            <Input
              type="number"
              min="16"
              step="16"
              placeholder="继承"
              value={rule.cache_block_size ?? ''}
              oninput={(e) => (rule.cache_block_size = parseOptionalInt((e.currentTarget as HTMLInputElement).value))}
              class="h-7 font-technical text-xs" />
          </label>
          <label class="flex flex-col gap-1 text-muted-foreground">
            <span>缓存最低阈值</span>
            <Input
              type="number"
              min="0"
              step="64"
              placeholder="继承"
              value={rule.cache_min_threshold ?? ''}
              oninput={(e) => (rule.cache_min_threshold = parseOptionalInt((e.currentTarget as HTMLInputElement).value))}
              class="h-7 font-technical text-xs" />
          </label>
          <label class="flex flex-col gap-1 text-muted-foreground">
            <span>缓存余量(tok)</span>
            <Input
              type="number"
              min="0"
              step="16"
              placeholder="继承"
              value={rule.cache_margin_min_tokens ?? ''}
              oninput={(e) => (rule.cache_margin_min_tokens = parseOptionalInt((e.currentTarget as HTMLInputElement).value))}
              class="h-7 font-technical text-xs" />
          </label>
          <label class="flex flex-col gap-1 text-muted-foreground">
            <span>扣除隐藏思考链</span>
            <select
              class="h-7 rounded-md border border-input bg-background px-2 text-xs text-foreground"
              value={rule.deduct_hidden_reasoning === null ? 'inherit' : rule.deduct_hidden_reasoning ? 'true' : 'false'}
              onchange={(e) => {
                const v = (e.currentTarget as HTMLSelectElement).value
                rule.deduct_hidden_reasoning = v === 'inherit' ? null : v === 'true'
              }}>
              <option value="inherit">继承全局</option>
              <option value="true">是</option>
              <option value="false">否</option>
            </select>
          </label>
        </div>
      </div>
    {/each}
  </div>
</SettingsSection>

<SettingsSection id="token-audit-storage" title="本地分词校验 — 存储与落盘模式">
  <SettingRow
    title="落盘模式"
    description="纯内存：永不写盘；主内存（推荐）：运行期零写盘、退出时一次性原子落盘；普通落盘：每次校验实时写盘。">
    <SegmentedControl
      id="token-audit-storage-mode"
      options={storageOptions}
      value={storageMode}
      onValueChange={(v: TokenAuditStorageMode) => (storageMode = v)}
      ariaLabel="落盘模式"
      disabled={savingConfig || configQuery.isPending} />
  </SettingRow>

  <SettingRow
    title="当前内存与索引状态"
    description="基于链式块哈希索引（O(当前请求块数) 查表，不重算历史）">
    <div class="flex flex-wrap items-center gap-x-4 gap-y-1.5 text-xs text-muted-foreground font-technical tabular-nums">
      {#if statsQuery.data}
        <span>内存估算：<strong class="text-foreground">{formatMemoryBytes(statsQuery.data.estimated_memory_bytes)}</strong></span>
        <span>缓存块：<strong class="text-foreground">{statsQuery.data.block_count}</strong></span>
        <span>校验记录：<strong class="text-foreground">{statsQuery.data.record_count}</strong></span>
        <span>
          上次落盘：<strong class="text-foreground"
            >{statsQuery.data.last_flushed_at ? formatLogTime(statsQuery.data.last_flushed_at) : '尚未落盘'}</strong>
        </span>
      {:else}
        <Spinner /> 加载状态中…
      {/if}
    </div>
  </SettingRow>

  <SettingRow title="快照操作" description="手动立即保存当前内存索引到 data/state/token-audit-snapshot.json，或一键清空。">
    <div class="flex flex-wrap items-center gap-2">
      <Button type="button" variant="outline" size="sm" disabled={flushing} onclick={() => void flushSnapshot()}>
        {#if flushing}<Spinner data-icon="inline-start" />{/if}
        立即手动落盘
      </Button>
      <Button type="button" variant="outline" size="sm" disabled={clearing} onclick={() => void clearAuditData()}>
        {#if clearing}<Spinner data-icon="inline-start" />{/if}
        清空缓存与记录
      </Button>
    </div>
  </SettingRow>
</SettingsSection>

<SettingsSection id="token-audit-limits" title="内存上限、过期策略与条数限制">
  <SettingRow
    title="不限内存上限"
    description="开启后不再按内存大小自动淘汰旧缓存块（适合大内存机器，注意结合过期策略使用）。"
    labelFor="ta-unlimited-mem"
    layout="inline">
    <Switch
      id="ta-unlimited-mem"
      bind:checked={() => unlimitedMemory, (v: boolean) => (unlimitedMemory = v)}
      disabled={savingConfig} />
  </SettingRow>

  {#if !unlimitedMemory}
    <SettingRow
      nested
      title="最大内存上限（MB）"
      description="默认 2048 MB（2 GB）；超过上限时优先淘汰最久未使用的缓存块。"
      labelFor="ta-max-mem"
      controlSize="setting">
      <Input
        id="ta-max-mem"
        type="number"
        min="16"
        max="65536"
        step="64"
        bind:value={maxMemoryMb}
        disabled={savingConfig}
        class="w-36 font-technical tabular-nums" />
    </SettingRow>
  {/if}

  <SettingRow
    title="允许缓存块过期（TTL）"
    description="推荐开启；超过设定时间未再命中的缓存块会自动过期，避免云端已淘汰的冷前缀误报「吞缓存」。"
    labelFor="ta-enable-ttl"
    layout="inline">
    <Switch
      id="ta-enable-ttl"
      bind:checked={() => enableTtl, (v: boolean) => (enableTtl = v)}
      disabled={savingConfig} />
  </SettingRow>

  {#if enableTtl}
    <SettingRow
      nested
      title="缓存块过期时间（分钟）"
      description="默认 360 分钟（6 小时）；每次命中该前缀块时会自动续期。"
      labelFor="ta-ttl-minutes"
      controlSize="setting">
      <Input
        id="ta-ttl-minutes"
        type="number"
        min="1"
        max="43200"
        step="30"
        bind:value={ttlMinutes}
        disabled={savingConfig}
        class="w-36 font-technical tabular-nums" />
    </SettingRow>
  {/if}

  <SettingRow
    title="不限校验记录条数"
    description="开启后保留全部校验明细，仅受上方总内存上限约束。"
    labelFor="ta-unlimited-records"
    layout="inline">
    <Switch
      id="ta-unlimited-records"
      bind:checked={() => unlimitedRecords, (v: boolean) => (unlimitedRecords = v)}
      disabled={savingConfig} />
  </SettingRow>

  {#if !unlimitedRecords}
    <SettingRow
      nested
      title="最大保留校验记录条数"
      description="默认 2000 条；超出后自动滚动移除最早的记录。"
      labelFor="ta-max-records"
      controlSize="setting">
      <Input
        id="ta-max-records"
        type="number"
        min="10"
        max="1000000"
        step="100"
        bind:value={maxRecords}
        disabled={savingConfig}
        class="w-36 font-technical tabular-nums" />
    </SettingRow>
  {/if}

  <div class="flex justify-end pt-2">
    <Button type="button" disabled={savingConfig || configQuery.isPending} onclick={() => void saveAuditConfig()}>
      {#if savingConfig}<Spinner data-icon="inline-start" />{/if}
      保存所有校验配置
    </Button>
  </div>
</SettingsSection>

<SettingsSection id="privacy-outbound" title="隐私与后台主动外联控制">
  {#each OUTBOUND_KEYS as item (item.key)}
    <SettingRow title={item.title} description={item.description} labelFor={item.id} layout="inline">
      <Switch
        id={item.id}
        checked={isOutboundEnabled(item.key)}
        disabled={savingOutboundKey !== null || outboundQueries[item.key]?.isPending}
        onCheckedChange={(checked: boolean) => void toggleOutbound(item.key, checked)} />
    </SettingRow>
  {/each}
</SettingsSection>
