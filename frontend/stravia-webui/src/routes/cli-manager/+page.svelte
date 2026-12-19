<script lang="ts">
import { page } from '$app/state'
import { createQuery } from '@tanstack/svelte-query'
import { toast } from 'svelte-sonner'
import CheckCircle2Icon from '@lucide/svelte/icons/check-circle-2'
import EyeIcon from '@lucide/svelte/icons/eye'
import GlobeIcon from '@lucide/svelte/icons/globe'
import HistoryIcon from '@lucide/svelte/icons/history'
import RefreshCwIcon from '@lucide/svelte/icons/refresh-cw'
import RotateCcwIcon from '@lucide/svelte/icons/rotate-ccw'
import SaveIcon from '@lucide/svelte/icons/save'
import TerminalSquareIcon from '@lucide/svelte/icons/terminal-square'
import Undo2Icon from '@lucide/svelte/icons/undo-2'
import {
  cliManagerApi,
  type ClaudeCodeOptions,
  type CliAppId,
  type CliFileDiffPreview,
  type CodexOptions,
} from '#lib/admin-client.js'
import { localizeBackendErrorMessage } from '#lib/backend-error.js'
import CliManagerMcpTab from '#lib/components/cli-manager-mcp-tab.svelte'
import CliManagerPromptsTab from '#lib/components/cli-manager-prompts-tab.svelte'
import CliManagerSkillsTab from '#lib/components/cli-manager-skills-tab.svelte'
import ModelCombobox from '#lib/components/model-combobox.svelte'
import PageHeader from '#lib/components/page-header.svelte'
import RoutePage from '#lib/components/route-page.svelte'
import { Badge } from '#lib/components/ui/badge/index.js'
import { Button } from '#lib/components/ui/button/index.js'
import { Input } from '#lib/components/ui/input/index.js'
import { Spinner } from '#lib/components/ui/spinner/index.js'
import { Switch } from '#lib/components/ui/switch/index.js'

type ManagerTab = 'config' | 'mcp' | 'prompts' | 'skills'

let activeTab = $state<ManagerTab>('config')
let selectedProjectId = $state('')
let selectedApiKeyId = $state('')
let gatewayBaseUrl = $state('http://127.0.0.1:23471')
let backupFilterApp = $state<'' | CliAppId>('')

let initializedFromContext = $state(false)
let claudeHydrated = $state(false)
let codexHydrated = $state(false)

let claudeForm = $state<ClaudeCodeOptions>({
  base_url: 'http://127.0.0.1:23471',
  api_key: '',
  model: '',
  small_fast_model: '',
  haiku_model: '',
  sonnet_model: '',
  opus_model: '',
  disable_nonessential_traffic: true,
  disable_telemetry: true,
  extra_env: {},
})
let claudeExtraEnvText = $state('')

let codexForm = $state<CodexOptions>({
  base_url: 'http://127.0.0.1:23471/v1',
  api_key: '',
  provider_name: 'stravia',
  model: '',
  reasoning_effort: '',
  web_search: 'disabled',
  wire_api: 'responses',
  disable_response_storage: true,
  approval_policy: '',
  sandbox_mode: '',
  write_auth_json: false,
})
let codexWebSearchManualOverride = $state(false)

let busyApp = $state<CliAppId | null>(null)
let restoringBackupId = $state<string | null>(null)
let diffModalApp = $state<CliAppId | null>(null)
let diffFiles = $state<CliFileDiffPreview[]>([])

const contextQuery = createQuery(() => ({
  queryKey: ['cli-manager', 'context'],
  queryFn: () => cliManagerApi.getContext(),
}))

const appsQuery = createQuery(() => ({
  queryKey: ['cli-manager', 'apps', selectedProjectId],
  queryFn: () => cliManagerApi.listApps(selectedProjectId || undefined),
}))

const backupsQuery = createQuery(() => ({
  queryKey: ['cli-manager', 'backups', backupFilterApp],
  queryFn: () => cliManagerApi.listBackups(backupFilterApp || undefined),
}))

const context = $derived(contextQuery.data)
const projects = $derived(context?.projects ?? [])
const allApiKeys = $derived(context?.api_keys ?? [])
const models = $derived(context?.models ?? [])
const apps = $derived(appsQuery.data?.apps ?? [])
const backups = $derived(backupsQuery.data?.backups ?? [])

