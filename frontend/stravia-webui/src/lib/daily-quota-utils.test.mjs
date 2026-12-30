import test from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { createRequire } from 'node:module'

const require = createRequire(import.meta.url)
const ts = require('../../node_modules/typescript/lib/typescript.js')
const currentDir = path.dirname(fileURLToPath(import.meta.url))
const repoRoot = path.resolve(currentDir, '../../../..')

const utilsPath = path.resolve(currentDir, 'daily-quota-utils.ts')
const utilsSrc = fs.readFileSync(utilsPath, 'utf8')
const transpiled = ts.transpileModule(utilsSrc, {
  compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 },
}).outputText
const mod = await import(`data:text/javascript;base64,${Buffer.from(transpiled).toString('base64')}`)

test('Bug #9: parseDailyTokenLimit safely handles string, number, null, undefined without TypeError', () => {
  assert.equal(mod.parseDailyTokenLimit('99600000'), 99_600_000)
  assert.equal(mod.parseDailyTokenLimit('99,600,000'), 99_600_000)
  assert.equal(mod.parseDailyTokenLimit(' 100_000_000 '), 100_000_000)
  assert.equal(mod.parseDailyTokenLimit(99_600_000), 99_600_000)
  assert.equal(mod.parseDailyTokenLimit(5_000_000_000), 5_000_000_000)
  assert.equal(mod.parseDailyTokenLimit(0), 0)
  assert.equal(mod.parseDailyTokenLimit(-10), 0)
  assert.equal(mod.parseDailyTokenLimit(Number.NaN), 0)
  assert.equal(mod.parseDailyTokenLimit(null), 0)
  assert.equal(mod.parseDailyTokenLimit(undefined), 0)
  assert.equal(mod.parseDailyTokenLimit(''), 0)
  assert.equal(mod.parseDailyTokenLimit('abc'), 0)
})

test('Bug #10: parseSpilloverThreshold safely handles string, number, null, undefined and clamps 1..=100', () => {
  assert.equal(mod.parseSpilloverThreshold('60'), 60)
  assert.equal(mod.parseSpilloverThreshold(' 75 '), 75)
  assert.equal(mod.parseSpilloverThreshold(65), 65)
  assert.equal(mod.parseSpilloverThreshold(0), 1)
  assert.equal(mod.parseSpilloverThreshold(-5), 1)
  assert.equal(mod.parseSpilloverThreshold(150), 100)
  assert.equal(mod.parseSpilloverThreshold(Number.NaN), 50)
  assert.equal(mod.parseSpilloverThreshold(null), 50)
  assert.equal(mod.parseSpilloverThreshold(undefined), 50)
  assert.equal(mod.parseSpilloverThreshold(''), 50)
  assert.equal(mod.parseSpilloverThreshold('invalid'), 50)
})

test('Bug #1 & #3: spillover threshold resolution prefers route.id, falls back to model_id, and merges without wiping other routes', () => {
  const serverMap = mod.parseSpilloverThresholdMap(
    JSON.stringify({
      'other-route-uuid': 70,
      'claude-sonnet-4-5': 40,
    }),
  )
  assert.equal(
    mod.resolveRouteSpilloverThreshold(serverMap, 'route-uuid-1', 'claude-sonnet-4-5'),
    40,
  )
  const merged = mod.mergeRouteSpilloverThreshold(serverMap, 'route-uuid-1', 60, [
    'claude-sonnet-4-5',
  ])
  assert.deepEqual(merged, {
    'other-route-uuid': 70,
    'route-uuid-1': 60,
  })
  assert.equal(
    mod.resolveRouteSpilloverThreshold(
      { 'route-uuid-1': 60, 'claude-sonnet-4-5': 40 },
      'route-uuid-1',
      'claude-sonnet-4-5',
    ),
    60,
  )
})

test('Bug #2: formatQuotaResetTime never produces Invalid Date and frontend/backend fields stay aligned', () => {
  assert.equal(mod.formatQuotaResetTime(undefined), '-')
  assert.equal(mod.formatQuotaResetTime(null), '-')
  assert.equal(mod.formatQuotaResetTime(Number.NaN), '-')
  assert.equal(mod.formatQuotaResetTime(0), '-')
  const valid = mod.formatQuotaResetTime(1_767_052_800_000)
  assert.ok(valid.length > 4 && !valid.includes('Invalid'))

  const rustSrc = fs.readFileSync(
    path.resolve(repoRoot, 'backend/crates/stravia-core/src/daily_token_quota.rs'),
    'utf8',
  )
  const tsClientSrc = fs.readFileSync(
    path.resolve(repoRoot, 'frontend/stravia-webui/src/lib/admin-client.ts'),
    'utf8',
  )
  const cardSrc = fs.readFileSync(
    path.resolve(
      repoRoot,
      'frontend/stravia-webui/src/lib/components/provider-daily-token-quota-card.svelte',
    ),
    'utf8',
  )
  assert.match(rustSrc, /pub reset_at_ms: i64/)
  assert.match(tsClientSrc, /reset_at_ms: number/)
  assert.doesNotMatch(tsClientSrc, /window_end_ms/)
  assert.match(cardSrc, /status\.reset_at_ms/)
  assert.doesNotMatch(cardSrc, /window_end_ms/)
})

test('Bug #5 & #11: provider card keyed by provider.id and model-editor draftSnapshot tracks spilloverThreshold', () => {
  const providerPage = fs.readFileSync(
    path.resolve(repoRoot, 'frontend/stravia-webui/src/routes/providers/[id]/+page.svelte'),
    'utf8',
  )
  const modelEditor = fs.readFileSync(
    path.resolve(repoRoot, 'frontend/stravia-webui/src/lib/components/model-editor.svelte'),
    'utf8',
  )
  assert.match(providerPage, /\{#key provider\.id\}[\s\S]*<ProviderDailyTokenQuotaCard/)
  assert.match(modelEditor, /spilloverThreshold:\s*parseSpilloverThreshold\(spilloverThresholdText\)/)
})
