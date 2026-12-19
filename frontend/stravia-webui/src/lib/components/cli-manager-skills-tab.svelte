<script lang="ts">
import { createQuery } from '@tanstack/svelte-query'
import { toast } from 'svelte-sonner'
import DownloadIcon from '@lucide/svelte/icons/download'
import FolderSyncIcon from '@lucide/svelte/icons/folder-sync'
import GlobeIcon from '@lucide/svelte/icons/globe'
import PencilIcon from '@lucide/svelte/icons/pencil'
import PlusIcon from '@lucide/svelte/icons/plus'
import SaveIcon from '@lucide/svelte/icons/save'
import SparklesIcon from '@lucide/svelte/icons/sparkles'
import Trash2Icon from '@lucide/svelte/icons/trash-2'
import UploadIcon from '@lucide/svelte/icons/upload'
import {
  cliManagerApi,
  type CliSkillSyncMethod,
  type CliSkillView,
} from '#lib/admin-client.js'
import { localizeBackendErrorMessage } from '#lib/backend-error.js'
import { Badge } from '#lib/components/ui/badge/index.js'
import { Button } from '#lib/components/ui/button/index.js'
import { Input } from '#lib/components/ui/input/index.js'
import { Spinner } from '#lib/components/ui/spinner/index.js'
import { Switch } from '#lib/components/ui/switch/index.js'

const skillsQuery = createQuery(() => ({
  queryKey: ['cli-manager', 'skills'],
  queryFn: () => cliManagerApi.listSkills(),
}))

const skills = $derived(skillsQuery.data?.skills ?? [])
const skillsRoot = $derived(skillsQuery.data?.skills_root ?? 'data/cli_skills')
const claudeSkillsDir = $derived(skillsQuery.data?.claude_skills_dir ?? '~/.claude/skills')
const codexSkillsDir = $derived(skillsQuery.data?.codex_skills_dir ?? '~/.codex/skills')

type PanelMode = null | 'inline' | 'zip' | 'github'
let panelMode = $state<PanelMode>(null)
let busy = $state(false)
let togglingId = $state<string | null>(null)

// Inline editor state
let editingExisting = $state(false)
let inlineId = $state('')
let inlineName = $state('')
let inlineContent = $state('')
let inlineClaude = $state(true)
let inlineCodex = $state(true)

// ZIP upload state
let zipId = $state('')
let zipFilename = $state('')
let zipBase64 = $state('')
let zipClaude = $state(true)
let zipCodex = $state(true)

// GitHub install state
let ghRepoUrl = $state('')
let ghBranch = $state('')
let ghSubdir = $state('')
let ghId = $state('')
let ghClaude = $state(true)
let ghCodex = $state(true)

function sourceBadgeLabel(sourceType: string): string {
  switch (sourceType) {
    case 'local':
      return '本机导入'
    case 'zip':
      return 'ZIP 安装'
    case 'github':
      return 'GitHub'
    case 'inline':
      return '在线创建'
    default:
      return sourceType
  }
}

function methodBadgeLabel(method: CliSkillSyncMethod, installed: boolean): string {
  if (!installed) return '未分发'
  if (method === 'symlink') return '软链'
  if (method === 'copy') return '复制'
  return '已就绪'
}

function openCreateInline(): void {
  editingExisting = false
  inlineId = ''
  inlineName = ''
  inlineContent = `---
name: my-skill
description: 简述该技能的用途与触发场景
---

# 指令说明

在这里编写给 Claude Code / Codex 的详细工作流、约束与参考示例。
`
  inlineClaude = true
  inlineCodex = true
  panelMode = 'inline'
}