const selectedProject = $derived(projects.find((p) => p.id === selectedProjectId) ?? null)
const filteredApiKeys = $derived(
  selectedProjectId ? allApiKeys.filter((k) => k.project_id === selectedProjectId) : allApiKeys,
)
const claudeSummary = $derived(apps.find((a) => a.app === 'claude-code') ?? null)
const codexSummary = $derived(apps.find((a) => a.app === 'codex') ?? null)

const effectiveWebSearchEnabled = $derived(
  selectedProject ? selectedProject.web_search_enabled : (context?.global_web_search_enabled ?? false),
)
const effectiveWebSearchStatus = $derived(
  selectedProject
    ? selectedProject.web_search_status
    : context?.global_web_search_enabled
      ? 'available'
      : 'disabled',
)

function serializeExtraEnv(env: Record<string, string>): string {
  return Object.entries(env)
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([k, v]) => `${k}=${v}`)
    .join('\n')
}

function parseExtraEnv(raw: string): Record<string, string> {
  const out: Record<string, string> = {}
  for (const line of raw.split(/\r?\n/)) {
    const trimmed = line.trim()
    if (!trimmed || trimmed.startsWith('#')) continue
    const idx = trimmed.indexOf('=')
    if (idx <= 0) continue
    const key = trimmed.slice(0, idx).trim()
    const value = trimmed.slice(idx + 1).trim()
    if (key) out[key] = value
  }
  return out
}

function normalizeGatewayBase(raw: string): string {
  return (raw.trim() || 'http://127.0.0.1:23471').replace(/\/+$/, '')
}

function hydrateClaudeFromDisk(force = false): void {
  const opts = claudeSummary?.claude_options
  if (!opts || (claudeHydrated && !force)) return
  claudeForm = {
    ...opts,
    base_url: opts.base_url.trim() || normalizeGatewayBase(gatewayBaseUrl),
    extra_env: { ...opts.extra_env },
  }
  claudeExtraEnvText = serializeExtraEnv(opts.extra_env)
  claudeHydrated = true
}

function hydrateCodexFromDisk(force = false): void {
  const opts = codexSummary?.codex_options
  if (!opts || (codexHydrated && !force)) return
  codexForm = {
    ...opts,
    base_url: opts.base_url.trim() || `${normalizeGatewayBase(gatewayBaseUrl)}/v1`,
  }
  codexWebSearchManualOverride = false
  codexHydrated = true
}

$effect(() => {
  if (!context || initializedFromContext) return
  gatewayBaseUrl = normalizeGatewayBase(context.default_base_url)
  const urlProjectId = page.url.searchParams.get('project_id') ?? ''
  if (urlProjectId && context.projects.some((p) => p.id === urlProjectId)) {
    selectedProjectId = urlProjectId
  } else if (context.projects.length > 0) {
    selectedProjectId = context.projects[0].id
  }
  initializedFromContext = true
})

$effect(() => {
  if (filteredApiKeys.length === 0) {
    selectedApiKeyId = ''
    return
  }
  if (!filteredApiKeys.some((k) => k.id === selectedApiKeyId)) {
    const preferred = filteredApiKeys.find((k) => k.is_enabled) ?? filteredApiKeys[0]
    selectedApiKeyId = preferred.id
  }
})

$effect(() => {
  if (claudeSummary?.claude_options && !claudeHydrated) {
    hydrateClaudeFromDisk(false)
  }
})

$effect(() => {
  if (codexSummary?.codex_options && !codexHydrated) {
    hydrateCodexFromDisk(false)
  }
})

function syncProjectWebSearchToCodex(): void {
  codexForm.web_search = effectiveWebSearchEnabled ? 'live' : 'disabled'
  codexWebSearchManualOverride = false
  toast.success(
    effectiveWebSearchEnabled
      ? '已按当前 Stravia 项目状态联动：Codex web_search = live'
      : '已按当前 Stravia 项目状态联动：Codex web_search = disabled',
  )
}

function handleProjectChange(newProjectId: string): void {
  selectedProjectId = newProjectId
  const proj = projects.find((p) => p.id === newProjectId)
  if (proj && !codexWebSearchManualOverride) {
    codexForm.web_search = proj.web_search_enabled ? 'live' : 'disabled'
  }
  const nextKeys = newProjectId
    ? allApiKeys.filter((k) => k.project_id === newProjectId)
    : allApiKeys
  if (nextKeys.length > 0 && !nextKeys.some((k) => k.id === selectedApiKeyId)) {
    // 切换项目导致目标 API Key 变化时，清空旧磁盘回填的覆盖值，确保注入新项目的 Key
    claudeForm.api_key = ''
    codexForm.api_key = ''
  }
}

