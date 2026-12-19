<script lang="ts">
import { createQuery } from '@tanstack/svelte-query'
import { toast } from 'svelte-sonner'
import DownloadIcon from '@lucide/svelte/icons/download'
import EyeIcon from '@lucide/svelte/icons/eye'
import PencilIcon from '@lucide/svelte/icons/pencil'
import PlusIcon from '@lucide/svelte/icons/plus'
import RefreshCwIcon from '@lucide/svelte/icons/refresh-cw'
import SaveIcon from '@lucide/svelte/icons/save'
import Trash2Icon from '@lucide/svelte/icons/trash-2'
import {
  cliManagerApi,
  type CliFileDiffPreview,
  type CliMcpServerItem,
  type CliMcpUpsertPayload,
} from '#lib/admin-client.js'
import { localizeBackendErrorMessage } from '#lib/backend-error.js'
import { Badge } from '#lib/components/ui/badge/index.js'
import { Button } from '#lib/components/ui/button/index.js'
import { Input } from '#lib/components/ui/input/index.js'
import { Spinner } from '#lib/components/ui/spinner/index.js'
import { Switch } from '#lib/components/ui/switch/index.js'

interface Props {
  onBackupsChanged?: () => void
}

let { onBackupsChanged }: Props = $props()

const mcpQuery = createQuery(() => ({
  queryKey: ['cli-manager', 'mcp'],
  queryFn: () => cliManagerApi.listMcp(),
}))

const servers = $derived(mcpQuery.data?.servers ?? [])
const claudePath = $derived(mcpQuery.data?.claude_path ?? '~/.claude.json')
const codexPath = $derived(mcpQuery.data?.codex_path ?? '~/.codex/config.toml')

let showEditor = $state(false)
let editingExisting = $state(false)
let formId = $state('')
let formName = $state('')
let formTransport = $state<'stdio' | 'http' | 'sse'>('stdio')
let formCommand = $state('')
let formArgsText = $state('')
let formEnvText = $state('')
let formCwd = $state('')
let formUrl = $state('')
let formHeadersText = $state('')
let formBearerEnv = $state('')
let formStartupTimeout = $state('')
let formToolTimeout = $state('')
let formDescription = $state('')
let formEnabledClaude = $state(true)
let formEnabledCodex = $state(true)

let busy = $state(false)
let diffFiles = $state<CliFileDiffPreview[]>([])

function serializeKv(map?: Record<string, string>): string {
  if (!map) return ''
  return Object.entries(map)
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([k, v]) => `${k}=${v}`)
    .join('\n')
}

function parseKv(raw: string): Record<string, string> {
  const out: Record<string, string> = {}
  for (const line of raw.split(/\r?\n/)) {
    const trimmed = line.trim()
    if (!trimmed || trimmed.startsWith('#')) continue
    const idx = trimmed.indexOf('=')
    if (idx <= 0) continue
    const k = trimmed.slice(0, idx).trim()
    const v = trimmed.slice(idx + 1).trim()
    if (k) out[k] = v
  }
  return out
}

function parseArgs(raw: string): string[] {
  return raw
    .split(/\r?\n/)
    .map((s) => s.trim())
    .filter((s) => s.length > 0)
}

function openCreateForm(): void {
  editingExisting = false
  formId = ''
  formName = ''
  formTransport = 'stdio'
  formCommand = 'npx'
  formArgsText = ''
  formEnvText = ''
  formCwd = ''
  formUrl = ''
  formHeadersText = ''
  formBearerEnv = ''
  formStartupTimeout = ''
  formToolTimeout = ''
  formDescription = ''
  formEnabledClaude = true
  formEnabledCodex = true
  showEditor = true
}

