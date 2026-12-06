// Pure helpers for the admin "Create contracts" form (no React, so they can be tested).

const MON = ['JAN', 'FEB', 'MAR', 'APR', 'MAY', 'JUN', 'JUL', 'AUG', 'SEP', 'OCT', 'NOV', 'DEC']
const MONTH_NAMES = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December']
const pad2 = (n) => String(n).padStart(2, '0')

// '2026-12-15T..Z' -> '26DEC' (monthly) or '26DEC15' (daily), from the UTC date.
export function periodCode(closeAtIso, granularity = 'monthly') {
  const d = new Date(closeAtIso)
  if (!closeAtIso || Number.isNaN(d.getTime())) return ''
  const base = `${pad2(d.getUTCFullYear() % 100)}${MON[d.getUTCMonth()]}`
  return granularity === 'daily' ? `${base}${pad2(d.getUTCDate())}` : base
}

// 'December 2026' (monthly) or '15 Dec 2026' (daily).
export function periodWords(closeAtIso, granularity = 'monthly') {
  const d = new Date(closeAtIso)
  if (!closeAtIso || Number.isNaN(d.getTime())) return ''
  return granularity === 'daily'
    ? `${d.getUTCDate()} ${MONTH_NAMES[d.getUTCMonth()].slice(0, 3)} ${d.getUTCFullYear()}`
    : `${MONTH_NAMES[d.getUTCMonth()]} ${d.getUTCFullYear()}`
}

// Appends -2, -3 ... until the ticker is free. Returns { ticker, taken } (taken = the base was already used).
export function freeEventTicker(base, existing = []) {
  const used = new Set(existing)
  if (!base || !used.has(base)) return { ticker: base, taken: false }
  let n = 2
  while (used.has(`${base}-${n}`)) n += 1
  return { ticker: `${base}-${n}`, taken: true }
}

const STOP = new Set(['A', 'AN', 'THE', 'OF', 'IN', 'ON', 'AT', 'TO', 'FOR', 'AND', 'WILL', 'BE', 'BY'])
// 'US CPI, year-on-year' -> 'USCPIYOYR'... uppercase letters/digits of the main words, at most 12 chars.
export function suggestSeriesCode(title) {
  const words = String(title || '').toUpperCase().split(/[^A-Z0-9]+/).filter((w) => w && !STOP.has(w))
  let code = ''
  for (const w of words) {
    if (code.length + w.length > 12) { if (!code) code = w.slice(0, 12); break }
    code += w
  }
  return code
}

export function tickerOk(t) {
  return /^[A-Z0-9][A-Z0-9.-]{2,63}$/.test(t)
}

// "4.25" -> { int: '425', scale: 2 }, or null when it is not a plain decimal number.
function parseDecimal(text) {
  const t = String(text ?? '').trim()
  if (!/^-?\d+(\.\d+)?$/.test(t)) return null
  const neg = t.startsWith('-')
  const [i, f = ''] = (neg ? t.slice(1) : t).split('.')
  const n = BigInt(i + f)
  return { n: neg ? -n : n, scale: f.length }
}

export function decimalsOf(text) {
  const p = parseDecimal(text)
  return p ? p.scale : null
}

// Most precise strike decides the decimals (0-4); null when nothing valid yet.
export function decimalsNeeded(strikes) {
  const ds = strikes.map(decimalsOf).filter((d) => d !== null)
  return ds.length ? Math.max(...ds) : null
}

const fmt = (n, scale) => {
  const neg = n < 0n
  const s = (neg ? -n : n).toString().padStart(scale + 1, '0')
  return `${neg && n !== 0n ? '-' : ''}${scale ? `${s.slice(0, -scale)}.${s.slice(-scale)}` : s}`
}

// From/To/Step as exact decimals (BigInt), so 1.0 + 0.3 gives exactly 1.3. Returns { values } or { error }.
export function strikeLadder(from, to, step, max = 200) {
  const a = parseDecimal(from), b = parseDecimal(to), s = parseDecimal(step)
  if (!a || !b || !s) return { error: 'From, To and Step must be plain numbers.' }
  const scale = Math.max(a.scale, b.scale, s.scale)
  const up = (p) => p.n * 10n ** BigInt(scale - p.scale)
  const A = up(a), B = up(b), S = up(s)
  if (S <= 0n) return { error: 'Step must be above zero.' }
  if (B < A) return { error: 'To must not be below From.' }
  const count = (B - A) / S + 1n
  if (count > BigInt(max)) return { error: `That makes ${count} strikes; the limit is ${max}.` }
  const values = []
  for (let v = A; v <= B; v += S) values.push(fmt(v, scale))
  return { values }
}

