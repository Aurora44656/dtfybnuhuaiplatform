<script lang="ts">
import { createQuery, useQueryClient } from '@tanstack/svelte-query'
import { toast } from 'svelte-sonner'
import {
  diskIoApi,
  type DiskIoConfig,
  type DiskIoPreset,
  type FlightRecorderStorageMode,
  type LogStorageMode,
  type ResourceHistoryMode,
  type SqliteSyncMode,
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

const presetOptions: readonly SegmentedControlOption<DiskIoPreset>[] = [
  { value: 'standard', label: '标准默认' },
  { value: 'low_io', label: '低落盘（推荐）' },
  { value: 'minimal_disk', label: '极限少落盘' },
  { value: 'custom', label: '自定义' },
]

const logModeOptions: readonly SegmentedControlOption<LogStorageMode>[] = [
  { value: 'realtime', label: '实时写盘' },
  { value: 'buffered', label: '内存缓冲（达上限/退出落盘）' },
  { value: 'memory_only', label: '纯内存（不写文件）' },
]

const resourceModeOptions: readonly SegmentedControlOption<ResourceHistoryMode>[] = [
  { value: 'realtime', label: '每分钟落盘' },
  { value: 'flush_on_exit', label: '退出前落盘' },
  { value: 'memory_only', label: '纯内存' },
]

const flightRecorderOptions: readonly SegmentedControlOption<FlightRecorderStorageMode>[] = [
  { value: 'full', label: '完整记录' },
  { value: 'errors_only', label: '仅错误落盘' },
  { value: 'off', label: '关闭' },
]

const sqliteSyncOptions: readonly SegmentedControlOption<SqliteSyncMode>[] = [
  { value: 'full', label: 'FULL（每事务 fsync）' },
  { value: 'normal', label: 'NORMAL（页缓存合并）' },
]

const configQuery = createQuery(() => ({
  queryKey: ['disk-io-config'],
  queryFn: () => diskIoApi.getConfig(),
}))

const statsQuery = createQuery(() => ({
  queryKey: ['disk-io-stats'],
  queryFn: () => diskIoApi.stats(),
  refetchInterval: 10_000,
}))

let hydrated = $state(false)
let saving = $state(false)
let flushing = $state(false)

let preset = $state<DiskIoPreset>('standard')
let logMode = $state<LogStorageMode>('realtime')
let logBufferMaxMb = $state('16')
let resourceHistoryMode = $state<ResourceHistoryMode>('realtime')
let flightRecorderMode = $state<FlightRecorderStorageMode>('full')
let sqliteSyncMode = $state<SqliteSyncMode>('full')
let observationBatchBoost = $state(false)

function applyFromConfig(cfg: DiskIoConfig) {
  preset = cfg.preset
  logMode = cfg.log_mode
  logBufferMaxMb = String(cfg.log_buffer_max_mb)
  resourceHistoryMode = cfg.resource_history_mode
  flightRecorderMode = cfg.flight_recorder_mode
  sqliteSyncMode = cfg.sqlite_sync_mode
  observationBatchBoost = cfg.observation_batch_boost
}

$effect(() => {
  const cfg = configQuery.data
  if (!cfg || hydrated) return
  applyFromConfig(cfg)
  hydrated = true
})

function buildPayload(): DiskIoConfig {
  const parsedMb = Number.parseInt(String(logBufferMaxMb ?? '').trim(), 10)
  const clampedMb = Number.isFinite(parsedMb) ? Math.min(512, Math.max(1, parsedMb)) : 16
  return {
    preset,
    log_mode: logMode,
    log_buffer_max_mb: clampedMb,
    resource_history_mode: resourceHistoryMode,
    flight_recorder_mode: flightRecorderMode,
    sqlite_sync_mode: sqliteSyncMode,
    observation_batch_boost: observationBatchBoost,
  }
}

async function saveConfig(override?: DiskIoConfig) {
  if (!hydrated || saving) return
  saving = true
  try {
    const payload = override ?? buildPayload()
    const saved = await diskIoApi.setConfig(payload)
    applyFromConfig(saved)
    queryClient.setQueryData(['disk-io-config'], saved)
    await queryClient.invalidateQueries({ queryKey: ['disk-io-stats'] })
    toast.success('磁盘写入策略已保存并生效')
  } catch (error) {
    if (configQuery.data) {
      applyFromConfig(configQuery.data)
    }
    toast.error(localizeBackendErrorMessage(error))
  } finally {
    saving = false
  }
}

function applyPreset(next: Exclude<DiskIoPreset, 'custom'>) {
  const mb = Number.parseInt(String(logBufferMaxMb ?? '').trim(), 10)
  const currentMb = Number.isFinite(mb) ? Math.min(512, Math.max(1, mb)) : 16
  let cfg: DiskIoConfig
  if (next === 'low_io') {
    cfg = {
      preset: 'low_io',
      log_mode: 'buffered',
      log_buffer_max_mb: currentMb,
      resource_history_mode: 'flush_on_exit',
      flight_recorder_mode: 'errors_only',
      sqlite_sync_mode: 'normal',
      observation_batch_boost: true,
    }
  } else if (next === 'minimal_disk') {
    cfg = {
      preset: 'minimal_disk',
      log_mode: 'memory_only',
      log_buffer_max_mb: currentMb,
      resource_history_mode: 'memory_only',
      flight_recorder_mode: 'off',
      sqlite_sync_mode: 'normal',
      observation_batch_boost: true,
    }
  } else {
    cfg = {
      preset: 'standard',
      log_mode: 'realtime',
      log_buffer_max_mb: currentMb,
      resource_history_mode: 'realtime',
      flight_recorder_mode: 'full',
      sqlite_sync_mode: 'full',
      observation_batch_boost: false,
    }
  }
  applyFromConfig(cfg)
  void saveConfig(cfg)
}

async function flushNow() {
  if (flushing) return
  flushing = true
  try {
    const stats = await diskIoApi.flush()
    queryClient.setQueryData(['disk-io-stats'], stats)
    toast.success('已将内存日志与资源检查点一次性落盘')
  } catch (error) {
    toast.error(localizeBackendErrorMessage(error))
  } finally {
    flushing = false
  }
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`
  return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`
}

</script>

<SettingsSection id="disk-io-settings" title="磁盘写入与低落盘模式">
  <p class="section-hint">
    统一控制日志文件缓冲、资源监控环形文件、飞行记录器与 SQLite 同步策略。所有设置实时生效，无需重启；在进程被强杀或断电时，尚未落盘的内存缓冲数据会丢失。
  </p>
  {#if configQuery.isPending && !hydrated}
    <div class="loading-row">
      <Spinner />
      <span>正在加载磁盘写入配置…</span>
    </div>
  {:else}
    <SettingRow
      title="快速预设"
      description={preset === 'custom'
        ? '当前为自定义组合；点击预设可一键切换全部子项。'
        : '选择低落盘模式可大幅减少 SSD 写入次数，同时保留 SQLite 历史与统计功能。'}>
      <SegmentedControl
        options={presetOptions}
        value={preset}
        disabled={saving}
        onValueChange={(value) => {
          if (value === 'standard' || value === 'low_io' || value === 'minimal_disk') {
            applyPreset(value)
          }
        }} />
    </SettingRow>

    <SettingRow
      title="进程日志文件模式"
      description="内存缓冲模式下，日志先留在内存，达到下方上限时一次性落盘，并在程序正常退出前自动落盘。">
      <SegmentedControl
        options={logModeOptions}
        value={logMode}
        disabled={saving}
        onValueChange={(value) => {
          if (!value) return
          logMode = value
          preset = 'custom'
          void saveConfig()
        }} />
    </SettingRow>

    {#if logMode === 'buffered'}
      <SettingRow
        title="日志内存缓冲上限（MB）"
        description="允许范围 1 ~ 512 MB（默认 16 MB）。缓冲字节数达到该上限时一次性写入当天日志文件并清空缓冲。">
        <div class="inline-actions">
          <Input
            type="number"
            min={1}
            max={512}
            step={1}
            class="w-28"
            bind:value={logBufferMaxMb}
            disabled={saving} />
          <Button variant="outline" size="sm" disabled={saving} onclick={() => saveConfig()}>
            {#if saving}<Spinner class="mr-1.5" />{/if}
            保存上限
          </Button>
        </div>
      </SettingRow>
    {/if}

    <SettingRow
      title="资源监控环形文件"
      description="默认每分钟写入一次 diagnostics 环形文件；改为退出前落盘或纯内存可消除空闲期定时写盘。">
      <SegmentedControl
        options={resourceModeOptions}
        value={resourceHistoryMode}
        disabled={saving}
        onValueChange={(value) => {
          if (!value) return
          resourceHistoryMode = value
          preset = 'custom'
          void saveConfig()
        }} />
    </SettingRow>

    <SettingRow
      title="常驻飞行记录器（抓包）"
      description="仅错误落盘会跳过正常请求的 1 小时滚动桶写盘，仅在请求失败/拒绝时固化错误清单；关闭则完全不写盘。">
      <SegmentedControl
        options={flightRecorderOptions}
        value={flightRecorderMode}
        disabled={saving}
        onValueChange={(value) => {
          if (!value) return
          flightRecorderMode = value
          preset = 'custom'
          void saveConfig()
        }} />
    </SettingRow>

    <SettingRow
      title="SQLite 主库同步模式（PRAGMA synchronous）"
      description="WAL 模式下使用 NORMAL 可取消每笔事务的强制 fsync，交由系统页缓存合并写盘，完整保留历史与统计。">
      <SegmentedControl
        options={sqliteSyncOptions}
        value={sqliteSyncMode}
        disabled={saving}
        onValueChange={(value) => {
          if (!value) return
          sqliteSyncMode = value
          preset = 'custom'
          void saveConfig()
        }} />
    </SettingRow>

    <SettingRow
      title="增强观测写队列批量合并"
      description="提高观测写队列单批打包上限（从 6 条 / 8 KiB 提升至 32 条 / 64 KiB），减少并发请求下的 SQLite 事务提交次数。">
      <Switch
        checked={observationBatchBoost}
        disabled={saving}
        onCheckedChange={(checked) => {
          observationBatchBoost = checked
          preset = 'custom'
          void saveConfig()
        }} />
    </SettingRow>

    <SettingRow
      title="内存缓冲状态与手动落盘"
      description={statsQuery.data
        ? `当前日志缓冲：${formatBytes(statsQuery.data.log_buffered_bytes)} / ${formatBytes(statsQuery.data.log_buffer_limit_bytes)} · 已落盘 ${statsQuery.data.log_flush_count} 次${statsQuery.data.log_last_flushed_at ? ` · 上次落盘 ${formatLogTime(statsQuery.data.log_last_flushed_at)}` : ''}${statsQuery.data.log_dropped_bytes > 0 ? ` · 纯内存丢弃 ${formatBytes(statsQuery.data.log_dropped_bytes)}` : ''}`
        : '读取运行期缓冲状态…'}>
      <Button variant="outline" size="sm" disabled={flushing || saving} onclick={flushNow}>
        {#if flushing}<Spinner class="mr-1.5" />{/if}
        立即落盘
      </Button>
    </SettingRow>
  {/if}
</SettingsSection>

<style>
.section-hint {
  margin: 0 0 0.75rem;
  font-size: 0.8125rem;
  color: var(--muted-foreground);
  line-height: 1.5;
}

.loading-row {
  display: flex;
  align-items: center;
  gap: 0.5rem;
  color: var(--muted-foreground);
  font-size: 0.875rem;
}

.inline-actions {
  display: flex;
  align-items: center;
  gap: 0.5rem;
}
</style>