function handleApiKeySelectChange(newKeyId: string): void {
  selectedApiKeyId = newKeyId
  if (newKeyId) {
    // 切换顶部 Stravia Key 时清空旧磁盘回填的覆盖值，确保写入/预览时自动注入新选择的 Key
    claudeForm.api_key = ''
    codexForm.api_key = ''
  }
}

function syncGatewayUrlToAll(): void {
  const base = normalizeGatewayBase(gatewayBaseUrl)
  claudeForm.base_url = base
  codexForm.base_url = `${base}/v1`
  toast.success(`已将 Claude Code 与 Codex 端点同步为 ${base}`)
}

function buildPayload(app: CliAppId) {
  if (app === 'claude-code') {
    return {
      api_key_id: selectedApiKeyId || null,
      claude: {
        ...claudeForm,
        base_url: claudeForm.base_url.trim() || normalizeGatewayBase(gatewayBaseUrl),
        extra_env: parseExtraEnv(claudeExtraEnvText),
      },
    }
  }
  return {
    api_key_id: selectedApiKeyId || null,
    codex: {
      ...codexForm,
      base_url: codexForm.base_url.trim() || `${normalizeGatewayBase(gatewayBaseUrl)}/v1`,
    },
  }
}

async function handlePreview(app: CliAppId): Promise<void> {
  busyApp = app
  try {
    const res = await cliManagerApi.previewApp(app, buildPayload(app))
    diffModalApp = app
    diffFiles = res.files
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busyApp = null
  }
}

async function handleApply(app: CliAppId): Promise<void> {
  busyApp = app
  try {
    const res = await cliManagerApi.applyApp(app, buildPayload(app))
    diffModalApp = null
    diffFiles = []
    toast.success(
      `${app === 'claude-code' ? 'Claude Code' : 'Codex'} 配置已写入，已自动创建备份快照 (${res.backup.id.slice(0, 8)})`,
    )
    await Promise.all([appsQuery.refetch(), backupsQuery.refetch()])
    if (app === 'claude-code') hydrateClaudeFromDisk(true)
    if (app === 'codex') hydrateCodexFromDisk(true)
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busyApp = null
  }
}

async function handleReset(app: CliAppId): Promise<void> {
  const label = app === 'claude-code' ? 'Claude Code' : 'Codex'
  if (!window.confirm(`确定要移除 ${label} 的 Stravia 代理项并恢复官方默认登录吗？操作前会自动创建备份。`)) {
    return
  }
  busyApp = app
  try {
    const res = await cliManagerApi.resetApp(app)
    toast.success(`${label} 已恢复官方默认配置（备份 ${res.backup.id.slice(0, 8)}）`)
    await Promise.all([appsQuery.refetch(), backupsQuery.refetch()])
    if (app === 'claude-code') hydrateClaudeFromDisk(true)
    if (app === 'codex') hydrateCodexFromDisk(true)
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busyApp = null
  }
}

async function handleRestoreBackup(id: string): Promise<void> {
  if (!window.confirm('确定要回滚到该历史快照吗？回滚前系统会自动生成一份 pre_restore 防呆快照。')) {
    return
  }
  restoringBackupId = id
  try {
    await cliManagerApi.restoreBackup(id)
    toast.success('已成功回滚至所选配置快照')
    await Promise.all([appsQuery.refetch(), backupsQuery.refetch()])
    hydrateClaudeFromDisk(true)
    hydrateCodexFromDisk(true)
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    restoringBackupId = null
  }
}

async function refreshAll(): Promise<void> {
  await Promise.all([contextQuery.refetch(), appsQuery.refetch(), backupsQuery.refetch()])
  hydrateClaudeFromDisk(true)
  hydrateCodexFromDisk(true)
  toast.success('已重新读取本机 CLI 配置与 Stravia 状态')
}

