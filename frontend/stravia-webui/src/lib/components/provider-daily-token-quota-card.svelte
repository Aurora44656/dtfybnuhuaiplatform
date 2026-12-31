<script lang="ts">
import * as m from '#lib/paraglide/messages.js'
import { createQuery, useQueryClient } from '@tanstack/svelte-query'
import { toast } from 'svelte-sonner'
import {
  admin,
  type DailyTokenCountMode,
  type ProviderDailyTokenQuotaConfig,
} from '#lib/admin-client.js'
import { localizeBackendErrorMessage } from '#lib/backend-error.js'
import {
  DEFAULT_DAILY_TOKEN_LIMIT,
  formatQuotaResetTime,
  parseDailyTokenLimit,
} from '#lib/daily-quota-utils.js'
import { Badge } from '#lib/components/ui/badge/index.js'
import { Button } from '#lib/components/ui/button/index.js'
import { Input } from '#lib/components/ui/input/index.js'
import { Switch } from '#lib/components/ui/switch/index.js'
import * as Field from '#lib/components/ui/field/index.js'
import * as Select from '#lib/components/ui/select/index.js'

interface Props {
  providerId: string
}

let { providerId }: Props = $props()

const DEFAULT_TZ_OFFSET = 480
const DEFAULT_RESET_HOUR = 0

const TIMEZONE_OPTIONS = [
  { value: '480', label: 'UTC+08:00 (北京时间 / Asia/Shanghai)' },
  { value: '0', label: 'UTC+00:00 (UTC)' },
  { value: '540', label: 'UTC+09:00 (东京 / 首尔)' },
  { value: '420', label: 'UTC+07:00 (曼谷 / 雅加达)' },
  { value: '330', label: 'UTC+05:30 (印度)' },
  { value: '60', label: 'UTC+01:00 (中欧)' },
  { value: '120', label: 'UTC+02:00 (东欧)' },
  { value: '-300', label: 'UTC-05:00 (美东 EST)' },
  { value: '-240', label: 'UTC-04:00 (美东 EDT)' },
  { value: '-480', label: 'UTC-08:00 (美西 PST)' },
  { value: '-420', label: 'UTC-07:00 (美西 PDT)' },
] as const

const HOUR_OPTIONS = Array.from({ length: 24 }, (_, hour) => ({
  value: String(hour),
  label: `${String(hour).padStart(2, '0')}:00`,
}))

const LIMIT_PRESETS = [
  { label: '50M', value: 50_000_000 },
  { label: '99.6M', value: 99_600_000 },
  { label: '100M', value: 100_000_000 },
  { label: '200M', value: 200_000_000 },
  { label: '500M', value: 500_000_000 },
] as const

const queryClient = useQueryClient()
const quotaQuery = createQuery(() => ({
  queryKey: ['provider-daily-token-quota', providerId],
  queryFn: () => admin.providers.dailyTokenQuota(providerId),
  refetchInterval: 30_000,
}))

let initializedFor = $state('')
let enabled = $state(false)
let limitText = $state(String(DEFAULT_DAILY_TOKEN_LIMIT))
let countMode = $state<DailyTokenCountMode>('total')
let tzOffsetText = $state(String(DEFAULT_TZ_OFFSET))
let resetHourText = $state(String(DEFAULT_RESET_HOUR))
let saving = $state(false)

$effect(() => {
  const data = quotaQuery.data
  if (!data || data.provider_id !== providerId || initializedFor === providerId) return
  initializedFor = providerId
  enabled = data.config.enabled
  limitText = String(data.config.daily_token_limit || DEFAULT_DAILY_TOKEN_LIMIT)
  countMode = data.config.count_mode
  tzOffsetText = String(data.config.reset_tz_offset_minutes)
  resetHourText = String(data.config.reset_hour)
})

const ready = $derived(initializedFor === providerId && !quotaQuery.isPending)
const status = $derived(quotaQuery.data?.provider_id === providerId ? quotaQuery.data : undefined)
const parsedLimit = $derived(parseDailyTokenLimit(limitText))

const usageRatio = $derived.by(() => {
  if (!status || !status.config.enabled || status.config.daily_token_limit <= 0) return 0
  return Math.min(100, (status.used_tokens / status.config.daily_token_limit) * 100)
})

