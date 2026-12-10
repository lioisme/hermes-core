import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { spawnSync } from 'node:child_process'

const gate = new URL('./check.mjs', import.meta.url).pathname
function fixture(t) {
  const root = mkdtempSync(path.join(tmpdir(), 'hermes-core-boundary-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  mkdirSync(path.join(root, 'tools/boundary'), { recursive: true })
  mkdirSync(path.join(root, 'core'))
  writeFileSync(path.join(root, 'tools/boundary/edge_guard.rs'), '{}')
  writeFileSync(path.join(root, 'core/build.rs'), 'include!("../tools/boundary/edge_guard.rs");')
  writeFileSync(path.join(root, 'core/Cargo.toml'), '[package]\nname = "hermes-core-base"\n')
  const rules = 'edges = ["base >"]\ndev_edges = []\nforbid_external = ["base ! axum"]\n'
  writeFileSync(path.join(root, 'tools/boundary/edges.toml'), rules)
  const meta = { workspace_members: ['base'], packages: [{ id: 'base', name: 'hermes-core-base', manifest_path: path.join(root, 'core/Cargo.toml'), dependencies: [] }] }
  const run = () => {
    const file = path.join(root, 'metadata.json')
    writeFileSync(file, JSON.stringify(meta))
    return spawnSync(process.execPath, [gate, root, '--metadata', file], { encoding: 'utf8' })
  }
  return { root, meta, run }
}

test('valid independent member passes and an empty graph fails', t => {
  const f = fixture(t)
  assert.equal(f.run().status, 0)
  f.meta.workspace_members = []
  assert.notEqual(f.run().status, 0)
})

test('Cargo real package name catches renamed forbidden dependency', t => {
  const f = fixture(t)
  f.meta.packages[0].dependencies.push({ name: 'axum', rename: 'alias', kind: null })
  assert.match(f.run().stderr, /forbidden dependency axum/)
})

test('normal and dev core edges both require explicit rules', t => {
  const f = fixture(t)
  f.meta.packages[0].dependencies.push({ name: 'hermes-core-extra', kind: 'dev' })
  assert.match(f.run().stderr, /unauthorized dev edge/)
  f.meta.packages[0].dependencies[0].kind = null
  assert.match(f.run().stderr, /unauthorized normal edge/)
})

test('declared but absent edge fails in the reverse direction', t => {
  const f = fixture(t)
  writeFileSync(path.join(f.root, 'tools/boundary/edges.toml'), 'edges = ["base > extra"]\ndev_edges = []\nforbid_external = []\n')
  assert.match(f.run().stderr, /stale normal edge/)
})

test('host and external local path dependencies fail', t => {
  const f = fixture(t)
  f.meta.packages[0].dependencies.push({ name: 'hermes-router-account', path: tmpdir(), kind: null })
  const result = f.run()
  assert.match(result.stderr, /host dependency/)
  assert.match(result.stderr, /path dependency outside/)
})

test('host SQL and settlement fields cannot hide behind a clean Cargo graph', t => {
  const f = fixture(t)
  mkdirSync(path.join(f.root, 'core/src'))
  const source = path.join(f.root, 'core/src/lib.rs')
  writeFileSync(source, 'const SQL: &str = "SELECT id FROM provider_credentials";')
  assert.match(f.run().stderr, /host schema/)
  writeFileSync(source, 'pub struct Fact { pub settlement_ref: String }')
  assert.match(f.run().stderr, /host settlement contract/)
  writeFileSync(source, '// concrete host: hermes-router')
  assert.match(f.run().stderr, /concrete host identity/)
  writeFileSync(source, 'pub struct Fact { pub input_tokens: u64 }')
  assert.equal(f.run().status, 0)
})
