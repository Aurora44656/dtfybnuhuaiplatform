<script lang="ts">
import { createQuery } from '@tanstack/svelte-query'
import { toast } from 'svelte-sonner'
import CheckCircle2Icon from '@lucide/svelte/icons/check-circle-2'
import DownloadIcon from '@lucide/svelte/icons/download'
import FileTextIcon from '@lucide/svelte/icons/file-text'
import PlusIcon from '@lucide/svelte/icons/plus'
import SaveIcon from '@lucide/svelte/icons/save'
import Trash2Icon from '@lucide/svelte/icons/trash-2'
import XCircleIcon from '@lucide/svelte/icons/x-circle'
import { cliManagerApi, type CliAppId, type CliPromptRow } from '#lib/admin-client.js'
import { localizeBackendErrorMessage } from '#lib/backend-error.js'
import { Badge } from '#lib/components/ui/badge/index.js'
import { Button } from '#lib/components/ui/button/index.js'
import { Input } from '#lib/components/ui/input/index.js'
import { Spinner } from '#lib/components/ui/spinner/index.js'

interface Props {
  onBackupsChanged?: () => void
}

let { onBackupsChanged }: Props = $props()

let selectedApp = $state<CliAppId>('claude-code')
let editingId = $state<string | null>(null)
let formName = $state('')
let formContent = $state('')
let busy = $state(false)

const promptsQuery = createQuery(() => ({
  queryKey: ['cli-manager', 'prompts', selectedApp],
  queryFn: () => cliManagerApi.listPrompts(selectedApp),
}))

const prompts = $derived(promptsQuery.data?.prompts ?? [])
const liveStatus = $derived(promptsQuery.data?.live?.[selectedApp] ?? null)

function startCreate(): void {
  editingId = null
  formName = ''
  formContent = ''
}

function selectPromptForEdit(p: CliPromptRow): void {
  editingId = p.id
  formName = p.name
  formContent = p.content
}

function switchApp(app: CliAppId): void {
  selectedApp = app
  startCreate()
}

