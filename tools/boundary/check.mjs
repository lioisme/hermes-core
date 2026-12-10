#!/usr/bin/env node
// Cargo parses manifests; this gate compares the resulting graph with the reviewed edge list.
import { spawnSync } from 'node:child_process'
import { readFileSync, realpathSync, readdirSync, existsSync } from 'node:fs'
import path from 'node:path'

const root = realpathSync(process.argv[2] ?? '.')
const metadataAt = process.argv.indexOf('--metadata')
let metadata
try {
  if (metadataAt >= 0) {
    metadata = JSON.parse(readFileSync(process.argv[metadataAt + 1], 'utf8'))
  } else {
    const result = spawnSync('cargo', ['metadata', '--format-version', '1', '--no-deps', '--manifest-path', path.join(root, 'Cargo.toml')], { encoding: 'utf8' })
    if (result.status !== 0) throw new Error(result.stderr || 'cargo metadata failed')
    metadata = JSON.parse(result.stdout)
  }
  const rules = readFileSync(path.join(root, 'tools/boundary/edges.toml'), 'utf8')
  const array = name => {
    const match = rules.match(new RegExp(`^${name}\\s*=\\s*\\[([\\s\\S]*?)\\]`, 'm'))
    if (!match) throw new Error(`missing rule array: ${name}`)
    return [...match[1].replace(/#.*$/gm, '').matchAll(/"([^"\n]*)"/g)].map(m => m[1])
  }
  const edges = name => {
    const map = new Map()
    for (const row of array(name)) {
      const match = row.match(/^([a-z][a-z0-9-]*)\s*>\s*([a-z0-9-]*)$/)
      if (!match) throw new Error(`invalid ${name} rule: ${row}`)
      const [, from, to] = match
      if (!map.has(from)) map.set(from, new Set())
      if (to) map.get(from).add(to)
    }
    return map
  }
  const declared = edges('edges')
  const dev = edges('dev_edges')
  const forbidden = array('forbid_external').map(row => {
    const match = row.match(/^([a-z][a-z0-9-]*)\s*!\s*([a-z0-9_-]+)$/)
    if (!match) throw new Error(`invalid forbidden rule: ${row}`)
    return match.slice(1)
  })
  if (!metadata.workspace_members?.length || !metadata.packages?.length || !declared.size) throw new Error('empty workspace or edge list')
  const ids = new Set(metadata.workspace_members)
  const packages = metadata.packages.filter(pkg => ids.has(pkg.id))
  if (packages.length !== ids.size) throw new Error('workspace metadata omitted members')
  const failures = []
  const seen = new Set()
  for (const pkg of packages) {
    if (!pkg.name.startsWith('hermes-core-')) { failures.push(`non-core member: ${pkg.name}`); continue }
    const short = pkg.name.slice('hermes-core-'.length)
    if (seen.has(short)) failures.push(`duplicate package: ${pkg.name}`)
    seen.add(short)
    const actual = { normal: new Set(), dev: new Set() }
    if (!declared.has(short)) failures.push(`${pkg.name}: unregistered member`)
    const manifestDir = path.dirname(realpathSync(pkg.manifest_path))
    if (path.relative(root, manifestDir).startsWith('..')) failures.push(`${pkg.name}: member outside repository`)
    const sourceDir = path.join(manifestDir, 'src')
    const inspectSources = dir => {
      if (!existsSync(dir)) return
      for (const entry of readdirSync(dir, { withFileTypes: true })) {
        const file = path.join(dir, entry.name)
        if (entry.isSymbolicLink()) { failures.push(`${pkg.name}: source symlink ${file}`); continue }
        if (entry.isDirectory()) inspectSources(file)
        else if (entry.name.endsWith('.rs')) {
          const text = readFileSync(file, 'utf8')
          if (/hermes-router/i.test(text)) failures.push(`${pkg.name}: concrete host identity in ${file}`)
          if (/\b(?:FROM|JOIN|UPDATE|INTO)\s+(?:users|virtual_models|physical_models|channels|channel_credentials|provider_credentials|system_settings|call_logs)\b/i.test(text)) failures.push(`${pkg.name}: host schema in ${file}`)
          if (/\b(?:settlement_ref|payer_kind|payee_kind|sale_multiplier_ppm|purchase_multiplier_ppm)\b/.test(text)) failures.push(`${pkg.name}: host settlement contract in ${file}`)
        }
      }
    }
    inspectSources(sourceDir)
    const build = readFileSync(path.join(manifestDir, 'build.rs'), 'utf8')
    const include = build.match(/^\s*include!\("([^"\n]*edge_guard\.rs)"\);/m)?.[1]
    if (!include || realpathSync(path.resolve(manifestDir, include)) !== realpathSync(path.join(root, 'tools/boundary/edge_guard.rs'))) failures.push(`${pkg.name}: missing local build guard`)
    for (const dep of pkg.dependencies) {
      const kind = dep.kind ?? 'normal'
      if (dep.name.startsWith('hermes-router-')) failures.push(`${pkg.name}: host dependency ${dep.name}`)
      if (dep.path && path.relative(root, realpathSync(dep.path)).startsWith('..')) failures.push(`${pkg.name}: path dependency outside repository: ${dep.name}`)
      if (dep.name.startsWith('hermes-core-')) {
        const target = dep.name.slice('hermes-core-'.length)
        if (kind === 'build') failures.push(`${pkg.name}: core build dependency ${dep.name} needs an explicit policy`)
        else actual[kind].add(target)
      } else if (kind === 'normal' && forbidden.some(([from, target]) => from === short && target === dep.name)) {
        failures.push(`${pkg.name}: forbidden dependency ${dep.name}`)
      }
    }
    for (const [kind, expected] of [['normal', declared.get(short) ?? new Set()], ['dev', dev.get(short) ?? new Set()]]) {
      for (const target of actual[kind]) if (!expected.has(target)) failures.push(`${pkg.name}: unauthorized ${kind} edge to ${target}`)
      for (const target of expected) if (!actual[kind].has(target)) failures.push(`${pkg.name}: stale ${kind} edge to ${target}`)
    }
  }
  for (const short of new Set([...declared.keys(), ...dev.keys()])) if (!seen.has(short)) failures.push(`stale member rule: ${short}`)
  if (failures.length) throw new Error(failures.join('\n'))
  console.log(`PASS boundary: ${seen.size} members; normal/dev edges equal Cargo metadata; no host/path escape`)
} catch (error) {
  console.error(`FAIL boundary: ${error.message}`)
  process.exitCode = 1
}