function openEditForm(item: CliMcpServerItem): void {
  editingExisting = true
  formId = item.id
  formName = item.name
  const t = item.spec.type?.toLowerCase()
  formTransport = t === 'http' || t === 'sse' ? t : 'stdio'
  formCommand = item.spec.command ?? ''
  formArgsText = (item.spec.args ?? []).join('\n')
  formEnvText = serializeKv(item.spec.env)
  formCwd = item.spec.cwd ?? ''
  formUrl = item.spec.url ?? ''
  formHeadersText = serializeKv(item.spec.headers)
  formBearerEnv = item.spec.bearer_token_env_var ?? ''
  formStartupTimeout = item.spec.startup_timeout_sec ? String(item.spec.startup_timeout_sec) : ''
  formToolTimeout = item.spec.tool_timeout_sec ? String(item.spec.tool_timeout_sec) : ''
  formDescription = item.description ?? ''
  formEnabledClaude = item.enabled_claude
  formEnabledCodex = item.enabled_codex
  showEditor = true
}

async function handleSave(syncNow: boolean): Promise<void> {
  busy = true
  try {
    const startupSec = formStartupTimeout.trim() ? Number(formStartupTimeout.trim()) : null
    const toolSec = formToolTimeout.trim() ? Number(formToolTimeout.trim()) : null
    const payload: CliMcpUpsertPayload = {
      id: formId.trim(),
      name: formName.trim() || formId.trim(),
      enabled_claude: formEnabledClaude,
      enabled_codex: formEnabledCodex,
      description: formDescription.trim() || null,
      sync_now: syncNow,
      spec:
        formTransport === 'stdio'
          ? {
              type: 'stdio',
              command: formCommand.trim(),
              args: parseArgs(formArgsText),
              env: parseKv(formEnvText),
              cwd: formCwd.trim() || null,
              startup_timeout_sec: startupSec !== null && Number.isInteger(startupSec) && startupSec > 0 ? startupSec : null,
              tool_timeout_sec: toolSec !== null && Number.isInteger(toolSec) && toolSec > 0 ? toolSec : null,
            }
          : {
              type: formTransport,
              url: formUrl.trim(),
              headers: parseKv(formHeadersText),
              bearer_token_env_var: formBearerEnv.trim() || null,
              startup_timeout_sec: startupSec !== null && Number.isInteger(startupSec) && startupSec > 0 ? startupSec : null,
              tool_timeout_sec: toolSec !== null && Number.isInteger(toolSec) && toolSec > 0 ? toolSec : null,
            },
    }
    await cliManagerApi.upsertMcp(payload)
    showEditor = false
    toast.success(syncNow ? `MCP「${payload.id}」已保存并同步写入本机 CLI` : `MCP「${payload.id}」已保存至独立库`)
    await mcpQuery.refetch()
    if (syncNow) onBackupsChanged?.()
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}

async function toggleApp(item: CliMcpServerItem, target: 'claude' | 'codex', nextVal: boolean): Promise<void> {
  busy = true
  try {
    await cliManagerApi.upsertMcp({
      id: item.id,
      name: item.name,
      spec: item.spec,
      enabled_claude: target === 'claude' ? nextVal : item.enabled_claude,
      enabled_codex: target === 'codex' ? nextVal : item.enabled_codex,
      description: item.description,
      sync_now: false,
    })
    await mcpQuery.refetch()
    toast.success(`已更新「${item.id}」的 ${target === 'claude' ? 'Claude Code' : 'Codex'} 开关，可点击右上角「一键同步」落盘`)
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}

async function handleDelete(item: CliMcpServerItem): Promise<void> {
  if (!window.confirm(`确定要删除 MCP「${item.id}」并同步从已启用的 CLI 配置中移除吗？`)) return
  busy = true
  try {
    await cliManagerApi.deleteMcp(item.id, true)
    toast.success(`已删除 MCP「${item.id}」并完成双端同步`)
    await mcpQuery.refetch()
    onBackupsChanged?.()
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}

async function handleImport(): Promise<void> {
  busy = true
  try {
    const res = await cliManagerApi.importMcp()
    toast.success(
      `本机导入完成：新增 ${res.imported} 项、合并更新 ${res.updated} 项（扫描 Claude ${res.from_claude} / Codex ${res.from_codex}）`,
    )
    await mcpQuery.refetch()
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}

async function handlePreview(): Promise<void> {
  busy = true
  try {
    const res = await cliManagerApi.previewMcp()
    diffFiles = res.files
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}

async function handleSync(): Promise<void> {
  busy = true
  try {
    const res = await cliManagerApi.syncMcp()
    diffFiles = []
    if (res.backups.length === 0) {
      toast.success('双端 MCP 配置已与当前列表完全一致，无需写入')
    } else {
      toast.success(`已同步写入 ${res.backups.length} 个 CLI 配置文件，并自动生成备份快照`)
      onBackupsChanged?.()
    }
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}
</script>

<div class="flex flex-col gap-5">
  <!-- 顶部操作条 -->
  <section class="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border bg-card p-4">
    <div>
      <h2 class="text-sm font-semibold">第三方 MCP 统一同步（Claude Code + Codex）</h2>
      <p class="mt-1 font-mono text-xs text-muted-foreground">
        Claude: {claudePath} · Codex: {codexPath}
      </p>
    </div>
    <div class="flex flex-wrap items-center gap-2">
      <Button variant="outline" size="sm" disabled={busy} onclick={handleImport}>
        <DownloadIcon class="size-4" />
        从本机导入
      </Button>
      <Button variant="outline" size="sm" disabled={busy} onclick={handlePreview}>
        <EyeIcon class="size-4" />
        预览同步 Diff
      </Button>
      <Button size="sm" disabled={busy} onclick={handleSync}>
        <RefreshCwIcon class="size-4" />
        一键同步双端
      </Button>
      <Button variant="secondary" size="sm" disabled={busy} onclick={openCreateForm}>
        <PlusIcon class="size-4" />
        新建 MCP
      </Button>
    </div>
  </section>

  <!-- 新增 / 编辑表单 -->
  {#if showEditor}
    <section class="rounded-lg border-2 border-primary/40 bg-card p-5">
      <div class="mb-4 flex items-center justify-between">
        <h3 class="text-sm font-semibold">{editingExisting ? `编辑 MCP：${formId}` : '新建 MCP Server'}</h3>
        <Button variant="ghost" size="sm" onclick={() => (showEditor = false)}>取消</Button>
      </div>

      <div class="grid gap-3 md:grid-cols-2">
        <label class="flex flex-col gap-1 text-xs">
          <span class="font-medium text-muted-foreground">唯一标识 ID（写入配置键名，如 context7 / filesystem）</span>
          <Input class="h-9 font-mono text-xs" bind:value={formId} disabled={editingExisting} placeholder="context7" />
        </label>

        <label class="flex flex-col gap-1 text-xs">
          <span class="font-medium text-muted-foreground">显示名称</span>
          <Input class="h-9 text-xs" bind:value={formName} placeholder="Context7 文档搜索" />
        </label>

        <label class="flex flex-col gap-1 text-xs">
          <span class="font-medium text-muted-foreground">传输协议 (type)</span>
          <select
            class="h-9 rounded-md border border-input bg-background px-3 text-sm"
            bind:value={formTransport}>
            <option value="stdio">stdio（本地命令行进程，如 npx / uvx）</option>
            <option value="http">http（Streamable HTTP 远程端点）</option>
            <option value="sse">sse（SSE 远程端点）</option>
          </select>
        </label>

        <label class="flex flex-col gap-1 text-xs">
          <span class="font-medium text-muted-foreground">备注说明（可选）</span>
          <Input class="h-9 text-xs" bind:value={formDescription} placeholder="用途说明" />
        </label>

        {#if formTransport === 'stdio'}
          <label class="flex flex-col gap-1 text-xs">
            <span class="font-medium text-muted-foreground">启动命令 (command)</span>
            <Input class="h-9 font-mono text-xs" bind:value={formCommand} placeholder="npx" />
          </label>

          <label class="flex flex-col gap-1 text-xs">
            <span class="font-medium text-muted-foreground">工作目录 cwd（可选）</span>
            <Input class="h-9 font-mono text-xs" bind:value={formCwd} placeholder="留空默认" />
          </label>

          <label class="flex flex-col gap-1 text-xs">
            <span class="font-medium text-muted-foreground">参数 args（每行一个参数）</span>
            <textarea
              class="min-h-24 rounded-md border border-input bg-background p-2 font-mono text-xs"
              bind:value={formArgsText}
              placeholder={"-y\n@upstash/context7-mcp"}></textarea>
          </label>

          <label class="flex flex-col gap-1 text-xs">
            <span class="font-medium text-muted-foreground">环境变量 env（每行 KEY=VALUE）</span>
            <textarea
              class="min-h-24 rounded-md border border-input bg-background p-2 font-mono text-xs"
              bind:value={formEnvText}
              placeholder="API_KEY=xxx"></textarea>
          </label>
        {:else}
          <label class="flex flex-col gap-1 text-xs md:col-span-2">
            <span class="font-medium text-muted-foreground">远程端点 URL</span>
            <Input class="h-9 font-mono text-xs" bind:value={formUrl} placeholder="https://mcp.context7.com/mcp" />
          </label>

          <label class="flex flex-col gap-1 text-xs">
            <span class="font-medium text-muted-foreground">自定义请求头 headers（每行 Header=Value）</span>
            <textarea
              class="min-h-20 rounded-md border border-input bg-background p-2 font-mono text-xs"
              bind:value={formHeadersText}
              placeholder="Authorization=Bearer xxx"></textarea>
          </label>

          <label class="flex flex-col gap-1 text-xs">
            <span class="font-medium text-muted-foreground">Codex Bearer Token 环境变量名（可选）</span>
            <Input class="h-9 font-mono text-xs" bind:value={formBearerEnv} placeholder="MY_MCP_TOKEN" />
          </label>
        {/if}

        <label class="flex flex-col gap-1 text-xs">
          <span class="font-medium text-muted-foreground">启动超时 startup_timeout_sec（可选，Codex）</span>
          <Input class="h-9 font-mono text-xs" bind:value={formStartupTimeout} placeholder="例如 30" />
        </label>

        <label class="flex flex-col gap-1 text-xs">
          <span class="font-medium text-muted-foreground">工具超时 tool_timeout_sec（可选，Codex）</span>
          <Input class="h-9 font-mono text-xs" bind:value={formToolTimeout} placeholder="例如 60" />
        </label>
      </div>

      <div class="mt-4 flex flex-wrap items-center justify-between gap-3 rounded-md border border-border/70 bg-muted/20 p-3 text-xs">
        <div class="flex flex-wrap items-center gap-6">
          <div class="flex items-center gap-2">
            <span>同步到 Claude Code</span>
            <Switch bind:checked={formEnabledClaude} />
          </div>
          <div class="flex items-center gap-2">
            <span>同步到 Codex</span>
            <Switch bind:checked={formEnabledCodex} />
          </div>
        </div>
        <div class="flex items-center gap-2">
          <Button variant="outline" size="sm" disabled={busy} onclick={() => handleSave(false)}>
            仅保存
          </Button>
          <Button size="sm" disabled={busy} onclick={() => handleSave(true)}>
            <SaveIcon class="size-4" />
            保存并立即同步
          </Button>
        </div>
      </div>
    </section>
  {/if}

  <!-- MCP 列表 -->
  {#if mcpQuery.isPending}
    <div class="flex items-center gap-2 py-8 text-sm text-muted-foreground">
      <Spinner class="size-4" />
      正在读取 MCP 列表...
    </div>
  {:else if servers.length === 0}
    <div class="rounded-lg border border-dashed border-border bg-muted/10 p-8 text-center text-sm text-muted-foreground">
      尚无托管 MCP Server。你可以点击「从本机导入」自动扫描 <code>~/.claude.json</code> 与 <code>~/.codex/config.toml</code>，或点击「新建 MCP」手动添加。
    </div>
  {:else}
    <div class="grid gap-3">
      {#each servers as item (item.id)}
        <div class="flex flex-wrap items-center justify-between gap-4 rounded-lg border border-border bg-card p-4">
          <div class="min-w-0 flex-1">
            <div class="flex flex-wrap items-center gap-2">
              <span class="font-semibold text-sm">{item.name}</span>
              <code class="rounded bg-muted px-1.5 py-0.5 text-xs">{item.id}</code>
              <Badge variant="outline">{item.spec.type}</Badge>
            </div>
            <p class="mt-1 truncate font-mono text-xs text-muted-foreground">
              {#if item.spec.type === 'stdio'}
                {item.spec.command} {(item.spec.args ?? []).join(' ')}
              {:else}
                {item.spec.url}
              {/if}
            </p>
            {#if item.description}
              <p class="mt-1 text-xs text-muted-foreground">{item.description}</p>
            {/if}
          </div>

          <div class="flex flex-wrap items-center gap-4 text-xs">
            <label class="flex items-center gap-2">
              <span class="text-muted-foreground">Claude</span>
              <Switch
                checked={item.enabled_claude}
                disabled={busy}
                onCheckedChange={(v) => toggleApp(item, 'claude', v)} />
            </label>
            <label class="flex items-center gap-2">
              <span class="text-muted-foreground">Codex</span>
              <Switch
                checked={item.enabled_codex}
                disabled={busy}
                onCheckedChange={(v) => toggleApp(item, 'codex', v)} />
            </label>
            <div class="flex items-center gap-1">
              <Button variant="ghost" size="sm" disabled={busy} onclick={() => openEditForm(item)}>
                <PencilIcon class="size-3.5" />
              </Button>
              <Button variant="ghost" size="sm" disabled={busy} onclick={() => handleDelete(item)}>
                <Trash2Icon class="size-3.5 text-destructive" />
              </Button>
            </div>
          </div>
        </div>
      {/each}
    </div>
  {/if}

  <!-- Diff 预览 -->
  {#if diffFiles.length > 0}
    <section class="rounded-lg border-2 border-primary/50 bg-card p-5">
      <div class="mb-3 flex flex-wrap items-center justify-between gap-2">
        <h3 class="text-sm font-semibold">MCP 双端同步预览（Dry-Run）</h3>
        <div class="flex items-center gap-2">
          <Button size="sm" disabled={busy} onclick={handleSync}>
            <SaveIcon class="size-4" />
            确认同步写入（自动备份）
          </Button>
          <Button variant="outline" size="sm" onclick={() => (diffFiles = [])}>关闭预览</Button>
        </div>
      </div>
      <div class="flex flex-col gap-4">
        {#each diffFiles as file (file.path)}
          <div class="rounded-md border border-border">
            <div class="flex items-center justify-between border-b border-border bg-muted/40 px-3 py-1.5 font-mono text-xs">
              <span>{file.path}</span>
              <Badge variant="outline">{file.before === file.after ? '无变更' : file.existed ? '更新写入' : '新建文件'}</Badge>
            </div>
            <div class="grid divide-y divide-border md:grid-cols-2 md:divide-x md:divide-y-0">
              <div class="p-3">
                <div class="mb-1 text-[11px] text-muted-foreground">修改前</div>
                <pre class="max-h-64 overflow-auto whitespace-pre-wrap break-all font-mono text-[11px] text-muted-foreground">{file.before || '（文件尚不存在）'}</pre>
              </div>
              <div class="p-3">
                <div class="mb-1 text-[11px] text-primary">修改后</div>
                <pre class="max-h-64 overflow-auto whitespace-pre-wrap break-all font-mono text-[11px]">{file.after}</pre>
              </div>
            </div>
          </div>
        {/each}
      </div>
    </section>
  {/if}
</div>