function countModeLabel(mode: DailyTokenCountMode): string {
  switch (mode) {
    case 'total':
      return m.providers_daily_token_quota_mode_total()
    case 'net':
      return m.providers_daily_token_quota_mode_net()
    case 'input_only':
      return m.providers_daily_token_quota_mode_input_only()
    case 'output_only':
      return m.providers_daily_token_quota_mode_output_only()
  }
}

function formatTokens(value: number): string {
  if (value >= 1_000_000) {
    return `${(value / 1_000_000).toFixed(2)}M (${value.toLocaleString()})`
  }
  return value.toLocaleString()
}

async function saveQuota(): Promise<void> {
  if (saving || !ready) return
  if (enabled && parsedLimit <= 0) {
    toast.error(m.providers_daily_token_quota_limit_hint())
    return
  }
  const tzOffset = Number.parseInt(tzOffsetText, 10)
  const resetHour = Number.parseInt(resetHourText, 10)
  const payload: ProviderDailyTokenQuotaConfig = {
    enabled,
    daily_token_limit: parsedLimit > 0 ? parsedLimit : DEFAULT_DAILY_TOKEN_LIMIT,
    count_mode: countMode,
    reset_tz_offset_minutes: Number.isFinite(tzOffset) ? tzOffset : DEFAULT_TZ_OFFSET,
    reset_hour: Number.isFinite(resetHour) ? resetHour : DEFAULT_RESET_HOUR,
  }
  saving = true
  try {
    const updated = await admin.providers.setDailyTokenQuota(providerId, payload)
    queryClient.setQueryData(['provider-daily-token-quota', providerId], updated)
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ['provider-daily-token-quotas'] }),
      queryClient.invalidateQueries({ queryKey: ['providers'] }),
      queryClient.invalidateQueries({ queryKey: ['models'] }),
      queryClient.invalidateQueries({ queryKey: ['model-target-statuses'] }),
    ])
    toast.success(m.providers_daily_token_quota_saved())
  } catch (error) {
    toast.error(localizeBackendErrorMessage(error))
  } finally {
    saving = false
  }
}
</script>

