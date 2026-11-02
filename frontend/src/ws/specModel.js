// Pure helpers over spec.generated.json. No React, no DOM — unit-tested with node:test.

export const LOG_CAP = 500
const SECRET_FIELDS = new Set(['token', 'api_key', 'password', 'secret'])

export function sendMessages(spec) {
  return spec.messages.filter((m) => m.direction === 'send')
}

export function receiveMessages(spec) {
  return spec.messages.filter((m) => m.direction === 'receive')
}

export function findServer(spec, key) {
  return spec.servers.find((s) => s.key === key) || spec.servers[0]
}

/** Split a ws(s) URL into origin and path for the two-tone URL field. */
export function splitUrl(url) {
  const match = /^(wss?:\/\/[^/]+)(\/.*)?$/.exec(url || '')
  if (!match) return { origin: url || '', path: '' }
  return { origin: match[1], path: match[2] || '' }
}

/**
 * Decide how a field renders. Mirrors spec §6.4:
 * enum → select (single option pre-selected), string → text, integer/number → number,
 * boolean → toggle, object/array → JSON textarea.
 */
export function controlFor(field) {
  if (field.enum && field.enum.length) return field.enum.length === 1 ? 'fixed' : 'select'
  if (field.type === 'boolean') return 'toggle'
  if (field.type === 'integer' || field.type === 'number') return 'number'
  if (field.type === 'object' || field.type === 'array') return 'json'
  return 'text'
}

/** Type tag shown next to the field name, e.g. `enum<string>`. */
export function typeTag(field) {
  if (field.enum && field.enum.length) return `enum<${field.type || 'string'}>`
  if (field.type === 'array') return `array<${field.items?.type || 'object'}>`
  return field.type || 'any'
}

/** Initial form values: single-option enums are pre-selected, everything else empty. */
export function initialValues(message) {
  const values = {}
  for (const field of message.fields) {
    if (controlFor(field) === 'fixed') values[field.name] = String(field.enum[0])
    else if (controlFor(field) === 'toggle') values[field.name] = ''
    else values[field.name] = ''
  }
  return values
}

/** Returns a map of field name → error string for missing required fields and bad formats. */
export function validate(message, values) {
  const errors = {}
  for (const field of message.fields) {
    const raw = values[field.name]
    const empty = raw === undefined || raw === null || String(raw).trim() === ''
    if (field.required && empty) {
      errors[field.name] = `${field.name} is required`
      continue
    }
    if (empty) continue
    const control = controlFor(field)
    if (control === 'number' && Number.isNaN(Number(raw))) errors[field.name] = `${field.name} must be a number`
    if (control === 'json') {
      try {
        JSON.parse(raw)
      } catch {
        errors[field.name] = `${field.name} must be valid JSON`
      }
    }
    if ((control === 'select' || control === 'fixed') && !field.enum.map(String).includes(String(raw))) {
      errors[field.name] = `${field.name} must be one of ${field.enum.join(', ')}`
    }
  }
  // Messages like `auth` need one of several optional secrets.
  if (message.key === 'auth') {
    const hasToken = String(values.token || '').trim() !== ''
    const hasKey = String(values.api_key || '').trim() !== ''
    if (!hasToken && !hasKey) errors.token = 'provide token or api_key'
    if (hasToken && hasKey) errors.api_key = 'provide only one of token or api_key'
  }
  return errors
}

/** Build the JSON payload: drops empty optional fields, casts numbers/booleans/JSON. */
export function buildPayload(message, values) {
  const payload = {}
  for (const field of message.fields) {
    const raw = values[field.name]
    if (raw === undefined || raw === null || String(raw).trim() === '') continue
    switch (controlFor(field)) {
      case 'number':
        payload[field.name] = Number(raw)
        break
      case 'toggle':
        payload[field.name] = raw === true || raw === 'true' || raw === 'on' || raw === '1'
        break
      case 'json':
        payload[field.name] = JSON.parse(raw)
        break
      default:
        payload[field.name] = String(raw).trim()
    }
  }
  return payload
}

/** Hide credentials before anything is logged or rendered. */
export function redact(value) {
  if (Array.isArray(value)) return value.map(redact)
  if (!value || typeof value !== 'object') return value
  return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, SECRET_FIELDS.has(k) ? '•••••' : redact(v)]))
}

/** One-line preview for the log row. */
export function preview(json, raw, max = 140) {
  const text = json === undefined ? raw : JSON.stringify(json)
  return text.length > max ? `${text.slice(0, max - 1)}…` : text
}

/** Short label for an incoming frame, e.g. `market_book_delta · SX-…`. */
export function frameLabel(json) {
  if (!json || typeof json !== 'object') return 'text'
  const type = json.type || json.op || 'message'
  return json.ticker ? `${type} · ${json.ticker}` : type
}

/** Append with cap; returns a new array. */
export function appendLog(log, entry, cap = LOG_CAP) {
  const next = log.length >= cap ? log.slice(log.length - cap + 1) : log.slice()
  next.push(entry)
  return next
}