async function openEditSkill(skill: CliSkillView): Promise<void> {
  busy = true
  try {
    const res = await cliManagerApi.getSkill(skill.id)
    editingExisting = true
    inlineId = res.skill.id
    inlineName = res.skill.name
    inlineContent = res.skill.skill_md_content
    inlineClaude = res.skill.enabled_claude
    inlineCodex = res.skill.enabled_codex
    panelMode = 'inline'
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}

async function handleSaveInline(): Promise<void> {
  if (!inlineId.trim()) {
    toast.error('请填写 Skill ID（如 code-reviewer）')
    return
  }
  if (!inlineContent.trim()) {
    toast.error('SKILL.md 内容不能为空')
    return
  }
  busy = true
  try {
    await cliManagerApi.upsertSkill({
      id: inlineId.trim(),
      name: inlineName.trim() || null,
      skill_md_content: inlineContent,
      enabled_claude: inlineClaude,
      enabled_codex: inlineCodex,
    })
    toast.success(`Skill「${inlineId.trim()}」已保存并完成分发同步`)
    panelMode = null
    await skillsQuery.refetch()
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}

async function handleScanLocal(): Promise<void> {
  busy = true
  try {
    const res = await cliManagerApi.scanSkills()
    toast.success(`本机扫描完成：新导入 ${res.imported} 个，更新 ${res.updated} 个，跳过 ${res.skipped} 个`)
    await skillsQuery.refetch()
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}

async function handleSyncAll(): Promise<void> {
  busy = true
  try {
    const res = await cliManagerApi.syncSkills()
    toast.success(
      `全量同步完成：Claude Code ${res.claude_synced} 个，Codex ${res.codex_synced} 个，清理 ${res.removed} 个`,
    )
    await skillsQuery.refetch()
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}

function handleZipFileChange(e: Event): void {
  const input = e.currentTarget as HTMLInputElement
  const file = input.files?.[0]
  if (!file) {
    zipFilename = ''
    zipBase64 = ''
    return
  }
  if (file.size > 20 * 1024 * 1024) {
    toast.error('ZIP 文件大小不能超过 20 MB')
    input.value = ''
    zipFilename = ''
    zipBase64 = ''
    return
  }
  zipFilename = file.name
  const reader = new FileReader()
  reader.onload = () => {
    zipBase64 = typeof reader.result === 'string' ? reader.result : ''
  }
  reader.onerror = () => {
    toast.error('读取本地 ZIP 文件失败')
  }
  reader.readAsDataURL(file)
}

async function handleInstallZip(): Promise<void> {
  if (!zipBase64) {
    toast.error('请先选择本地 .zip 技能包文件')
    return
  }
  busy = true
  try {
    const res = await cliManagerApi.importSkillZip({
      id: zipId.trim() || null,
      filename: zipFilename || null,
      zip_base64: zipBase64,
      enabled_claude: zipClaude,
      enabled_codex: zipCodex,
    })
    toast.success(`已从 ZIP 安装并分发 Skill「${res.skill.name}」(${res.skill.id})`)
    zipId = ''
    zipFilename = ''
    zipBase64 = ''
    panelMode = null
    await skillsQuery.refetch()
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}

async function handleInstallGithub(): Promise<void> {
  if (!ghRepoUrl.trim()) {
    toast.error('请输入 GitHub 仓库地址（如 owner/repo 或含子目录的完整 URL）')
    return
  }
  busy = true
  try {
    const res = await cliManagerApi.installSkillGithub({
      repo_url: ghRepoUrl.trim(),
      branch: ghBranch.trim() || null,
      subdir: ghSubdir.trim() || null,
      id: ghId.trim() || null,
      enabled_claude: ghClaude,
      enabled_codex: ghCodex,
    })
    toast.success(`已从 GitHub 安装并分发 Skill「${res.skill.name}」(${res.skill.id})`)
    ghRepoUrl = ''
    ghBranch = ''
    ghSubdir = ''
    ghId = ''
    panelMode = null
    await skillsQuery.refetch()
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}

async function handleToggleApp(skill: CliSkillView, app: 'claude' | 'codex', nextVal: boolean): Promise<void> {
  togglingId = skill.id
  try {
    const nextClaude = app === 'claude' ? nextVal : skill.enabled_claude
    const nextCodex = app === 'codex' ? nextVal : skill.enabled_codex
    await cliManagerApi.toggleSkill(skill.id, nextClaude, nextCodex)
    await skillsQuery.refetch()
    toast.success(
      `已${nextVal ? '启用并分发' : '停用并移除'} ${app === 'claude' ? 'Claude Code' : 'Codex'} 的「${skill.name}」`,
    )
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    togglingId = null
  }
}

async function handleDeleteSkill(skill: CliSkillView): Promise<void> {
  if (!window.confirm(`确定要彻底删除 Skill「${skill.name}」(${skill.id}) 吗？将同步移除两个 CLI 目录中的软链/副本以及中央仓库文件。`)) {
    return
  }
  busy = true
  try {
    await cliManagerApi.deleteSkill(skill.id)
    toast.success(`已删除 Skill「${skill.name}」`)
    await skillsQuery.refetch()
  } catch (err) {
    toast.error(localizeBackendErrorMessage(err))
  } finally {
    busy = false
  }
}
</script>

<div class="flex flex-col gap-5">
  <!-- 顶部路径与操作栏 -->
  <section class="rounded-lg border border-border bg-card p-4">
    <div class="flex flex-wrap items-center justify-between gap-3">
      <div class="space-y-1">
        <div class="flex items-center gap-2 text-sm font-semibold">
          <SparklesIcon class="size-4 text-primary" />
          统一 Skills 中央仓库与跨 CLI 分发
        </div>
        <div class="flex flex-wrap gap-x-4 gap-y-1 font-mono text-xs text-muted-foreground">
          <span>SSOT：{skillsRoot}</span>
          <span>Claude：{claudeSkillsDir}</span>
          <span>Codex：{codexSkillsDir}</span>
        </div>
      </div>

      <div class="flex flex-wrap items-center gap-2">
        <Button variant="outline" size="sm" disabled={busy} onclick={handleScanLocal}>
          <DownloadIcon class="size-4" />
          扫描本机导入
        </Button>
        <Button variant="outline" size="sm" disabled={busy} onclick={openCreateInline}>
          <PlusIcon class="size-4" />
          新建 Skill
        </Button>
        <Button
          variant={panelMode === 'zip' ? 'default' : 'outline'}
          size="sm"
          disabled={busy}
          onclick={() => (panelMode = panelMode === 'zip' ? null : 'zip')}>
          <UploadIcon class="size-4" />
          上传 ZIP
        </Button>
        <Button
          variant={panelMode === 'github' ? 'default' : 'outline'}
          size="sm"
          disabled={busy}
          onclick={() => (panelMode = panelMode === 'github' ? null : 'github')}>
          <GlobeIcon class="size-4" />
          GitHub 安装
        </Button>
        <Button size="sm" disabled={busy} onclick={handleSyncAll}>
          <FolderSyncIcon class="size-4" />
          全部重新同步
        </Button>
      </div>
    </div>
    <p class="mt-2 text-xs text-muted-foreground">
      分发时优先创建目录软链接；在未开启开发者模式的 Windows 环境下若软链受限，将自动回退为完整目录复制，开箱即用。
    </p>
  </section>

  <!-- 1. 在线新建 / 编辑 SKILL.md 面板 -->
  {#if panelMode === 'inline'}
    <section class="flex flex-col gap-3 rounded-lg border-2 border-primary/40 bg-card p-5">
      <div class="flex items-center justify-between gap-2">
        <h3 class="text-sm font-semibold">
          {editingExisting ? `编辑 Skill：${inlineId}` : '在线新建 Skill'}
        </h3>
        <Button variant="ghost" size="sm" onclick={() => (panelMode = null)}>关闭</Button>
      </div>

      <div class="grid gap-3 sm:grid-cols-2">
        <label class="flex flex-col gap-1 text-xs">
          <span class="font-medium text-muted-foreground">Skill ID（目录名，字母/数字/-/_）</span>
          <Input
            class="h-9 font-mono text-xs"
            bind:value={inlineId}
            disabled={editingExisting}
            placeholder="例如 code-reviewer" />
        </label>
        <label class="flex flex-col gap-1 text-xs">
          <span class="font-medium text-muted-foreground">显示名称（可选，留空读取 frontmatter name）</span>
          <Input class="h-9 text-xs" bind:value={inlineName} placeholder="例如 Code Reviewer" />
        </label>
      </div>

      <label class="flex flex-col gap-1 text-xs">
        <span class="font-medium text-muted-foreground">SKILL.md 内容</span>
        <textarea
          class="min-h-56 rounded-md border border-input bg-background p-3 font-mono text-xs leading-relaxed"
          bind:value={inlineContent}></textarea>
      </label>

      <div class="flex flex-wrap items-center justify-between gap-3">
        <div class="flex flex-wrap items-center gap-5 text-xs">
          <div class="flex items-center gap-2">
            <span>分发至 Claude Code</span>
            <Switch bind:checked={inlineClaude} />
          </div>
          <div class="flex items-center gap-2">
            <span>分发至 Codex</span>
            <Switch bind:checked={inlineCodex} />
          </div>
        </div>
        <Button size="sm" disabled={busy} onclick={handleSaveInline}>
          <SaveIcon class="size-4" />
          保存并同步
        </Button>
      </div>
    </section>
  {/if}

  <!-- 2. 上传 ZIP 安装面板 -->
  {#if panelMode === 'zip'}
    <section class="flex flex-col gap-3 rounded-lg border-2 border-primary/40 bg-card p-5">
      <div class="flex items-center justify-between gap-2">
        <h3 class="text-sm font-semibold">上传本地 ZIP 技能包（上限 20 MB，自动识别 SKILL.md 目录）</h3>
        <Button variant="ghost" size="sm" onclick={() => (panelMode = null)}>关闭</Button>
      </div>

      <div class="grid gap-3 sm:grid-cols-2">
        <label class="flex flex-col gap-1 text-xs">
          <span class="font-medium text-muted-foreground">选择 .zip 文件</span>
          <input
            type="file"
            accept=".zip,application/zip"
            class="h-9 rounded-md border border-input bg-background px-2.5 py-1.5 text-xs"
            onchange={handleZipFileChange} />
        </label>
        <label class="flex flex-col gap-1 text-xs">
          <span class="font-medium text-muted-foreground">自定义 Skill ID（可选，留空自动推断）</span>
          <Input class="h-9 font-mono text-xs" bind:value={zipId} placeholder="留空自动从目录或 SKILL.md 识别" />
        </label>
      </div>

      <div class="flex flex-wrap items-center justify-between gap-3">
        <div class="flex flex-wrap items-center gap-5 text-xs">
          <div class="flex items-center gap-2">
            <span>分发至 Claude Code</span>
            <Switch bind:checked={zipClaude} />
          </div>
          <div class="flex items-center gap-2">
            <span>分发至 Codex</span>
            <Switch bind:checked={zipCodex} />
          </div>
        </div>
        <Button size="sm" disabled={busy || !zipBase64} onclick={handleInstallZip}>
          <UploadIcon class="size-4" />
          {busy ? '正在解压安装...' : '确认安装并分发'}
        </Button>
      </div>
    </section>
  {/if}

  <!-- 3. 从 GitHub 安装面板 -->
  {#if panelMode === 'github'}
    <section class="flex flex-col gap-3 rounded-lg border-2 border-primary/40 bg-card p-5">
      <div class="flex items-center justify-between gap-2">
        <h3 class="text-sm font-semibold">从 GitHub 仓库或子目录安装 Skill</h3>
        <Button variant="ghost" size="sm" onclick={() => (panelMode = null)}>关闭</Button>
      </div>

      <div class="grid gap-3 sm:grid-cols-2">
        <label class="flex flex-col gap-1 text-xs sm:col-span-2">
          <span class="font-medium text-muted-foreground">
            仓库地址（支持 <code>owner/repo</code> 或 <code>https://github.com/owner/repo/tree/main/skills/xxx</code>）
          </span>
          <Input
            class="h-9 font-mono text-xs"
            bind:value={ghRepoUrl}
            placeholder="https://github.com/owner/repo/tree/main/skills/my-skill" />
        </label>
        <label class="flex flex-col gap-1 text-xs">
          <span class="font-medium text-muted-foreground">分支（可选，默认自动尝试 main / master）</span>
          <Input class="h-9 font-mono text-xs" bind:value={ghBranch} placeholder="main" />
        </label>
        <label class="flex flex-col gap-1 text-xs">
          <span class="font-medium text-muted-foreground">子目录路径（可选，URL 已含 tree/ 时自动解析）</span>
          <Input class="h-9 font-mono text-xs" bind:value={ghSubdir} placeholder="skills/my-skill" />
        </label>
        <label class="flex flex-col gap-1 text-xs sm:col-span-2">
          <span class="font-medium text-muted-foreground">自定义 Skill ID（可选）</span>
          <Input class="h-9 font-mono text-xs" bind:value={ghId} placeholder="留空自动推断" />
        </label>
      </div>

      <div class="flex flex-wrap items-center justify-between gap-3">
        <div class="flex flex-wrap items-center gap-5 text-xs">
          <div class="flex items-center gap-2">
            <span>分发至 Claude Code</span>
            <Switch bind:checked={ghClaude} />
          </div>
          <div class="flex items-center gap-2">
            <span>分发至 Codex</span>
            <Switch bind:checked={ghCodex} />
          </div>
        </div>
        <Button size="sm" disabled={busy || !ghRepoUrl.trim()} onclick={handleInstallGithub}>
          <GlobeIcon class="size-4" />
          {busy ? '正在拉取安装...' : '下载并分发'}
        </Button>
      </div>
    </section>
  {/if}

  <!-- Skills 列表 -->
  {#if skillsQuery.isPending}
    <div class="flex items-center gap-2 py-8 text-sm text-muted-foreground">
      <Spinner class="size-4" />
      正在加载 Skills 技能库...
    </div>
  {:else if skills.length === 0}
    <div class="rounded-lg border border-dashed border-border bg-muted/20 p-8 text-center text-sm text-muted-foreground">
      当前中央仓库尚无 Skill。可点击上方「扫描本机导入」纳管已有的 Claude Code / Codex 技能，或直接新建 / 上传 ZIP / 从 GitHub 安装。
    </div>
  {:else}
    <div class="grid gap-3 md:grid-cols-2">
      {#each skills as skill (skill.id)}
        <article class="flex flex-col gap-3 rounded-lg border border-border bg-card p-4">
          <div class="flex items-start justify-between gap-2">
            <div class="min-w-0 space-y-1">
              <div class="flex flex-wrap items-center gap-2">
                <h3 class="truncate text-sm font-semibold">{skill.name}</h3>
                <code class="rounded bg-muted px-1.5 py-0.5 text-[11px]">{skill.id}</code>
                <Badge variant="secondary" class="text-[10px]">{sourceBadgeLabel(skill.source_type)}</Badge>
                <Badge variant="outline" class="text-[10px]">{skill.file_count} 文件</Badge>
              </div>
              {#if skill.description}
                <p class="line-clamp-2 text-xs text-muted-foreground">{skill.description}</p>
              {:else if !skill.has_skill_md}
                <p class="text-xs text-amber-600 dark:text-amber-400">目录中未检测到 SKILL.md，可点击编辑补充</p>
              {/if}
              {#if skill.source_uri}
                <p class="truncate font-mono text-[11px] text-muted-foreground">{skill.source_uri}</p>
              {/if}
            </div>

            <div class="flex shrink-0 items-center gap-1">
              <Button variant="ghost" size="sm" disabled={busy} onclick={() => openEditSkill(skill)}>
                <PencilIcon class="size-3.5" />
                编辑
              </Button>
              <Button variant="ghost" size="sm" disabled={busy} onclick={() => handleDeleteSkill(skill)}>
                <Trash2Icon class="size-3.5 text-destructive" />
              </Button>
            </div>
          </div>

          <div class="mt-auto grid gap-2 rounded-md border border-border/70 bg-muted/20 p-2.5 text-xs sm:grid-cols-2">
            <div class="flex items-center justify-between gap-2">
              <div class="flex items-center gap-1.5">
                <span class="font-medium">Claude Code</span>
                <Badge variant={skill.claude_status.installed ? 'default' : 'outline'} class="text-[10px]">
                  {methodBadgeLabel(skill.claude_status.method, skill.claude_status.installed)}
                </Badge>
              </div>
              <Switch
                checked={skill.enabled_claude}
                disabled={togglingId === skill.id}
                onCheckedChange={(v) => handleToggleApp(skill, 'claude', v)} />
            </div>

            <div class="flex items-center justify-between gap-2">
              <div class="flex items-center gap-1.5">
                <span class="font-medium">Codex</span>
                <Badge variant={skill.codex_status.installed ? 'default' : 'outline'} class="text-[10px]">
                  {methodBadgeLabel(skill.codex_status.method, skill.codex_status.installed)}
                </Badge>
              </div>
              <Switch
                checked={skill.enabled_codex}
                disabled={togglingId === skill.id}
                onCheckedChange={(v) => handleToggleApp(skill, 'codex', v)} />
            </div>
          </div>
        </article>
      {/each}
    </div>
  {/if}
</div>