<section class="content-column mt-6 rounded-xl border p-5" aria-labelledby="provider-daily-token-quota-title">
  <div class="flex flex-wrap items-start justify-between gap-3">
    <div class="space-y-1">
      <div class="flex items-center gap-2">
        <h2 id="provider-daily-token-quota-title" class="text-base font-semibold">
          {m.providers_daily_token_quota_title()}
        </h2>
        {#if status?.exhausted}
          <Badge variant="destructive">{m.providers_daily_token_quota_exhausted()}</Badge>
        {/if}
      </div>
      <p class="text-sm text-muted-foreground">{m.providers_daily_token_quota_help()}</p>
    </div>
    <div class="flex items-center gap-2">
      <Switch
        id="daily-token-quota-enabled"
        checked={enabled}
        disabled={saving}
        onCheckedChange={(checked: boolean) => {
          enabled = checked
          if (checked && parsedLimit <= 0) {
            limitText = String(DEFAULT_DAILY_TOKEN_LIMIT)
          }
        }} />
      <label for="daily-token-quota-enabled" class="text-sm font-medium">
        {m.providers_daily_token_quota_enable()}
      </label>
    </div>
  </div>

  {#if status?.config.enabled}
    <div class="mt-4 rounded-lg bg-muted/40 p-3 text-xs">
      <div class="flex flex-wrap items-center justify-between gap-2 tabular-nums">
        <span>
          {m.providers_daily_token_quota_used()}:
          <strong>{formatTokens(status.used_tokens)}</strong>
          / {formatTokens(status.config.daily_token_limit)}
          ({usageRatio.toFixed(1)}%)
        </span>
        <span class="text-muted-foreground">
          {m.providers_daily_token_quota_next_reset()}: {formatQuotaResetTime(status.reset_at_ms)}
        </span>
      </div>
      <div class="mt-2 h-2 w-full overflow-hidden rounded-full bg-muted">
        <div
          class={[
            'h-full transition-all',
            status.exhausted ? 'bg-destructive' : usageRatio >= 85 ? 'bg-warning' : 'bg-primary',
          ]}
          style={`width: ${usageRatio.toFixed(1)}%`}></div>
      </div>
    </div>
  {/if}

  <div class="mt-4 grid gap-4 sm:grid-cols-2">
    <Field.Field>
      <Field.FieldLabel for="daily-token-limit">{m.providers_daily_token_quota_limit()}</Field.FieldLabel>
      <Input
        id="daily-token-limit"
        type="text"
        inputmode="numeric"
        bind:value={limitText}
        disabled={saving || !ready || !enabled} />
      <div class="mt-1.5 flex flex-wrap gap-1.5">
        {#each LIMIT_PRESETS as preset (preset.value)}
          <Button
            type="button"
            size="sm"
            variant={parsedLimit === preset.value ? 'secondary' : 'outline'}
            class="h-6 px-2 text-xs"
            disabled={saving || !enabled}
            onclick={() => {
              limitText = String(preset.value)
            }}>
            {preset.label}
          </Button>
        {/each}
      </div>
      <p class="mt-1 text-xs text-muted-foreground">{m.providers_daily_token_quota_limit_hint()}</p>
    </Field.Field>

    <Field.Field>
      <Field.FieldLabel for="daily-token-count-mode">{m.providers_daily_token_quota_mode()}</Field.FieldLabel>
      <Select.Root
        type="single"
        value={countMode}
        disabled={saving || !enabled}
        onValueChange={(value: string) => {
          if (value === 'total' || value === 'net' || value === 'input_only' || value === 'output_only') {
            countMode = value
          }
        }}>
        <Select.Trigger id="daily-token-count-mode" class="w-full">
          {countModeLabel(countMode)}
        </Select.Trigger>
        <Select.Content>
          <Select.Group>
            <Select.Item value="total" label={m.providers_daily_token_quota_mode_total()}>
              {m.providers_daily_token_quota_mode_total()}
            </Select.Item>
            <Select.Item value="net" label={m.providers_daily_token_quota_mode_net()}>
              {m.providers_daily_token_quota_mode_net()}
            </Select.Item>
            <Select.Item value="input_only" label={m.providers_daily_token_quota_mode_input_only()}>
              {m.providers_daily_token_quota_mode_input_only()}
            </Select.Item>
            <Select.Item value="output_only" label={m.providers_daily_token_quota_mode_output_only()}>
              {m.providers_daily_token_quota_mode_output_only()}
            </Select.Item>
          </Select.Group>
        </Select.Content>
      </Select.Root>
    </Field.Field>

    <Field.Field>
      <Field.FieldLabel for="daily-token-tz">{m.providers_daily_token_quota_timezone()}</Field.FieldLabel>
      <Select.Root
        type="single"
        value={tzOffsetText}
        disabled={saving || !enabled}
        onValueChange={(value: string) => {
          if (value) tzOffsetText = value
        }}>
        <Select.Trigger id="daily-token-tz" class="w-full">
          {TIMEZONE_OPTIONS.find((item) => item.value === tzOffsetText)?.label ?? `UTC${Number(tzOffsetText) >= 0 ? '+' : ''}${Number(tzOffsetText) / 60}`}
        </Select.Trigger>
        <Select.Content>
          <Select.Group>
            {#each TIMEZONE_OPTIONS as tz (tz.value)}
              <Select.Item value={tz.value} label={tz.label}>{tz.label}</Select.Item>
            {/each}
          </Select.Group>
        </Select.Content>
      </Select.Root>
    </Field.Field>

    <Field.Field>
      <Field.FieldLabel for="daily-token-reset-hour">{m.providers_daily_token_quota_reset_hour()}</Field.FieldLabel>
      <Select.Root
        type="single"
        value={resetHourText}
        disabled={saving || !enabled}
        onValueChange={(value: string) => {
          if (value) resetHourText = value
        }}>
        <Select.Trigger id="daily-token-reset-hour" class="w-full">
          {HOUR_OPTIONS.find((item) => item.value === resetHourText)?.label ?? '00:00'}
        </Select.Trigger>
        <Select.Content>
          <Select.Group>
            {#each HOUR_OPTIONS as hour (hour.value)}
              <Select.Item value={hour.value} label={hour.label}>{hour.label}</Select.Item>
            {/each}
          </Select.Group>
        </Select.Content>
      </Select.Root>
    </Field.Field>
  </div>

  <div class="mt-4 flex justify-end">
    <Button type="button" onclick={() => void saveQuota()} disabled={saving || !ready}>
      {m.providers_daily_token_quota_save()}
    </Button>
  </div>
</section>