// Sort numerically using exact decimals.
export function sortStrikes(list) {
  const key = (t) => { const p = parseDecimal(t); return p ? p.n * 10n ** BigInt(Math.max(0, 8 - p.scale)) : null }
  return [...list].sort((x, y) => { const a = key(x), b = key(y); if (a === null || b === null) return 0; return a < b ? -1 : a > b ? 1 : 0 })
}

// Row check: returns a message, or '' when the strike is fine.
export function strikeProblem(text, { decimals, taken = [], listed = [] }) {
  const t = String(text ?? '').trim()
  if (!t) return 'Enter a value.'
  const p = parseDecimal(t)
  if (!p) return 'Not a number.'
  if (p.scale > decimals) return `More than ${decimals} decimal${decimals === 1 ? '' : 's'}.`
  const norm = (x) => { const q = parseDecimal(x); return q ? fmt(q.n, q.scale) : x }
  if (taken.filter((x) => norm(x) === norm(t)).length > 1) return 'Duplicate.'
  if (listed.some((x) => norm(x) === norm(t))) return 'Already listed, will be skipped.'
  return ''
}

// Pulls the strike out of a binary ticker: SX-USCPIYOY-26DEC-T1.5 -> '1.5'.
export function strikeFromTicker(ticker) {
  const m = /-T(-?[0-9.]+)$/.exec(String(ticker || ''))
  return m ? m[1] : ''
}

// Default question template for a ladder, e.g. 'Will US CPI YoY for December 2026 be above {strike}%?'
export function questionTemplate(title, words, comparator, inclusive, unit = '') {
  const word = comparator === 'below' ? (inclusive ? 'at or below' : 'below') : (inclusive ? 'at or above' : 'above')
  return `Will ${String(title || '').trim() || 'the result'}${words ? ` for ${words}` : ''} be ${word} {strike}${unit}?`
}

// Put {strike} back into a stored question. Returns '' when the strike is not found exactly once.
export function templateFromQuestion(question, strike) {
  const q = String(question || '')
  const s = String(strike ?? '')
  if (!q || !s) return ''
  const parts = q.split(s)
  return parts.length === 2 ? parts.join('{strike}') : ''
}

// Median gap between sorted strikes as an exact decimal string; '' when fewer than two.
export function strikeStep(strikes) {
  const ps = sortStrikes(strikes).map(parseDecimal).filter(Boolean)
  if (ps.length < 2) return ''
  const scale = Math.max(...ps.map((p) => p.scale))
  const ns = ps.map((p) => p.n * 10n ** BigInt(scale - p.scale))
  const gaps = ns.slice(1).map((v, i) => v - ns[i]).filter((g) => g > 0n).sort((a, b) => (a < b ? -1 : a > b ? 1 : 0))
  return gaps.length ? fmt(gaps[Math.floor(gaps.length / 2)], scale) : ''
}

// Add months (UTC) to an ISO time; keeps day-of-month where possible (clamped to month end).
export function rollForward(closeAtIso, granularity = 'monthly') {
  const d = new Date(closeAtIso)
  if (Number.isNaN(d.getTime())) return ''
  if (granularity === 'daily') return new Date(d.getTime() + 86400000).toISOString()
  const day = d.getUTCDate()
  const next = new Date(Date.UTC(d.getUTCFullYear(), d.getUTCMonth() + 1, 1, d.getUTCHours(), d.getUTCMinutes()))
  const last = new Date(Date.UTC(next.getUTCFullYear(), next.getUTCMonth() + 1, 0)).getUTCDate()
  next.setUTCDate(Math.min(day, last))
  return next.toISOString()
}

// Exact decimal scaling without floats: "4.25" x 100 = 425, or null when it would round.
export function scaled(text, factor) {
  const t = String(text ?? '').trim()
  if (!/^\d+(\.\d+)?$/.test(t)) return null
  const [i, f = ''] = t.split('.')
  const prod = BigInt(i + f) * BigInt(factor)
  const den = 10n ** BigInt(f.length)
  return prod % den === 0n ? Number(prod / den) : null
}


export function toUtcIso(local, tz) {
  if (!local) return ''
  const d = tz === 'utc' ? new Date(`${local}:00Z`) : new Date(local)
  return Number.isNaN(d.getTime()) ? '' : d.toISOString()
}


