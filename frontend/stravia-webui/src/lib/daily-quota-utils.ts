export const DEFAULT_DAILY_TOKEN_LIMIT = 99_600_000
export const DEFAULT_SPILLOVER_THRESHOLD = 50

export type NumericInputValue = string | number | null | undefined

/**
 * Safely parse a daily token limit from either a string (including comma/space/underscore
 * separators) or a JS number/null produced by Svelte input bindings. Returns 0 when invalid.
 */
export function parseDailyTokenLimit(value: NumericInputValue): number {
  if (typeof value === 'number') {
    return Number.isFinite(value) && value > 0 ? Math.trunc(value) : 0
  }
  const raw = String(value ?? '').replace(/[,_\s]/g, '').trim()
  if (!raw || !/^\d+$/.test(raw)) return 0
  const parsed = Number.parseInt(raw, 10)
  return Number.isSafeInteger(parsed) && parsed > 0 ? parsed : 0
}

/**
 * Safely parse a spillover threshold percentage (clamped to 1..=100, defaulting to 50)
 * from either a string or a JS number/null produced by Svelte input bindings.
 */
export function parseSpilloverThreshold(value: NumericInputValue): number {
  if (typeof value === 'number') {
    if (!Number.isFinite(value)) return DEFAULT_SPILLOVER_THRESHOLD
    return Math.min(100, Math.max(1, Math.trunc(value)))
  }
  const raw = String(value ?? '').trim()
  if (!raw) return DEFAULT_SPILLOVER_THRESHOLD
  const parsed = Number.parseInt(raw, 10)
  if (!Number.isFinite(parsed)) return DEFAULT_SPILLOVER_THRESHOLD
  return Math.min(100, Math.max(1, parsed))
}

/** Parse raw JSON string for `route_spillover_thresholds` into a sanitized map. */
export function parseSpilloverThresholdMap(raw: string | null | undefined): Record<string, number> {
  if (!raw) return {}
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {}
    const out: Record<string, number> = {}
    for (const [k, v] of Object.entries(parsed)) {
      if (typeof v === 'number' && Number.isFinite(v) && v >= 1 && v <= 100) {
        out[k] = Math.round(v)
      }
    }
    return out
  } catch {
    return {}
  }
}

/** Resolve threshold for a route: prefer stable `routeId`, fallback to legacy `modelId`. */
export function resolveRouteSpilloverThreshold(
  map: Record<string, number>,
  routeId: string | null | undefined,
  modelId: string | null | undefined,
): number | undefined {
  if (routeId && routeId in map) return map[routeId]
  if (modelId && modelId in map) return map[modelId]
  return undefined
}

/**
 * Merge a single route's spillover threshold into the latest server map using stable `routeId`,
 * removing any legacy `modelId`-keyed entry if `modelId !== routeId`.
 */
export function mergeRouteSpilloverThreshold(
  latestServerMap: Record<string, number>,
  routeId: string,
  threshold: number,
  legacyModelIds: readonly (string | null | undefined)[] = [],
): Record<string, number> {
  const next: Record<string, number> = { ...latestServerMap }
  for (const legacyKey of legacyModelIds) {
    if (legacyKey && legacyKey !== routeId && legacyKey in next) {
      delete next[legacyKey]
    }
  }
  next[routeId] = Math.min(100, Math.max(1, Math.trunc(threshold)))
  return next
}

/** Format reset timestamp in milliseconds; never returns "Invalid Date". */
export function formatQuotaResetTime(ms: number | null | undefined): string {
  if (typeof ms !== 'number' || !Number.isFinite(ms) || ms <= 0) return '-'
  const date = new Date(ms)
  if (Number.isNaN(date.getTime())) return '-'
  return date.toLocaleString()
}
