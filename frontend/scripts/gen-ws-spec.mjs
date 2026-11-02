#!/usr/bin/env node
// Generates src/ws/spec.generated.json from docs/asyncapi/sarvaex-ws.yaml.
//
//   npm run gen:ws-spec
//
// The playground and the WebSocket reference page read only the generated JSON, so the
// AsyncAPI file is the single place to add a message or a field. The output is committed
// so production builds (Vercel) do not need the parent directory.
import { readFileSync, writeFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { parse } from 'yaml'

const here = dirname(fileURLToPath(import.meta.url))
const source = resolve(here, '..', '..', 'docs', 'asyncapi', 'sarvaex-ws.yaml')
const target = resolve(here, '..', 'src', 'ws', 'spec.generated.json')

const doc = parse(readFileSync(source, 'utf8'))

function deref(node, root, seen = new Set()) {
  if (Array.isArray(node)) return node.map((item) => deref(item, root, seen))
  if (!node || typeof node !== 'object') return node
  if (typeof node.$ref === 'string') {
    if (seen.has(node.$ref)) throw new Error(`circular $ref ${node.$ref}`)
    const path = node.$ref.replace(/^#\//, '').split('/').map((part) => part.replace(/~1/g, '/').replace(/~0/g, '~'))
    const resolved = path.reduce((acc, key) => (acc == null ? undefined : acc[key]), root)
    if (resolved === undefined) throw new Error(`unresolved $ref ${node.$ref}`)
    return deref(resolved, root, new Set([...seen, node.$ref]))
  }
  return Object.fromEntries(Object.entries(node).map(([key, value]) => [key, deref(value, root, seen)]))
}

const resolved = deref(doc, doc)
const channelKey = Object.keys(resolved.channels)[0]
const channel = resolved.channels[channelKey]
const messageKeys = Object.keys(channel.messages)

// Direction comes from operations: a message referenced by a `send` operation is client→server.
const sendKeys = new Set()
const receiveKeys = new Set()
for (const [, op] of Object.entries(doc.operations || {})) {
  for (const ref of op.messages || []) {
    const key = ref.$ref.split('/').pop()
    ;(op.action === 'send' ? sendKeys : receiveKeys).add(key)
  }
}

const messages = messageKeys.map((key) => {
  const message = channel.messages[key]
  const payload = message.payload || { type: 'object', properties: {} }
  const required = new Set(payload.required || [])
  const fields = Object.entries(payload.properties || {}).map(([name, schema]) => ({
    name,
    type: schema.type || (schema.enum ? 'string' : 'any'),
    enum: schema.enum || (schema.const !== undefined ? [schema.const] : undefined),
    format: schema.format,
    description: schema.description || '',
    required: required.has(name),
    examples: schema.examples,
    items: schema.items,
  }))
  return {
    key,
    name: message.name || key,
    title: message.title || message.name || key,
    summary: message.summary || '',
    description: message.description || '',
    direction: sendKeys.has(key) ? 'send' : receiveKeys.has(key) ? 'receive' : 'unknown',
    private: Boolean(message['x-private']),
    fields,
    example: message.examples?.[0]?.payload ?? null,
  }
})

const servers = Object.entries(resolved.servers).map(([key, server]) => ({
  key,
  title: server.title || key,
  summary: server.summary || '',
  protocol: server.protocol,
  host: server.host,
  pathname: server.pathname || '/',
  url: `${server.protocol}://${server.host}${server.pathname || ''}`,
}))

const output = {
  generatedFrom: 'docs/asyncapi/sarvaex-ws.yaml',
  info: { title: resolved.info.title, version: resolved.info.version, description: resolved.info.description || '' },
  servers,
  channel: { key: channelKey, title: channel.title || channelKey, description: channel.description || '', address: channel.address || '' },
  messages,
}

writeFileSync(target, `${JSON.stringify(output, null, 2)}\n`)
console.log(`wrote ${target}: ${servers.length} servers, ${messages.filter((m) => m.direction === 'send').length} send / ${messages.filter((m) => m.direction === 'receive').length} receive messages`)