function formatTime(iso: string): string {
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return iso
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`
}

function webSearchBadgeLabel(status: string): string {
  if (status === 'available') return '联网搜索：已开启并就绪'
  if (status === 'unbound') return '联网搜索：已开关但未绑定可用搜索后端'
  return '联网搜索：未开启'
}
</script>

<RoutePage>
  <PageHeader
    title="CLI 托管中心"
    description="无损读写本机 Claude Code / Codex 配置，自动联动 Stravia 端点、API Key 与项目联网搜索状态，写入前自动快照备份并支持一键回滚。">
    {#snippet actions()}
      <Button variant="outline" size="sm" onclick={refreshAll} disabled={appsQuery.isFetching}>
        <RefreshCwIcon class="size-4" />
        重新读取本机
      </Button>
    {/snippet}
  </PageHeader>

  <!-- Tab 切换栏 -->
  <div class="flex flex-wrap items-center gap-2 border-b border-border pb-3">
    <Button
      variant={activeTab === 'config' ? 'default' : 'ghost'}
      size="sm"
      onclick={() => (activeTab = 'config')}>
      <TerminalSquareIcon class="size-4" />
      一键接入与备份
    </Button>
    <Button
      variant={activeTab === 'mcp' ? 'default' : 'ghost'}
      size="sm"
      onclick={() => (activeTab = 'mcp')}>
      MCP 统一同步
    </Button>
    <Button
      variant={activeTab === 'prompts' ? 'default' : 'ghost'}
      size="sm"
      onclick={() => (activeTab = 'prompts')}>
      Prompts 管理
    </Button>
    <Button
      variant={activeTab === 'skills' ? 'default' : 'ghost'}
      size="sm"
      onclick={() => (activeTab = 'skills')}>
      Skills 管理
    </Button>
  </div>

  {#if activeTab === 'mcp'}
    <CliManagerMcpTab onBackupsChanged={() => backupsQuery.refetch()} />
  {:else if activeTab === 'prompts'}
    <CliManagerPromptsTab onBackupsChanged={() => backupsQuery.refetch()} />
  {:else if activeTab === 'skills'}
    <CliManagerSkillsTab />
  {:else if contextQuery.isPending}
    <div class="flex items-center gap-2 py-10 text-sm text-muted-foreground">
      <Spinner class="size-4" />
      正在加载 Stravia 上下文与本机 CLI 配置...
    </div>
  {:else}
    <!-- 顶部 Stravia 联动控制栏 -->
    <section class="rounded-lg border border-border bg-card p-4">
      <div class="mb-3 flex flex-wrap items-center justify-between gap-2">
        <div class="flex items-center gap-2 text-sm font-semibold">
          <GlobeIcon class="size-4 text-primary" />
          Stravia 实时联动上下文
        </div>
        <div class="flex flex-wrap items-center gap-2">
          <Badge variant={effectiveWebSearchEnabled ? 'default' : 'secondary'}>
            {webSearchBadgeLabel(effectiveWebSearchStatus)}
          </Badge>
          {#if context}
            <span class="text-xs text-muted-foreground">独立状态库：{context.db_path}</span>
          {/if}
        </div>
      </div>

      <div class="grid gap-3 md:grid-cols-3">
        <label class="flex flex-col gap-1.5 text-xs">
          <span class="font-medium text-muted-foreground">关联 Stravia 项目（联动联网搜索状态）</span>
          <select
            class="h-9 rounded-md border border-input bg-background px-3 text-sm"
            value={selectedProjectId}
            onchange={(e) => handleProjectChange(e.currentTarget.value)}>
            {#if projects.length === 0}
              <option value="">（当前无项目）</option>
            {:else}
              {#each projects as proj (proj.id)}
                <option value={proj.id}>
                  {proj.name} ({proj.web_search_enabled ? '联网搜索已开启' : '联网搜索未启用'})
                </option>
              {/each}
            {/if}
          </select>
        </label>

        <label class="flex flex-col gap-1.5 text-xs">
          <span class="font-medium text-muted-foreground">自动注入的 Stravia API Key</span>
          <select
            class="h-9 rounded-md border border-input bg-background px-3 text-sm"
            value={selectedApiKeyId}
            onchange={(e) => handleApiKeySelectChange(e.currentTarget.value)}>
            <option value="">（不自动注入，使用下方手动填写或保留原值）</option>
            {#each filteredApiKeys as key (key.id)}
              <option value={key.id}>
                {key.name} [{key.token_preview}]{key.is_enabled ? '' : '（已禁用）'}
              </option>
            {/each}
          </select>
        </label>

        <div class="flex flex-col gap-1.5 text-xs">
          <span class="font-medium text-muted-foreground">Stravia 本地网关地址</span>
          <div class="flex gap-2">
            <Input class="h-9 flex-1 text-sm" bind:value={gatewayBaseUrl} placeholder="http://127.0.0.1:23471" />
            <Button variant="outline" size="sm" class="h-9 shrink-0" onclick={syncGatewayUrlToAll}>
              同步端点
            </Button>
          </div>
        </div>
      </div>
    </section>

    <!-- 双 CLI 配置编辑器（Claude Code + Codex） -->
    <div class="grid gap-5 xl:grid-cols-2">
      <!-- 1. Claude Code 卡片 -->
      <section class="flex flex-col gap-4 rounded-lg border border-border bg-card p-5">
        <div class="flex flex-wrap items-start justify-between gap-2">
          <div>
            <div class="flex items-center gap-2">
              <h2 class="text-base font-semibold">Claude Code</h2>
              {#if claudeSummary?.pointing_to_stravia}
                <Badge variant="default">
                  <CheckCircle2Icon class="mr-1 size-3" />
                  已指向 Stravia
                </Badge>
              {:else if claudeSummary?.detected}
                <Badge variant="secondary">已检测本机配置</Badge>
              {:else}
                <Badge variant="outline">尚未创建配置文件</Badge>
              {/if}
            </div>
            <p class="mt-1 font-mono text-xs text-muted-foreground">
              {claudeSummary?.config_paths[0] ?? '~/.claude/settings.json'}
            </p>
          </div>
          <Button variant="ghost" size="sm" onclick={() => hydrateClaudeFromDisk(true)}>
            <RefreshCwIcon class="size-3.5" />
            从磁盘重读
          </Button>
        </div>

        <div class="grid gap-3 sm:grid-cols-2">
          <label class="flex flex-col gap-1 text-xs sm:col-span-2">
            <span class="font-medium text-muted-foreground">ANTHROPIC_BASE_URL</span>
            <Input class="h-9 font-mono text-xs" bind:value={claudeForm.base_url} placeholder="http://127.0.0.1:23471" />
          </label>

          <label class="flex flex-col gap-1 text-xs sm:col-span-2">
            <span class="font-medium text-muted-foreground">
              ANTHROPIC_AUTH_TOKEN（留空则自动注入上方所选 Stravia Key）
            </span>
            <Input
              class="h-9 font-mono text-xs"
              type="password"
              bind:value={claudeForm.api_key}
              placeholder={selectedApiKeyId ? '已选择 Stravia Key，留空即自动填入' : 'sk-...'} />
          </label>

          <div class="flex flex-col gap-1 text-xs">
            <span class="font-medium text-muted-foreground">主模型 (ANTHROPIC_MODEL)</span>
            <ModelCombobox
              bind:value={claudeForm.model}
              options={models}
              placeholder="例如 claude-sonnet-4-5" />
          </div>

          <div class="flex flex-col gap-1 text-xs">
            <span class="font-medium text-muted-foreground">小快模型 (SMALL_FAST_MODEL)</span>
            <ModelCombobox
              bind:value={claudeForm.small_fast_model}
              options={models}
              placeholder="留空则不覆盖" />
          </div>

          <div class="flex flex-col gap-1 text-xs">
            <span class="font-medium text-muted-foreground">默认 Haiku 映射</span>
            <ModelCombobox
              bind:value={claudeForm.haiku_model}
              options={models}
              placeholder="ANTHROPIC_DEFAULT_HAIKU_MODEL" />
          </div>

          <div class="flex flex-col gap-1 text-xs">
            <span class="font-medium text-muted-foreground">默认 Sonnet 映射</span>
            <ModelCombobox
              bind:value={claudeForm.sonnet_model}
              options={models}
              placeholder="ANTHROPIC_DEFAULT_SONNET_MODEL" />
          </div>

          <div class="flex flex-col gap-1 text-xs sm:col-span-2">
            <span class="font-medium text-muted-foreground">默认 Opus 映射</span>
            <ModelCombobox
              bind:value={claudeForm.opus_model}
              options={models}
              placeholder="ANTHROPIC_DEFAULT_OPUS_MODEL" />
          </div>
        </div>

        <div class="grid gap-2 rounded-md border border-border/70 bg-muted/20 p-3 text-xs sm:grid-cols-2">
          <div class="flex items-center justify-between gap-2">
            <span>禁用非必要后台流量</span>
            <Switch bind:checked={claudeForm.disable_nonessential_traffic} />
          </div>
          <div class="flex items-center justify-between gap-2">
            <span>禁用 Telemetry 遥测</span>
            <Switch bind:checked={claudeForm.disable_telemetry} />
          </div>
        </div>

        <label class="flex flex-col gap-1 text-xs">
          <span class="font-medium text-muted-foreground">
            附加环境变量（每行 KEY=VALUE，已自动导入本机自定义 env，原 permissions/hooks/theme 无损保留）
          </span>
          <textarea
            class="min-h-20 rounded-md border border-input bg-background p-2.5 font-mono text-xs"
            bind:value={claudeExtraEnvText}
            placeholder="MY_CUSTOM_FLAG=1"></textarea>
        </label>

        <div class="mt-auto flex flex-wrap items-center gap-2 pt-2">
          <Button
            variant="outline"
            size="sm"
            disabled={busyApp === 'claude-code'}
            onclick={() => handlePreview('claude-code')}>
            <EyeIcon class="size-4" />
            预览 Diff
          </Button>
          <Button
            size="sm"
            disabled={busyApp === 'claude-code'}
            onclick={() => handleApply('claude-code')}>
            <SaveIcon class="size-4" />
            一键写入（自动备份）
          </Button>
          <Button
            variant="ghost"
            size="sm"
            disabled={busyApp === 'claude-code'}
            onclick={() => handleReset('claude-code')}>
            <RotateCcwIcon class="size-4" />
            恢复官方登录
          </Button>
        </div>
      </section>

      <!-- 2. Codex CLI 卡片 -->
      <section class="flex flex-col gap-4 rounded-lg border border-border bg-card p-5">
        <div class="flex flex-wrap items-start justify-between gap-2">
          <div>
            <div class="flex items-center gap-2">
              <h2 class="text-base font-semibold">Codex CLI</h2>
              {#if codexSummary?.pointing_to_stravia}
                <Badge variant="default">
                  <CheckCircle2Icon class="mr-1 size-3" />
                  已指向 Stravia
                </Badge>
              {:else if codexSummary?.detected}
                <Badge variant="secondary">已检测本机配置</Badge>
              {:else}
                <Badge variant="outline">尚未创建配置文件</Badge>
              {/if}
            </div>
            <p class="mt-1 font-mono text-xs text-muted-foreground">
              {codexSummary?.config_paths.join(' · ') ?? '~/.codex/config.toml'}
            </p>
          </div>
          <Button variant="ghost" size="sm" onclick={() => hydrateCodexFromDisk(true)}>
            <RefreshCwIcon class="size-3.5" />
            从磁盘重读
          </Button>
        </div>

        <div class="grid gap-3 sm:grid-cols-2">
          <label class="flex flex-col gap-1 text-xs">
            <span class="font-medium text-muted-foreground">Provider 名称 (model_provider)</span>
            <Input class="h-9 font-mono text-xs" bind:value={codexForm.provider_name} placeholder="stravia" />
          </label>

          <label class="flex flex-col gap-1 text-xs">
            <span class="font-medium text-muted-foreground">协议类型 (wire_api)</span>
            <select
              class="h-9 rounded-md border border-input bg-background px-3 text-sm"
              bind:value={codexForm.wire_api}>
              <option value="responses">responses（推荐，支持最新 Codex）</option>
              <option value="chat">chat（OpenAI Chat Completions）</option>
            </select>
          </label>

          <label class="flex flex-col gap-1 text-xs sm:col-span-2">
            <span class="font-medium text-muted-foreground">Base URL（自动拼接 /v1）</span>
            <Input class="h-9 font-mono text-xs" bind:value={codexForm.base_url} placeholder="http://127.0.0.1:23471/v1" />
          </label>

          <label class="flex flex-col gap-1 text-xs sm:col-span-2">
            <span class="font-medium text-muted-foreground">
              API Key（默认写入 config.toml 的 experimental_bearer_token，不触碰 auth.json；留空则自动注入上方所选 Stravia Key）
            </span>
            <Input
              class="h-9 font-mono text-xs"
              type="password"
              bind:value={codexForm.api_key}
              placeholder={selectedApiKeyId ? '已选择 Stravia Key，留空即自动填入' : 'sk-...'} />
          </label>

          <div class="flex flex-col gap-1 text-xs">
            <span class="font-medium text-muted-foreground">默认模型 (model)</span>
            <ModelCombobox
              bind:value={codexForm.model}
              options={models}
              placeholder="例如 gpt-5.3-codex" />
          </div>

          <label class="flex flex-col gap-1 text-xs">
            <span class="font-medium text-muted-foreground">推理强度 (model_reasoning_effort)</span>
            <select
              class="h-9 rounded-md border border-input bg-background px-3 text-sm"
              bind:value={codexForm.reasoning_effort}>
              <option value="">（不指定，沿用默认）</option>
              <option value="low">low</option>
              <option value="medium">medium</option>
              <option value="high">high</option>
              <option value="xhigh">xhigh</option>
            </select>
          </label>

          <div class="flex flex-col gap-1 text-xs sm:col-span-2">
            <div class="flex items-center justify-between gap-2">
              <span class="font-medium text-muted-foreground">
                联网搜索 (web_search · 联动 Stravia 项目：{effectiveWebSearchEnabled ? '建议 live' : '建议 disabled'})
              </span>
              <button
                type="button"
                class="text-xs font-medium text-primary hover:underline"
                onclick={syncProjectWebSearchToCodex}>
                按项目状态同步
              </button>
            </div>
            <select
              class="h-9 rounded-md border border-input bg-background px-3 text-sm"
              value={codexForm.web_search}
              onchange={(e) => {
                codexForm.web_search = e.currentTarget.value
                codexWebSearchManualOverride = true
              }}>
              <option value="live">live（实时联网搜索，联动 Stravia Web Search）</option>
              <option value="cached">cached（缓存模式搜索）</option>
              <option value="disabled">disabled（关闭联网搜索）</option>
            </select>
          </div>

          <label class="flex flex-col gap-1 text-xs">
            <span class="font-medium text-muted-foreground">审批策略 (approval_policy)</span>
            <select
              class="h-9 rounded-md border border-input bg-background px-3 text-sm"
              bind:value={codexForm.approval_policy}>
              <option value="">（保持原状）</option>
              <option value="untrusted">untrusted</option>
              <option value="on-failure">on-failure</option>
              <option value="on-request">on-request</option>
              <option value="never">never</option>
            </select>
          </label>

          <label class="flex flex-col gap-1 text-xs">
            <span class="font-medium text-muted-foreground">沙箱模式 (sandbox_mode)</span>
            <select
              class="h-9 rounded-md border border-input bg-background px-3 text-sm"
              bind:value={codexForm.sandbox_mode}>
              <option value="">（保持原状）</option>
              <option value="read-only">read-only</option>
              <option value="workspace-write">workspace-write</option>
              <option value="danger-full-access">danger-full-access</option>
            </select>
          </label>
        </div>

        <div class="flex items-center justify-between gap-2 rounded-md border border-border/70 bg-muted/20 p-3 text-xs">
          <span>关闭服务端响应存储 (disable_response_storage，中转站强烈推荐开启)</span>
          <Switch bind:checked={codexForm.disable_response_storage} />
        </div>

        <div class="flex items-center justify-between gap-2 rounded-md border border-border/70 bg-muted/20 p-3 text-xs">
          <div class="flex flex-col gap-0.5">
            <span>同时写入 ~/.codex/auth.json（旧版客户端兼容模式，默认关闭）</span>
            <span class="text-[11px] text-muted-foreground">
              默认对齐 Stravia 原生方式使用 experimental_bearer_token，不创建 auth.json，保留官方 ChatGPT 登录态。
            </span>
          </div>
          <Switch bind:checked={codexForm.write_auth_json} />
        </div>

        <p class="text-xs text-muted-foreground">
          保留本机原有 <code>[mcp_servers.*]</code>、<code>[projects.*]</code>、<code>[features]</code> 与其他自定义键，写入前自动备份。
        </p>

        <div class="mt-auto flex flex-wrap items-center gap-2 pt-2">
          <Button
            variant="outline"
            size="sm"
            disabled={busyApp === 'codex'}
            onclick={() => handlePreview('codex')}>
            <EyeIcon class="size-4" />
            预览 Diff
          </Button>
          <Button
            size="sm"
            disabled={busyApp === 'codex'}
            onclick={() => handleApply('codex')}>
            <SaveIcon class="size-4" />
            一键写入（自动备份）
          </Button>
          <Button
            variant="ghost"
            size="sm"
            disabled={busyApp === 'codex'}
            onclick={() => handleReset('codex')}>
            <RotateCcwIcon class="size-4" />
            恢复官方登录
          </Button>
        </div>
      </section>
    </div>



    <!-- Diff 预览面板 -->
    {#if diffModalApp && diffFiles.length > 0}
      <section class="rounded-lg border-2 border-primary/50 bg-card p-5">
        <div class="mb-4 flex flex-wrap items-center justify-between gap-2">
          <div>
            <h3 class="text-sm font-semibold">
              写入预览（Dry-Run）：{diffModalApp === 'claude-code' ? 'Claude Code' : 'Codex CLI'}
            </h3>
            <p class="text-xs text-muted-foreground">
              确认无误后点击「确认写入」，系统将先备份旧文件再执行原子替换。
            </p>
          </div>
          <div class="flex items-center gap-2">
            <Button
              size="sm"
              disabled={busyApp !== null}
              onclick={() => diffModalApp && handleApply(diffModalApp)}>
              <SaveIcon class="size-4" />
              确认写入（自动备份）
            </Button>
            <Button
              variant="outline"
              size="sm"
              onclick={() => {
                diffModalApp = null
                diffFiles = []
              }}>
              关闭预览
            </Button>
          </div>
        </div>

        <div class="flex flex-col gap-4">
          {#each diffFiles as file (file.path)}
            <div class="rounded-md border border-border">
              <div class="flex items-center justify-between border-b border-border bg-muted/40 px-3 py-1.5 font-mono text-xs">
                <span>{file.path}</span>
                <Badge variant="outline">{file.existed ? '覆盖更新' : '新建文件'}</Badge>
              </div>
              <div class="grid divide-y divide-border md:grid-cols-2 md:divide-x md:divide-y-0">
                <div class="p-3">
                  <div class="mb-1 text-[11px] font-medium text-muted-foreground">修改前</div>
                  <pre class="max-h-72 overflow-auto whitespace-pre-wrap break-all font-mono text-[11px] text-muted-foreground">{file.before || '（文件尚不存在）'}</pre>
                </div>
                <div class="p-3">
                  <div class="mb-1 text-[11px] font-medium text-primary">修改后</div>
                  <pre class="max-h-72 overflow-auto whitespace-pre-wrap break-all font-mono text-[11px]">{file.after}</pre>
                </div>
              </div>
            </div>
          {/each}
        </div>
      </section>
    {/if}

    <!-- 自动备份与一键回滚列表 -->
    <section class="rounded-lg border border-border bg-card p-5">
      <div class="mb-3 flex flex-wrap items-center justify-between gap-2">
        <div class="flex items-center gap-2">
          <HistoryIcon class="size-4 text-primary" />
          <h2 class="text-base font-semibold">本机配置备份与一键回滚</h2>
          <Badge variant="secondary">{backups.length} 份快照</Badge>
        </div>
        <div class="flex items-center gap-2">
          <select
            class="h-8 rounded-md border border-input bg-background px-2.5 text-xs"
            bind:value={backupFilterApp}>
            <option value="">全部 CLI</option>
            <option value="claude-code">Claude Code</option>
            <option value="codex">Codex CLI</option>
          </select>
          <Button variant="outline" size="sm" onclick={() => backupsQuery.refetch()}>
            <RefreshCwIcon class="size-3.5" />
            刷新
          </Button>
        </div>
      </div>

      {#if backups.length === 0}
        <p class="py-4 text-xs text-muted-foreground">
          尚无备份记录。每次执行「一键写入」或「恢复官方登录」前，系统会自动轮转保留最近 10 份本机快照。
        </p>
      {:else}
        <div class="divide-y divide-border rounded-md border border-border">
          {#each backups as b (b.id)}
            <div class="flex flex-wrap items-center justify-between gap-3 px-3 py-2.5 text-xs">
              <div class="min-w-0 flex-1">
                <div class="flex flex-wrap items-center gap-2">
                  <Badge variant="outline">{b.app}</Badge>
                  <Badge variant="secondary">{b.reason}</Badge>
                  <span class="font-mono text-muted-foreground">{formatTime(b.created_at)}</span>
                </div>
                <div class="mt-1 truncate font-mono text-[11px] text-muted-foreground">
                  {b.files.map((f) => f.original_path).join(' · ')}
                </div>
              </div>
              <Button
                variant="outline"
                size="sm"
                disabled={restoringBackupId === b.id}
                onclick={() => handleRestoreBackup(b.id)}>
                <Undo2Icon class="size-3.5" />
                {restoringBackupId === b.id ? '回滚中...' : '一键回滚'}
              </Button>
            </div>
          {/each}
        </div>
      {/if}
    </section>
  {/if}
</RoutePage>