// Everything the form works out by itself from what the operator picked.
export function deriveListing(f, options) {
  const events = options?.events || []
  const series = options?.series || []
  const closeAt = toUtcIso(f.closeAt, f.tz)
  const existing = f.eventMode === 'existing' ? events.find((e) => e.event_ticker === f.existingEvent) : null
  const pickedSeries = f.eventMode === 'existing' ? existing?.series_ticker : f.seriesMode === 'new' ? (f.seriesTicker.trim() || suggestSeriesCode(f.seriesTitle)) : f.existingSeries
  const seriesTitle = f.seriesMode === 'new' && f.eventMode === 'new' ? f.seriesTitle.trim() : (series.find((x) => x.series_ticker === pickedSeries)?.title || '')
  const words = periodWords(closeAt, f.period)
  let eventKey = ''
  let renamed = null
  if (existing) eventKey = existing.event_ticker
  else if (f.eventEdit) eventKey = f.eventTicker.trim()
  else if (pickedSeries && closeAt) {
    const free = freeEventTicker(`${pickedSeries}-${periodCode(closeAt, f.period)}`, events.map((e) => e.event_ticker))
    eventKey = free.ticker
    if (free.taken) renamed = free.ticker
  }
  const eventTitle = f.eventMode === 'existing' ? (existing?.title || '') : f.titleEdited ? f.eventTitle : (seriesTitle && words ? `${seriesTitle} — ${words}` : f.eventTitle)
  const question = f.questionEdited ? f.question : questionTemplate(seriesTitle || eventTitle, words, f.comparator, f.inclusive, f.unit.trim())
  const typed = f.strikes.map((r) => r.k.trim()).filter(Boolean)
  const listed = (existing?.contracts || []).filter((c) => c.kind === 'BINARY' || c.kind === 1).map((c) => strikeFromTicker(c.ticker)).filter(Boolean)
  const decimals = existing?.outcome_divider ? Math.max(0, String(existing.outcome_divider).length - 1) : f.decimalsOverride !== '' ? Number(f.decimalsOverride) : (decimalsNeeded(typed) ?? 2)
  const rowProblems = f.strikes.map((r) => (r.k.trim() || f.strikes.length > 1 ? strikeProblem(r.k, { decimals, taken: typed, listed }) : ''))
  return { closeAt, existing, seriesKey: pickedSeries || '', seriesTitle, words, eventKey, renamed, eventTitle, question, typed, listed, decimals, rowProblems }
}

// Turns the form into the API body, or says what is missing.
export function buildBody(f, d) {
  const problems = []
  const need = (v, what) => { if (!String(v ?? '').trim()) problems.push(`Fill in ${what}.`) }
  const wantsBinary = f.type !== 'future'
  const wantsFuture = f.type === 'future' || f.type === 'pair'
  const closeAt = d.closeAt
  const resolveAt = toUtcIso(f.resolveAt || f.closeAt, f.tz) || closeAt
  if (!closeAt) problems.push('Pick the close time.')
  need(f.source, 'the settlement source')
  if (f.eventMode === 'existing') need(f.existingEvent, 'the event')
  else {
    if (f.seriesMode === 'new') { need(d.seriesKey, 'the series ticker'); need(f.seriesTitle, 'the series title') } else need(f.existingSeries, 'the series')
    need(d.eventKey, 'the event ticker'); need(d.eventTitle, 'the event title')
    if (d.eventKey && !tickerOk(d.eventKey)) problems.push('The event ticker may use only A–Z, 0–9, "." and "-" (3–64 characters).')
  }
  if (f.seriesMode === 'new' && f.eventMode === 'new' && d.seriesKey && !tickerOk(d.seriesKey)) problems.push('The series ticker may use only A–Z, 0–9, "." and "-" (3–64 characters).')
  const outcomeDivider = 10 ** d.decimals
  const stem = d.eventKey
  const common = {
    event_ticker: d.eventKey, series_ticker: d.seriesKey, state: f.state, close_at: closeAt, expected_resolution_at: resolveAt,
    settlement_source: f.source.trim(), max_order_size: Number(f.maxOrder), position_limit_per_user: Number(f.posLimit),
    meta: { category: f.category, subcategory: f.subcategory.trim(), region: f.region.trim(), priority: f.priority.trim(), short_title: f.shortTitle.trim(), why_now: f.whyNow.trim(), pair_id: f.type === 'pair' ? stem : '' },
  }
  const contracts = []
  if (wantsBinary) {
    need(d.question, 'the question')
    if (d.question && !d.question.includes('{strike}')) problems.push('The question needs {strike} where the number goes.')
    if (d.typed.length === 0) problems.push('Add at least one strike.')
    if (d.typed.length > 200) problems.push('At most 200 strikes in one batch.')
    if (d.rowProblems.some((m) => m && !m.startsWith('Already listed'))) problems.push('Fix the strikes marked in red.')
    for (const k of sortStrikes(d.typed)) {
      if (decimalsOf(k) === null || decimalsOf(k) > d.decimals) continue
      contracts.push({
        ...common, ticker: `SX-${stem}-T${k}`, kind: 'BINARY', question: d.question.replace(/\{strike\}/g, k).trim(),
        tick_size: 1, min_price_ticks: 1, max_price_ticks: 99, divider: 100, payout_ticks: 100,
        payoff: { type: f.comparator, strike: k, inclusive: f.inclusive },
        meta: { ...common.meta, question_template: d.question, encoding: { divider: 100, decimals: 2, suffix: '¢' } },
      })
    }
  }
  if (wantsFuture) {
    need(f.underlying, 'what the future measures (underlying)')
    const dv = Number(f.unitDivider)
    const lo = scaled(f.bandMin, dv), hi = scaled(f.bandMax, dv), usd = scaled(f.usdPerUnit, 1_000_000)
    if (lo === null || hi === null) problems.push('Enter the price band in display units, with no more decimals than the divider allows.')
    if (usd === null) problems.push('Enter the US$ value of one display unit, for example 100.')
    contracts.push({
      ...common, ticker: `SXF-${stem}`, kind: 'SCALAR', underlying: f.underlying.trim(), tick_size: 1,
      min_price_ticks: lo ?? 0, max_price_ticks: hi ?? 0, divider: dv, multiplier_micro_per_display_unit: usd ?? 0,
      meta: { ...common.meta, encoding: { divider: dv, decimals: String(dv).length - 1 } },
    })
  }
  const body = { contracts }
  if (f.seriesMode === 'new' && f.eventMode === 'new') body.series = { series_ticker: d.seriesKey, title: f.seriesTitle.trim() }
  if (f.eventMode === 'new') body.event = { event_ticker: d.eventKey, series_ticker: d.seriesKey, title: d.eventTitle.trim(), expected_resolution_at: resolveAt, outcome_divider: outcomeDivider }
  return { body, problems }
}


