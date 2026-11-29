<script lang="ts">
import { createQuery, useQueryClient } from '@tanstack/svelte-query'
import { toast } from 'svelte-sonner'
import RotateCcwIcon from '@lucide/svelte/icons/rotate-ccw'
import { admin } from '#lib/admin-client.js'
import { localizeBackendErrorMessage } from '#lib/backend-error.js'
import SettingRow from '#lib/components/setting-row.svelte'
import SettingsSection from '#lib/components/settings/settings-section.svelte'
import { Button } from '#lib/components/ui/button/index.js'
import { Input } from '#lib/components/ui/input/index.js'
import { Spinner } from '#lib/components/ui/spinner/index.js'
import { Switch } from '#lib/components/ui/switch/index.js'

const queryClient = useQueryClient()

const OUTBOUND_KEYS = [
  {
    key: 'product_update_auto_check_enabled',
    id: 'upd-auto-check',
    title: '自动检查软件更新',
    description: '默认关闭；关闭后启动与后台不再自动联网检查软件更新，仍可在「通用 -> 更新」手动点击检查。',
  },
  {
    key: 'vendor_plugins_page_auto_refresh_enabled',
    id: 'upd-vendor-page-auto-refresh',
    title: '打开「供应商插件」页时自动检查插件更新',
    description: '默认关闭；关闭后进入「供应商插件」页直接展示本地缓存与内置插件，不再自动联网或锁定右上角「检查更新」按钮，需手动点击检查。',
  },
  {
    key: 'bg_marketplace_auto_refresh_enabled',
    id: 'upd-marketplace-bg-refresh',
    title: '启动与后台定时自动刷新插件市场',
    description: '默认关闭；关闭后启动及定时任务不会主动连接 GitHub 插件市场。',
  },
  {
    key: 'bg_catalog_auto_refresh_enabled',
    id: 'upd-catalog-bg-refresh',
    title: '启动与后台自动同步远程模型目录',
    description: '默认关闭；关闭后直接使用内置离线模型与供应商目录，启动时不向外请求远程目录。',
  },
  {
    key: 'bg_provider_auto_sync_enabled',
    id: 'upd-provider-bg-sync',
    title: '后台自动采样供应商余额与模型清单',
    description: '默认关闭；关闭后后台不再定时轮询已配置供应商的余额接口和模型列表，仅在手动查看或刷新时请求。',
  },
] as const

const autoUpdateQ = createQuery(() => ({
  queryKey: ['setting', 'product_update_auto_check_enabled'],
  queryFn: () => admin.settings.get('product_update_auto_check_enabled'),
}))
const vendorPageQ = createQuery(() => ({
  queryKey: ['setting', 'vendor_plugins_page_auto_refresh_enabled'],
  queryFn: () => admin.settings.get('vendor_plugins_page_auto_refresh_enabled'),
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
  get vendor_plugins_page_auto_refresh_enabled() {
    return vendorPageQ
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
    toast.error(`保存设置失败：${localizeBackendErrorMessage(error)}`)
  } finally {
    savingOutboundKey = null
  }
}

// ── 插件市场请求与连接超时（默认与上游一致：请求 60 秒，连接不单独限制） ──
const reqTimeoutQ = createQuery(() => ({
  queryKey: ['setting', 'marketplace_request_timeout_secs'],
  queryFn: () => admin.settings.get('marketplace_request_timeout_secs'),
}))
const connTimeoutQ = createQuery(() => ({
  queryKey: ['setting', 'marketplace_connect_timeout_secs'],
  queryFn: () => admin.settings.get('marketplace_connect_timeout_secs'),
}))

let reqTimeoutDraft = $state('60')
let connTimeoutDraft = $state('')
let hydratedTimeouts = $state(false)
let savingTimeouts = $state(false)

$effect(() => {
  if (!hydratedTimeouts && reqTimeoutQ.data !== undefined && connTimeoutQ.data !== undefined) {
    reqTimeoutDraft = (reqTimeoutQ.data ?? '').trim() || '60'
    connTimeoutDraft = (connTimeoutQ.data ?? '').trim()
    hydratedTimeouts = true
  }
})

async function saveTimeouts(): Promise<void> {
  if (savingTimeouts) return
  const parsedReq = Math.max(5, Math.min(600, Math.floor(Number(reqTimeoutDraft) || 60)))
  const rawConn = connTimeoutDraft.trim()
  const serializedConn =
    rawConn === '' ? '' : String(Math.max(1, Math.min(300, Math.floor(Number(rawConn) || 15))))
  savingTimeouts = true
  try {
    await admin.settings.set('marketplace_request_timeout_secs', String(parsedReq))
    await admin.settings.set('marketplace_connect_timeout_secs', serializedConn)
    reqTimeoutDraft = String(parsedReq)
    connTimeoutDraft = serializedConn
    queryClient.setQueryData(['setting', 'marketplace_request_timeout_secs'], String(parsedReq))
    queryClient.setQueryData(['setting', 'marketplace_connect_timeout_secs'], serializedConn)
    toast.success('插件市场超时设置已保存')
  } catch (error) {
    toast.error(`保存超时设置失败：${localizeBackendErrorMessage(error)}`)
  } finally {
    savingTimeouts = false
  }
}

function resetTimeoutsToUpstream(): void {
  reqTimeoutDraft = '60'
  connTimeoutDraft = ''
  void saveTimeouts()
}
</script>

<SettingsSection id="updates-outbound-controls" title="更新检查与后台外联控制">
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

<SettingsSection id="updates-marketplace-timeouts" title="插件市场网络超时">
  <SettingRow
    title="单次请求超时（秒）"
    description="上游默认 60 秒（范围 5–600 秒）；网络较差时调小可加快失败释放，避免「检查更新」长时间转圈。"
    labelFor="upd-req-timeout"
    controlSize="setting">
    <Input
      id="upd-req-timeout"
      type="number"
      min="5"
      max="600"
      step="5"
      bind:value={reqTimeoutDraft}
      disabled={savingTimeouts}
      class="w-36 font-technical tabular-nums" />
  </SettingRow>

  <SettingRow
    title="TCP/TLS 连接超时（秒）"
    description="留空表示与上游默认一致（不单独限制，沿用上方请求超时）；可填入正整数（1–300 秒，例如 15）。"
    labelFor="upd-conn-timeout"
    controlSize="setting">
    <Input
      id="upd-conn-timeout"
      type="number"
      min="1"
      max="300"
      step="5"
      placeholder="上游默认（留空）"
      bind:value={connTimeoutDraft}
      disabled={savingTimeouts}
      class="w-44 font-technical tabular-nums" />
  </SettingRow>

  <div class="flex flex-wrap items-center justify-end gap-2 pt-2">
    <Button type="button" variant="outline" size="sm" disabled={savingTimeouts} onclick={resetTimeoutsToUpstream}>
      <RotateCcwIcon class="mr-1.5 size-3.5" />
      恢复上游默认（60s）
    </Button>
    <Button type="button" size="sm" disabled={savingTimeouts} onclick={() => void saveTimeouts()}>
      {#if savingTimeouts}<Spinner data-icon="inline-start" />{/if}
      保存超时设置
    </Button>
  </div>
</SettingsSection>