async function handleSave(activateAfter: boolean): Promise<void> {
  if (!formName.trim()) {
    toast.error('请填写提示词名称')
    return
  }
  busy = true
  try {
    const saved = await cliManagerApi.upsertPrompt({
      id: editingId,
      app: selectedApp,
      name: formName.trim(),
      content: formContent,
    })
    editingId = saved.prompt.id
    if (activateAfter) {
      const act = await cliManagerApi.activatePrompt(saved.prompt.id)
      const backfillMsg = act.backfilled_prompt
        ? `（已自动防丢回填原文件内容为「${act.backfilled_prompt.name}」）`
        : ''
      toast.success(`已保存并写入 ${act.path}${backfillMsg}`)
      onBackupsChanged?.()
    } else {
      toast.success(`提示词预设「${saved.prompt.name}」已保存`)
      if (saved.prompt.is_active) {
        onBackupsChanged?.()
      }
    }
    await promptsQuery.refetch()
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}

async function handleActivate(p: CliPromptRow): Promise<void> {
  busy = true
  try {
    const res = await cliManagerApi.activatePrompt(p.id)
    const backfillMsg = res.backfilled_prompt
      ? `；原手写内容已自动回填保存为「${res.backfilled_prompt.name}」`
      : ''
    toast.success(`已启用「${p.name}」并写入 ${res.path}${backfillMsg}`)
    await promptsQuery.refetch()
    onBackupsChanged?.()
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}

async function handleDeactivate(): Promise<void> {
  if (!window.confirm('确定要停用当前提示词并移除本机 CLAUDE.md / AGENTS.md 吗？未保存内容会自动回填并备份。')) {
    return
  }
  busy = true
  try {
    const res = await cliManagerApi.deactivatePrompt(selectedApp, true)
    const backfillMsg = res.backfilled_prompt
      ? `（原内容已自动回填为「${res.backfilled_prompt.name}」）`
      : ''
    toast.success(`已停用并清理 ${res.path}${backfillMsg}`)
    await promptsQuery.refetch()
    onBackupsChanged?.()
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}

async function handleImportLive(): Promise<void> {
  busy = true
  try {
    const res = await cliManagerApi.importPrompt(selectedApp)
    selectPromptForEdit(res.prompt)
    toast.success(`已将本机文件导入为激活预设「${res.prompt.name}」`)
    await promptsQuery.refetch()
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}

async function handleDelete(p: CliPromptRow): Promise<void> {
  if (!window.confirm(`确定要删除提示词预设「${p.name}」吗？`)) return
  busy = true
  try {
    await cliManagerApi.deletePrompt(p.id)
    if (editingId === p.id) startCreate()
    toast.success(`已删除提示词预设「${p.name}」`)
    await promptsQuery.refetch()
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}
</script>

<div class="flex flex-col gap-5">
  <!-- 顶部 CLI 切换与本机状态 -->
  <section class="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border bg-card p-4">
    <div class="flex flex-wrap items-center gap-2">
      <Button
        variant={selectedApp === 'claude-code' ? 'default' : 'outline'}
        size="sm"
        onclick={() => switchApp('claude-code')}>
        Claude Code (CLAUDE.md)
      </Button>
      <Button
        variant={selectedApp === 'codex' ? 'default' : 'outline'}
        size="sm"
        onclick={() => switchApp('codex')}>
        Codex CLI (AGENTS.md)
      </Button>
      {#if liveStatus}
        <Badge variant={liveStatus.in_sync ? 'default' : 'secondary'}>
          {liveStatus.exists ? (liveStatus.in_sync ? '本机与激活预设一致' : '本机存在未同步手改内容') : '本机文件尚未创建'}
        </Badge>
      {/if}
    </div>

    <div class="flex flex-wrap items-center gap-2">
      <Button variant="outline" size="sm" disabled={busy || !liveStatus?.exists} onclick={handleImportLive}>
        <DownloadIcon class="size-4" />
        导入本机文件
      </Button>
      <Button variant="ghost" size="sm" disabled={busy} onclick={handleDeactivate}>
        <XCircleIcon class="size-4" />
        停用并清理文件
      </Button>
      <Button variant="secondary" size="sm" onclick={startCreate}>
        <PlusIcon class="size-4" />
        新建预设
      </Button>
    </div>
  </section>

  {#if liveStatus}
    <p class="font-mono text-xs text-muted-foreground">
      当前目标文件：{liveStatus.path}（切换或停用前会自动检测未收录内容并回填保存，同时生成备份快照）
    </p>
  {/if}

  <div class="grid gap-5 lg:grid-cols-12">
    <!-- 左侧预设列表 -->
    <section class="flex flex-col gap-2 rounded-lg border border-border bg-card p-4 lg:col-span-5">
      <h3 class="text-sm font-semibold">提示词预设列表（{prompts.length}）</h3>
      {#if promptsQuery.isPending}
        <div class="flex items-center gap-2 py-6 text-xs text-muted-foreground">
          <Spinner class="size-4" />
          加载中...
        </div>
      {:else if prompts.length === 0}
        <p class="py-6 text-xs text-muted-foreground">
          当前 CLI 暂无已保存预设。可在右侧新建，或点击「导入本机文件」收录已有内容。
        </p>
      {:else}
        <div class="flex flex-col gap-2">
          {#each prompts as p (p.id)}
            <div
              class={`rounded-md border p-3 transition-colors ${
                editingId === p.id ? 'border-primary bg-primary/5' : 'border-border'
              }`}>
              <div class="flex items-start justify-between gap-2">
                <button
                  type="button"
                  class="min-w-0 flex-1 text-left"
                  onclick={() => selectPromptForEdit(p)}>
                  <div class="flex items-center gap-1.5">
                    <FileTextIcon class="size-3.5 shrink-0 text-muted-foreground" />
                    <span class="truncate text-sm font-medium">{p.name}</span>
                    {#if p.is_active}
                      <Badge variant="default" class="text-[10px]">
                        <CheckCircle2Icon class="mr-0.5 size-3" />
                        已启用
                      </Badge>
                    {/if}
                  </div>
                  <p class="mt-1 line-clamp-2 font-mono text-[11px] text-muted-foreground">
                    {p.content.slice(0, 140) || '（空内容）'}
                  </p>
                </button>
                <div class="flex shrink-0 items-center gap-1">
                  {#if !p.is_active}
                    <Button variant="outline" size="sm" disabled={busy} onclick={() => handleActivate(p)}>
                      启用
                    </Button>
                  {/if}
                  <Button variant="ghost" size="sm" disabled={busy} onclick={() => handleDelete(p)}>
                    <Trash2Icon class="size-3.5 text-destructive" />
                  </Button>
                </div>
              </div>
            </div>
          {/each}
        </div>
      {/if}
    </section>

    <!-- 右侧编辑器 -->
    <section class="flex flex-col gap-3 rounded-lg border border-border bg-card p-4 lg:col-span-7">
      <div class="flex items-center justify-between">
        <h3 class="text-sm font-semibold">{editingId ? '编辑提示词预设' : '新建提示词预设'}</h3>
        {#if editingId}
          <Button variant="ghost" size="sm" onclick={startCreate}>切换为新建</Button>
        {/if}
      </div>

      <label class="flex flex-col gap-1 text-xs">
        <span class="font-medium text-muted-foreground">预设名称</span>
        <Input class="h-9 text-sm" bind:value={formName} placeholder="例如：Rust 架构师规范 / 精简代码审查" />
      </label>

      <label class="flex flex-col gap-1 text-xs">
        <span class="font-medium text-muted-foreground">Markdown 提示词内容</span>
        <textarea
          class="min-h-72 rounded-md border border-input bg-background p-3 font-mono text-xs leading-relaxed"
          bind:value={formContent}
          placeholder="# Global Engineering Instructions&#10;- Keep changes minimal and tested..."></textarea>
      </label>

      <div class="flex flex-wrap items-center justify-end gap-2">
        <Button variant="outline" size="sm" disabled={busy} onclick={() => handleSave(false)}>
          仅保存预设
        </Button>
        <Button size="sm" disabled={busy} onclick={() => handleSave(true)}>
          <SaveIcon class="size-4" />
          保存并立即启用写入
        </Button>
      </div>
    </section>
  </div>
</div>