const trimNum = (n, decimals) => String(Number(n.toFixed(Math.min(Math.max(decimals, 0), 8))))
const localInput = (iso) => (iso ? new Date(iso).toISOString().slice(0, 16) : '')

// Turns GET /admin/v1/series/{ticker}/last-event into form changes: the whole form is pre-filled,
// the close time is rolled forward one period, and the future's band is suggested from the strikes.
export function fromLastEvent(last, period = 'monthly') {
  const bin = last?.binary
  const sc = last?.scalar
  const any = bin || sc
  if (!any) return null
  const meta = any.meta || {}
  const patch = {
    type: bin && sc ? 'pair' : sc ? 'future' : 'binary',
    tz: 'utc',
    closeAt: localInput(rollForward(any.close_at, period)),
    resolveAt: '',
    source: any.settlement_source || '',
    category: meta.category || 'Economics',
    subcategory: meta.subcategory || '',
    region: meta.region || 'Global',
    priority: meta.priority || 'P2',
    shortTitle: meta.short_title || '',
    maxOrder: String(any.max_order_size ?? 100000),
    posLimit: String(any.position_limit_per_user ?? 250000),
    titleEdited: false,
    eventEdit: false,
    eventTicker: '',
  }
  const decimals = last.event?.outcome_divider ? Math.max(0, String(last.event.outcome_divider).length - 1) : 2
  patch.decimalsOverride = String(decimals)
  const strikes = last.strikes || []
  if (bin) {
    patch.comparator = bin.comparator === 'below' ? 'below' : 'above'
    patch.inclusive = Boolean(bin.inclusive)
    const template = bin.meta?.question_template?.includes('{strike}') ? bin.meta.question_template : templateFromQuestion(bin.question, bin.strike)
    patch.question = template
    patch.questionEdited = Boolean(template)
    patch.unit = ''
    let id = 1
    patch.strikes = strikes.length ? strikes.map((k) => ({ id: id++, k })) : [{ id: 1, k: '' }]
    const step = strikeStep(strikes)
    patch.genFrom = strikes[0] || ''
    patch.genTo = strikes[strikes.length - 1] || ''
    patch.genStep = step
  }
  if (sc) {
    patch.underlying = sc.underlying || ''
    const dv = Number(sc.divider) || 100
    patch.unitDivider = String(dv)
    patch.usdPerUnit = String((Number(sc.multiplier_micro_per_display_unit) || 0) / 1_000_000)
    const step = strikeStep(strikes)
    if (strikes.length && step) {
      const lo = Number(strikes[0]) - Number(step), hi = Number(strikes[strikes.length - 1]) + Number(step)
      patch.bandMin = trimNum(Math.max(lo, 1 / dv), String(dv).length - 1)
      patch.bandMax = trimNum(hi, String(dv).length - 1)
    } else {
      patch.bandMin = trimNum((Number(sc.min_price_ticks) || 0) / dv, String(dv).length - 1)
      patch.bandMax = trimNum((Number(sc.max_price_ticks) || 0) / dv, String(dv).length - 1)
    }
  }
  return patch
}
