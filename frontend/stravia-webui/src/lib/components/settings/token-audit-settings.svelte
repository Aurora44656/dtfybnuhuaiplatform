<script lang="ts">
import { createQuery, useQueryClient } from '@tanstack/svelte-query'
import { toast } from 'svelte-sonner'
import {
  admin,
  tokenAuditApi,
  type TokenAuditConfig,
  type TokenAuditStorageMode,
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

const configQuery = createQuery(() => ({
  queryKey: ['token-audit-config'],
  queryFn: () => tokenAuditApi.getConfig(),
}))

const statsQuery = createQuery(() => ({
  queryKey: ['token-audit-stats'],
  queryFn: () => tokenAuditApi.stats(),
  refetchInterval: 10_000,
}))

let storageMode = $state<TokenAuditStorageMode>('flush_on_exit')
let unlimitedMemory = $state(false)
let maxMemoryMb = $state('2048')
let enableTtl = $state(true)
let ttlMinutes = $state('360')
let unlimitedRecords = $state(false)
let maxRecords = $state('2000')
let hydrated = $state(false)

let savingConfig = $state(false)
let flushing = $state(false)
let clearing = $state(false)

$effect(() => {
  const cfg = configQuery.data
  if (cfg && !hydrated) {
    storageMode = cfg.storage_mode
    unlimitedMemory = cfg.unlimited_memory
    maxMemoryMb = String(cfg.max_memory_mb)
    enableTtl = cfg.enable_ttl
    ttlMinutes = String(cfg.ttl_minutes)
    unlimitedRecords = cfg.unlimited_records
    maxRecords = String(cfg.max_records)
    hydrated = true
  }
})

function formatMemoryBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`
}

async function saveAuditConfig(): Promise<void> {
  if (savingConfig) return
  const parsedMem = Math.max(16, Math.floor(Number(maxMemoryMb) || 2048))
  const parsedTtl = Math.max(1, Math.floor(Number(ttlMinutes) || 360))
  const parsedRec = Math.max(10, Math.floor(Number(maxRecords) || 2000))
  savingConfig = true
  try {
    const payload: TokenAuditConfig = {
      storage_mode: storageMode,
      unlimited_memory: unlimitedMemory,
      max_memory_mb: parsedMem,
      enable_ttl: enableTtl,
      ttl_minutes: parsedTtl,
      unlimited_records: unlimitedRecords,
      max_records: parsedRec,
    }
    const saved = await tokenAuditApi.setConfig(payload)
    storageMode = saved.storage_mode
    unlimitedMemory = saved.unlimited_memory
    maxMemoryMb = String(saved.max_memory_mb)
    enableTtl = saved.enable_ttl
    ttlMinutes = String(saved.ttl_minutes)
    unlimitedRecords = saved.unlimited_records
    maxRecords = String(saved.max_records)
    queryClient.setQueryData(['token-audit-config'], saved)
    void statsQuery.refetch()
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
    description="基于 64-token 128-bit 链式块哈希索引（O(当前请求块数) 查表，不重算历史）">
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
      description="默认 2048 MB（2 GB）；超过上限时优先淘汰最久未使用的 64-token 缓存块。"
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

  <div class="flex justify-end border-t border-border/60 px-4 py-3">
    <Button type="button" size="sm" disabled={savingConfig || configQuery.isPending} onclick={() => void saveAuditConfig()}>
      {#if savingConfig}<Spinner data-icon="inline-start" />{/if}
      保存校验与存储配置
    </Button>
  </div>
</SettingsSection>

<SettingsSection id="bg-outbound-control" title="启动与后台主动外联控制">
  {#each OUTBOUND_KEYS as item (item.key)}
    <SettingRow title={item.title} description={item.description} labelFor={item.id} layout="inline">
      {#if savingOutboundKey === item.key}<Spinner class="shrink-0" />{/if}
      <Switch
        id={item.id}
        bind:checked={() => isOutboundEnabled(item.key), (v: boolean) => void toggleOutbound(item.key, v)}
        disabled={savingOutboundKey !== null || outboundQueries[item.key]?.isPending} />
    </SettingRow>
  {/each}
</SettingsSection>
