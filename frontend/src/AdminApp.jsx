import { useCallback, useEffect, useRef, useState } from 'react'
import './AdminApp.css'
import Comms from './AdminComms.jsx'
import { buildBody, deriveListing, fromLastEvent, scaled, sortStrikes, strikeLadder, suggestSeriesCode } from './listing.js'

// Operator console at /admin. Talks to admin-svc (/admin/v1/*), never to the trader API.
const env = import.meta.env
const ADMIN_API =
  env.VITE_ADMIN_API_BASE_URL || (/^https?:/.test(env.VITE_API_BASE_URL || '') ? env.VITE_API_BASE_URL : 'http://127.0.0.1:18070')
const TOKEN_KEY = 'sarvex_admin_token'
const REFRESH_MS = 10_000

const storage = {
  get: () => { try { return sessionStorage.getItem(TOKEN_KEY) } catch { return null } },
  set: (v) => { try { sessionStorage.setItem(TOKEN_KEY, v) } catch { /* private mode */ } },
  clear: () => { try { sessionStorage.removeItem(TOKEN_KEY) } catch { /* private mode */ } },
}

class ApiFailure extends Error {
  constructor(status, message) { super(message); this.status = status }
}

async function api(path, { method = 'GET', token, body } = {}) {
  let res
  try {
    res = await fetch(`${ADMIN_API}${path}`, {
      method,
      headers: { 'Content-Type': 'application/json', ...(token ? { Authorization: `Bearer ${token}` } : {}) },
      body: body ? JSON.stringify(body) : undefined,
    })
  } catch {
    throw new ApiFailure(0, 'Cannot reach the admin service')
  }
  const data = await res.json().catch(() => ({}))
  if (!res.ok) throw new ApiFailure(res.status, data?.error?.message || `Request failed (${res.status})`)
  return data
}

const usdc = (micro) =>
  (Number(micro || 0) / 1e6).toLocaleString('en-US', { style: 'currency', currency: 'USD', maximumFractionDigits: 2 })
const num = (n) => Number(n || 0).toLocaleString('en-US')

function Brand() {
  return (
    <div className="adm-brand">
      <img src="/logo.png" alt="SarvaEX" />
      <h1>SarvaEX</h1>
      <span className="adm-tag">Admin</span>
    </div>
  )
}

function Login({ onSignedIn }) {
  const [username, setUsername] = useState('')
  const [password, setPassword] = useState('')
  const [mfaToken, setMfaToken] = useState('')
  const [code, setCode] = useState('')
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)

  const finish = (data) => {
    storage.set(data.token)
    onSignedIn(data.token, data.operator)
  }

  const submit = async (e) => {
    e.preventDefault()
    setBusy(true)
    setError('')
    try {
      if (mfaToken) {
        finish(await api('/admin/v1/auth/login/mfa', { method: 'POST', body: { mfa_token: mfaToken, code } }))
      } else {
        const data = await api('/admin/v1/auth/login', { method: 'POST', body: { username, password } })
        if (data.mfa_required) {
          setMfaToken(data.mfa_token)
          setPassword('')
        } else {
          finish(data)
        }
      }
    } catch (err) {
      setError(err.message)
      setCode('')
      if (!mfaToken) setPassword('')
      // The code step's token lasts five minutes; when it has expired, start again from the password.
      if (mfaToken && err.status === 401 && /expired/i.test(err.message)) setMfaToken('')
    } finally {
      setBusy(false)
    }
  }

  return (
    <main className="adm adm-center">
      <form className="adm-card adm-login" onSubmit={submit}>
        <Brand />
        {mfaToken ? (
          <>
            <p className="adm-muted">Enter the 6-digit code from your authenticator app, or one of your recovery codes.</p>
            <label>Code
              <input value={code} onChange={(e) => setCode(e.target.value)} autoComplete="one-time-code" inputMode="text" autoFocus required />
            </label>
          </>
        ) : (
          <>
            <p className="adm-muted">Operators only.</p>
            <label>Username
              <input value={username} onChange={(e) => setUsername(e.target.value)} autoComplete="username" autoFocus required />
            </label>
            <label>Password
              <input type="password" value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="current-password" required />
            </label>
          </>
        )}
        {error && <p className="adm-error" role="alert">{error}</p>}
        <button type="submit" disabled={busy}>{busy ? 'Signing in…' : mfaToken ? 'Verify' : 'Sign in'}</button>
        {mfaToken && <button type="button" className="adm-ghost" onClick={() => { setMfaToken(''); setCode(''); setError('') }}>Back</button>}
      </form>
    </main>
  )
}

function PasswordDialog({ token, onClose }) {
  const [current, setCurrent] = useState('')
  const [next, setNext] = useState('')
  const [again, setAgain] = useState('')
  const [error, setError] = useState('')
  const [done, setDone] = useState(false)

  const submit = async (e) => {
    e.preventDefault()
    setError('')
    if (next !== again) return setError('The new passwords do not match')
    try {
      await api('/admin/v1/auth/password', { method: 'POST', token, body: { current_password: current, new_password: next } })
      setDone(true)
    } catch (err) {
      setError(err.message)
    }
  }

  return (
    <div className="adm-overlay" onClick={onClose}>
      <form className="adm-card adm-dialog" onClick={(e) => e.stopPropagation()} onSubmit={submit}>
        <h2>Change password</h2>
        {done ? (
          <>
            <p>Password changed.</p>
            <button type="button" onClick={onClose}>Close</button>
          </>
        ) : (
          <>
            <label>Current password
              <input type="password" value={current} onChange={(e) => setCurrent(e.target.value)} autoComplete="current-password" required />
            </label>
            <label>New password (12+ characters)
              <input type="password" value={next} onChange={(e) => setNext(e.target.value)} autoComplete="new-password" required minLength={12} />
            </label>
            <label>New password again
              <input type="password" value={again} onChange={(e) => setAgain(e.target.value)} autoComplete="new-password" required minLength={12} />
            </label>
            {error && <p className="adm-error" role="alert">{error}</p>}
            <div className="adm-row">
              <button type="submit">Change password</button>
              <button type="button" className="adm-ghost" onClick={onClose}>Cancel</button>
            </div>
          </>
        )}
      </form>
    </div>
  )
}

function TwoFactorDialog({ token, enabled, onChanged, onClose }) {
  const [password, setPassword] = useState('')
  const [code, setCode] = useState('')
  const [setup, setSetup] = useState(null) // { secret, otpauth_uri } while enrolling
  const [recovery, setRecovery] = useState(null) // shown once after enabling
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)

  const run = async (fn) => {
    setBusy(true)
    setError('')
    try { await fn() } catch (err) { setError(err.message) } finally { setBusy(false) }
  }

  const start = (e) => {
    e.preventDefault()
    run(async () => {
      setSetup(await api('/admin/v1/auth/totp/setup', { method: 'POST', token, body: { password } }))
      setPassword('')
    })
  }
  const confirm = (e) => {
    e.preventDefault()
    run(async () => {
      const data = await api('/admin/v1/auth/totp/enable', { method: 'POST', token, body: { code } })
      setRecovery(data.recovery_codes)
      setSetup(null)
      setCode('')
      onChanged(true)
    })
  }
  const turnOff = (e) => {
    e.preventDefault()
    run(async () => {
      await api('/admin/v1/auth/totp/disable', { method: 'POST', token, body: { password, code } })
      onChanged(false)
      onClose()
    })
  }

  let body
  if (recovery) {
    body = (
      <>
        <p>Two-factor sign-in is on. Save these recovery codes somewhere safe. Each works once if you lose your phone. They are not shown again.</p>
        <pre className="adm-codes">{recovery.join('\n')}</pre>
        <button type="button" onClick={onClose}>I have saved them</button>
      </>
    )
  } else if (setup) {
    body = (
      <form className="adm-form" onSubmit={confirm}>
        <p>Add this key to an authenticator app (Google Authenticator, 1Password, Authy): choose "enter a setup key", type the key below, time-based.</p>
        <code className="adm-key">{setup.secret.match(/.{1,4}/g).join(' ')}</code>
        <label>Code from the app
          <input value={code} onChange={(e) => setCode(e.target.value)} inputMode="numeric" autoComplete="one-time-code" autoFocus required />
        </label>
        {error && <p className="adm-error" role="alert">{error}</p>}
        <div className="adm-row">
          <button type="submit" disabled={busy}>Turn on</button>
          <button type="button" className="adm-ghost" onClick={onClose}>Cancel</button>
        </div>
      </form>
    )
  } else if (enabled) {
    body = (
      <form className="adm-form" onSubmit={turnOff}>
        <p>Two-factor sign-in is on. To turn it off, enter your password and a current code (or a recovery code).</p>
        <label>Password
          <input type="password" value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="current-password" required />
        </label>
        <label>Code
          <input value={code} onChange={(e) => setCode(e.target.value)} autoComplete="one-time-code" required />
        </label>
        {error && <p className="adm-error" role="alert">{error}</p>}
        <div className="adm-row">
          <button type="submit" disabled={busy}>Turn off</button>
          <button type="button" className="adm-ghost" onClick={onClose}>Cancel</button>
        </div>
      </form>
    )
  } else {
    body = (
      <form className="adm-form" onSubmit={start}>
        <p>Two-factor sign-in asks for a code from your phone after the password. Enter your password to begin.</p>
        <label>Password
          <input type="password" value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="current-password" autoFocus required />
        </label>
        {error && <p className="adm-error" role="alert">{error}</p>}
        <div className="adm-row">
          <button type="submit" disabled={busy}>Continue</button>
          <button type="button" className="adm-ghost" onClick={onClose}>Cancel</button>
        </div>
      </form>
    )
  }

  return (
    <div className="adm-overlay" onClick={recovery ? undefined : onClose}>
      <div className="adm-card adm-dialog" onClick={(e) => e.stopPropagation()}>
        <h2>Two-factor sign-in</h2>
        {body}
      </div>
    </div>
  )
}

function Tile({ label, value, sub }) {
  return (
    <div className="adm-card adm-tile">
      <div className="adm-muted">{label}</div>
      <div className="adm-big">{value}</div>
      {sub && <div className="adm-muted adm-small">{sub}</div>}
    </div>
  )
}

const ago = (iso) => {
  if (!iso) return '—'
  const s = Math.max(0, Math.floor((Date.now() - new Date(iso).getTime()) / 1000))
  if (s < 60) return `${s}s ago`
  if (s < 3600) return `${Math.floor(s / 60)}m ago`
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`
  return `${Math.floor(s / 86400)}d ago`
}
const ORDER_SIDE = { 1: 'YES', 2: 'NO' }

function Health({ token, onSignOut }) {
  const [data, setData] = useState(null)
  const [error, setError] = useState('')
  const load = useCallback(async () => {
    try { setData(await api('/admin/v1/system/health', { token })); setError('') }
    catch (err) { if (err.status === 401) return onSignOut(); setError(err.message) }
  }, [token, onSignOut])
  useEffect(() => {
    const first = setTimeout(load, 0)
    const timer = setInterval(load, REFRESH_MS)
    return () => { clearTimeout(first); clearInterval(timer) }
  }, [load])
  return (
    <>
      <h1 className="adm-h1">System health</h1>
      {error && <p className="adm-error" role="alert">{error}</p>}
      {!data && !error && <p className="adm-muted">Checking…</p>}
      {data && (
        <>
          <section className="adm-grid adm-grid-sm">
            {data.services.map((s) => (
              <div key={s.name} className={`adm-card adm-svc ${s.ok ? 'ok' : 'down'}`}>
                <strong>{s.name}</strong>
                <div className="adm-muted adm-small">{s.ok ? `up, ${s.latency_ms} ms` : `DOWN (${s.detail})`}</div>
              </div>
            ))}
          </section>
          <section className="adm-card">
            <h2>Queues</h2>
            <table className="adm-table">
              <thead><tr><th>Queue</th><th>Waiting</th><th>Failed</th><th>Oldest waiting</th></tr></thead>
              <tbody>
                {data.backlogs.map((b) => (
                  <tr key={b.name}>
                    <td>{b.name}</td>
                    {b.error ? <td colSpan="3" className="adm-muted">unavailable</td> : (
                      <>
                        <td>{b.estimated ? '~' : ''}{num(b.pending)}{b.size_bytes ? ` (${(b.size_bytes / 1e9).toFixed(1)} GB)` : ''}</td>
                        <td className={b.failed > 0 ? 'adm-bad' : ''}>{num(b.failed)}</td>
                        <td>{b.oldest_pending_age_s == null ? '—' : `${Math.round(b.oldest_pending_age_s)}s`}</td>
                      </>
                    )}
                  </tr>
                ))}
              </tbody>
            </table>
          </section>
          <section className="adm-card">
            <h2>Position consumers (behind the newest fill)</h2>
            <table className="adm-table">
              <tbody>
                {data.position_lag.map((c) => (
                  <tr key={c.consumer}><td>{c.consumer}</td><td className={c.lag > 100 ? 'adm-bad' : ''}>{num(c.lag)} fills behind</td></tr>
                ))}
                {data.position_lag.length === 0 && <tr><td className="adm-muted">none</td></tr>}
              </tbody>
            </table>
            {data.idempotency && <p className="adm-muted adm-small">Idempotency records: {num(data.idempotency.total)} stored, {num(data.idempotency.expired)} past expiry.</p>}
          </section>
          <p className="adm-muted adm-small adm-updated">Checked {new Date(data.checked_at).toLocaleTimeString()}; refreshes every {REFRESH_MS / 1000}s.</p>
        </>
      )}
    </>
  )
}

function UserProfile({ token, userId, onBack, onSignOut }) {
  const [d, setD] = useState(null)
  const [error, setError] = useState('')
  const [tab, setTab] = useState('positions')
  useEffect(() => {
    let live = true
    api(`/admin/v1/users/${encodeURIComponent(userId)}`, { token })
      .then((r) => live && setD(r))
      .catch((err) => { if (err.status === 401) onSignOut(); else if (live) setError(err.message) })
    return () => { live = false }
  }, [token, userId, onSignOut])
  if (error) return <><button className="adm-ghost" onClick={onBack}>← Users</button><p className="adm-error">{error}</p></>
  if (!d) return <p className="adm-muted">Loading…</p>
  const a = d.account
  const tabs = ['positions', 'orders', 'fills', 'api keys', 'usage', 'logins']
  return (
    <>
      <button className="adm-ghost" onClick={onBack}>← Users</button>
      <h1 className="adm-h1">{d.user_id} {a && <span className={`adm-pill ${a.status === 'ACTIVE' ? 'ok' : 'down'}`}>{a.status}</span>}</h1>
      <p className="adm-muted">{a ? `${a.email} · joined ${new Date(a.created_at).toLocaleDateString()}` : 'Ledger-only account (bot or demo id), no sign-in record'}</p>
      <section className="adm-grid adm-grid-sm">
        <Tile label="Cash" value={usdc(d.balance?.cash_micro_usdc)} sub={`${usdc(d.balance?.held_micro_usdc)} held`} />
        <Tile label="Lifetime volume" value={usdc(d.totals.volume_micro_usdc)} sub={`${num(d.totals.fills)} fills, ${num(d.totals.fills_30d)} in 30d`} />
        <Tile label="Fees paid" value={usdc(d.totals.fees_micro_usdc)} />
        {a && <Tile label="Last login" value={ago(a.last_login_at)} sub={`${a.last_ip || 'no IP'}${a.last_country ? ` · ${a.last_country}` : ''}`} />}
        {a && <Tile label="Signed up from" value={a.signup_ip || '—'} sub={a.signup_country || undefined} />}
      </section>
      <div className="adm-tabs">
        {tabs.map((t) => <button key={t} className={t === tab ? 'on' : ''} onClick={() => setTab(t)}>{t}</button>)}
      </div>
      <section className="adm-card adm-scroll">
        {tab === 'positions' && (
          <table className="adm-table"><thead><tr><th>Contract</th><th>Net qty</th><th>Updated</th></tr></thead><tbody>
            {d.positions.map((p) => <tr key={p.ticker}><td>{p.ticker}</td><td>{num(p.net_qty)}</td><td>{ago(p.updated_at)}</td></tr>)}
            {d.positions.length === 0 && <tr><td colSpan="3" className="adm-muted">No open positions.</td></tr>}
          </tbody></table>
        )}
        {tab === 'orders' && (
          <table className="adm-table"><thead><tr><th>When</th><th>Contract</th><th>Side</th><th>Price</th><th>Filled</th><th>Status</th></tr></thead><tbody>
            {d.orders.map((o) => <tr key={o.order_id}><td>{ago(o.created_at)}</td><td>{o.ticker}</td><td>{ORDER_SIDE[o.side] || o.side}</td><td>{o.price_ticks}</td><td>{num(o.filled_count)}/{num(o.count)}</td><td>{o.status}{o.reject_code ? ` (${o.reject_code})` : ''}</td></tr>)}
            {d.orders.length === 0 && <tr><td colSpan="6" className="adm-muted">No orders.</td></tr>}
          </tbody></table>
        )}
        {tab === 'fills' && (
          <table className="adm-table"><thead><tr><th>When</th><th>Contract</th><th>Price</th><th>Qty</th><th>Role</th><th>Fee</th></tr></thead><tbody>
            {d.fills.map((f) => <tr key={f.fill_id}><td>{ago(f.created_at)}</td><td>{f.ticker}</td><td>{f.price_ticks}</td><td>{num(f.count)}</td><td>{f.was_maker ? 'maker' : 'taker'}</td><td>{usdc(f.fee_micro_usdc)}</td></tr>)}
            {d.fills.length === 0 && <tr><td colSpan="6" className="adm-muted">No fills.</td></tr>}
          </tbody></table>
        )}
        {tab === 'api keys' && (
          <table className="adm-table"><thead><tr><th>Prefix</th><th>Name</th><th>Scopes</th><th>Last used</th><th>State</th></tr></thead><tbody>
            {d.api_keys.map((k) => <tr key={k.key_prefix}><td>{k.key_prefix}</td><td>{k.name}</td><td>{k.scopes.join(', ')}</td><td>{ago(k.last_used_at)}</td><td>{k.revoked_at ? 'revoked' : 'active'}</td></tr>)}
            {d.api_keys.length === 0 && <tr><td colSpan="5" className="adm-muted">No API keys.</td></tr>}
          </tbody></table>
        )}
        {tab === 'usage' && (
          <>
            <table className="adm-table"><thead><tr><th>Day</th><th>Method</th><th>Requests</th></tr></thead><tbody>
              {d.usage.map((u) => <tr key={u.day + u.auth_method}><td>{u.day}</td><td>{u.auth_method}</td><td>{num(u.requests)}</td></tr>)}
              {d.usage.length === 0 && <tr><td colSpan="3" className="adm-muted">No requests recorded in the last 14 days.</td></tr>}
            </tbody></table>
            {d.errors.length > 0 && <p className="adm-muted adm-small">Errors (14d): {d.errors.map((e) => `${e.code} ×${num(e.count)}`).join(', ')}</p>}
          </>
        )}
        {tab === 'logins' && (
          <table className="adm-table"><thead><tr><th>When</th><th>Event</th><th>IP</th><th>Browser</th></tr></thead><tbody>
            {d.events.map((e, i) => <tr key={i}><td>{ago(e.created_at)}</td><td>{e.event_type}</td><td>{e.ip || '—'}</td><td className="adm-small">{(e.user_agent || '').slice(0, 60)}</td></tr>)}
            {d.events.length === 0 && <tr><td colSpan="4" className="adm-muted">No events.</td></tr>}
          </tbody></table>
        )}
      </section>
    </>
  )
}

function Users({ token, onSignOut }) {
  const [rows, setRows] = useState(null)
  const [total, setTotal] = useState(0)
  const [error, setError] = useState('')
  const [q, setQ] = useState('')
  const [kind, setKind] = useState('registered')
  const [sort, setSort] = useState('created_at')
  const [offset, setOffset] = useState(0)
  const [selected, setSelected] = useState(null)
  const LIMIT = 50
  useEffect(() => {
    if (selected) return undefined
    let live = true
    const t = setTimeout(() => {
      const qs = new URLSearchParams({ type: kind, sort, limit: LIMIT, offset })
      if (q.trim()) qs.set('q', q.trim())
      api(`/admin/v1/users?${qs}`, { token })
        .then((r) => { if (live) { setRows(r.items); setTotal(r.total); setError('') } })
        .catch((err) => { if (err.status === 401) onSignOut(); else if (live) setError(err.message) })
    }, 250)
    return () => { live = false; clearTimeout(t) }
  }, [token, q, kind, sort, offset, selected, onSignOut])
  if (selected) return <UserProfile token={token} userId={selected} onBack={() => setSelected(null)} onSignOut={onSignOut} />
  return (
    <>
      <h1 className="adm-h1">Users</h1>
      <div className="adm-filters">
        <input placeholder="Search user id or email" value={q} onChange={(e) => { setQ(e.target.value); setOffset(0) }} />
        <select value={kind} onChange={(e) => { setKind(e.target.value); setOffset(0) }}>
          <option value="registered">Registered users</option>
          <option value="bots">Bots</option>
          <option value="all">Everything</option>
        </select>
        <select value={sort} onChange={(e) => { setSort(e.target.value); setOffset(0) }}>
          <option value="created_at">Newest first</option>
          <option value="cash">Most cash</option>
          <option value="last_active">Recently active</option>
          <option value="user_id">User id</option>
        </select>
      </div>
      {error && <p className="adm-error" role="alert">{error}</p>}
      <section className="adm-card adm-scroll">
        <table className="adm-table adm-click">
          <thead><tr><th>User</th><th>Status</th><th>Cash</th><th>Open orders</th><th>Positions</th><th>Keys</th><th>Last active</th><th>Joined</th></tr></thead>
          <tbody>
            {(rows || []).map((u) => (
              <tr key={u.user_id} onClick={() => setSelected(u.user_id)}>
                <td><strong>{u.user_id}</strong><div className="adm-muted adm-small">{u.email || 'ledger-only'}</div></td>
                <td>{u.status || '—'}</td>
                <td>{usdc(u.cash_micro_usdc)}</td>
                <td>{num(u.open_orders)}</td>
                <td>{num(u.positions_open)}</td>
                <td>{num(u.api_keys_active)}</td>
                <td>{ago(u.last_active_at)}</td>
                <td>{u.created_at ? new Date(u.created_at).toLocaleDateString() : '—'}</td>
              </tr>
            ))}
            {rows && rows.length === 0 && <tr><td colSpan="8" className="adm-muted">No users match.</td></tr>}
          </tbody>
        </table>
      </section>
      <div className="adm-pager">
        <button className="adm-ghost" disabled={offset === 0} onClick={() => setOffset(Math.max(0, offset - LIMIT))}>Previous</button>
        <span className="adm-muted adm-small">{total ? `${offset + 1}–${Math.min(offset + LIMIT, total)} of ${num(total)}` : '0'}</span>
        <button className="adm-ghost" disabled={offset + LIMIT >= total} onClick={() => setOffset(offset + LIMIT)}>Next</button>
      </div>
    </>
  )
}

function ContractDetail({ token, ticker, onBack, onSignOut }) {
  const [d, setD] = useState(null)
  const [error, setError] = useState('')
  const [tab, setTab] = useState('overview')
  useEffect(() => {
    let live = true
    api(`/admin/v1/contracts/${encodeURIComponent(ticker)}`, { token })
      .then((r) => live && setD(r))
      .catch((err) => { if (err.status === 401) onSignOut(); else if (live) setError(err.message) })
    return () => { live = false }
  }, [token, ticker, onSignOut])
  if (error) return <><button className="adm-ghost" onClick={onBack}>← Contracts</button><p className="adm-error">{error}</p></>
  if (!d) return <p className="adm-muted">Loading…</p>
  const c = d.contract
  const levels = (x) => (Array.isArray(x) ? x : [])
  const lvl = (l) => (Array.isArray(l) ? `${l[0]} × ${num(l[1])}` : `${l.price_ticks ?? l.price} × ${num(l.total_qty)}`)
  return (
    <>
      <button className="adm-ghost" onClick={onBack}>← Contracts</button>
      <h1 className="adm-h1">{c.ticker} <span className="adm-pill">{c.state}</span></h1>
      <p className="adm-muted">{c.question || c.underlying || ''}</p>
      <section className="adm-grid adm-grid-sm">
        <Tile label="Kind" value={c.kind} sub={`event ${c.event_ticker}`} />
        <Tile label="Closes" value={c.close_at ? new Date(c.close_at).toLocaleString() : '—'} sub={c.close_at ? ago(c.close_at) : undefined} />
        <Tile label="Last trade" value={d.trades[0] ? d.trades[0].price_ticks : '—'} sub={d.trades[0] ? ago(d.trades[0].created_at) : 'no trades'} />
        <Tile label="Best bid / ask" value={d.book ? `${d.book.best_bid ?? '—'} / ${d.book.best_ask ?? '—'}` : '—'} sub={d.book ? `snapshot ${ago(d.book.taken_at)}` : undefined} />
        {d.settlement && <Tile label="Settlement" value={d.settlement.status} sub={`${usdc(d.settlement.total_payout_micro_usdc)} to ${num(d.settlement.positions_settled)} positions`} />}
        {d.resolution && <Tile label="Resolution" value={d.resolution.status} sub={`${d.resolution.numeric_value ?? d.resolution.categorical_value ?? 'no value yet'}, attestors ${d.resolution.attestors}`} />}
      </section>
      <div className="adm-tabs">
        {['overview', 'book', 'trades', 'holders', 'chart', 'history'].map((t) => <button key={t} className={t === tab ? 'on' : ''} onClick={() => setTab(t)}>{t}</button>)}
      </div>
      <section className="adm-card adm-scroll">
        {tab === 'overview' && <pre className="adm-json">{JSON.stringify(c, null, 2)}</pre>}
        {tab === 'book' && (d.book ? (
          <table className="adm-table"><thead><tr><th>Bids (price × qty)</th><th>Asks (price × qty)</th></tr></thead><tbody>
            {Array.from({ length: Math.max(levels(d.book.bids).length, levels(d.book.asks).length) }, (_, i) => (
              <tr key={i}><td>{levels(d.book.bids)[i] ? lvl(levels(d.book.bids)[i]) : ''}</td><td>{levels(d.book.asks)[i] ? lvl(levels(d.book.asks)[i]) : ''}</td></tr>
            ))}
          </tbody></table>
        ) : <p className="adm-muted">No snapshot yet.</p>)}
        {tab === 'trades' && (
          <table className="adm-table"><thead><tr><th>When</th><th>Price</th><th>Qty</th><th>Maker</th><th>Taker</th></tr></thead><tbody>
            {d.trades.map((t, i) => <tr key={i}><td>{ago(t.created_at)}</td><td>{t.price_ticks}</td><td>{num(t.count)}</td><td>{t.maker_user_id}</td><td>{t.taker_user_id}</td></tr>)}
            {d.trades.length === 0 && <tr><td colSpan="5" className="adm-muted">No trades.</td></tr>}
          </tbody></table>
        )}
        {tab === 'holders' && (
          <table className="adm-table"><thead><tr><th>User</th><th>Net quantity</th></tr></thead><tbody>
            {d.holders.map((h) => <tr key={h.user_id}><td>{h.user_id}</td><td>{num(h.net_qty)}</td></tr>)}
            {d.holders.length === 0 && <tr><td colSpan="2" className="adm-muted">No open positions.</td></tr>}
          </tbody></table>
        )}
        {tab === 'chart' && (
          <table className="adm-table"><thead><tr><th>Hour</th><th>Open</th><th>High</th><th>Low</th><th>Close</th><th>Volume</th></tr></thead><tbody>
            {d.candles.map((k) => <tr key={k.hour}><td>{new Date(k.hour).toLocaleString()}</td><td>{k.open}</td><td>{k.high}</td><td>{k.low}</td><td>{k.close}</td><td>{num(k.volume)}</td></tr>)}
            {d.candles.length === 0 && <tr><td colSpan="6" className="adm-muted">No trades in the last 48 hours.</td></tr>}
          </tbody></table>
        )}
        {tab === 'history' && (
          <table className="adm-table"><thead><tr><th>When</th><th>Change</th><th>By</th><th>Reason</th></tr></thead><tbody>
            {d.history.map((h, i) => <tr key={i}><td>{ago(h.changed_at)}</td><td>{h.old_state || '—'} → {h.new_state}</td><td>{h.changed_by || '—'}</td><td>{h.reason || ''}</td></tr>)}
            {d.history.length === 0 && <tr><td colSpan="4" className="adm-muted">No state changes recorded.</td></tr>}
          </tbody></table>
        )}
      </section>
    </>
  )
}

function Contracts({ token, onSignOut }) {
  const [rows, setRows] = useState(null)
  const [total, setTotal] = useState(0)
  const [error, setError] = useState('')
  const [q, setQ] = useState('')
  const [stateF, setStateF] = useState('OPEN')
  const [kind, setKind] = useState('')
  const [chip, setChip] = useState('')
  const [sort, setSort] = useState('close_at')
  const [offset, setOffset] = useState(0)
  const [selected, setSelected] = useState(null)
  const LIMIT = 50
  useEffect(() => {
    if (selected) return undefined
    let live = true
    const t = setTimeout(() => {
      const qs = new URLSearchParams({ sort, limit: LIMIT, offset })
      if (stateF) qs.set('state', stateF)
      if (kind) qs.set('kind', kind)
      if (q.trim()) qs.set('q', q.trim())
      if (chip === 'past') qs.set('open_past_close', 'true')
      if (chip === 'soon') qs.set('closing_within_hours', '24')
      api(`/admin/v1/contracts?${qs}`, { token })
        .then((r) => { if (live) { setRows(r.items); setTotal(r.total); setError('') } })
        .catch((err) => { if (err.status === 401) onSignOut(); else if (live) setError(err.message) })
    }, 250)
    return () => { live = false; clearTimeout(t) }
  }, [token, q, stateF, kind, chip, sort, offset, selected, onSignOut])
  if (selected) return <ContractDetail token={token} ticker={selected} onBack={() => setSelected(null)} onSignOut={onSignOut} />
  const reset = (fn) => (e) => { fn(e.target.value); setOffset(0) }
  return (
    <>
      <h1 className="adm-h1">Contracts</h1>
      <div className="adm-filters">
        <input placeholder="Search ticker, question or event" value={q} onChange={reset(setQ)} />
        <select value={stateF} onChange={reset(setStateF)}>
          <option value="">Any state</option>
          {['DRAFT', 'LISTED', 'OPEN', 'HALTED', 'CLOSED', 'RESOLVING', 'SETTLED', 'CANCELLED'].map((x) => <option key={x}>{x}</option>)}
        </select>
        <select value={kind} onChange={reset(setKind)}>
          <option value="">Binary and futures</option>
          <option value="BINARY">Binary</option>
          <option value="FUTURES">Futures</option>
        </select>
        <select value={sort} onChange={reset(setSort)}>
          <option value="close_at">Closing soonest</option>
          <option value="volume_24h">Most volume (24h)</option>
          <option value="created_at">Newest</option>
          <option value="ticker">Ticker</option>
        </select>
        <select value={chip} onChange={reset(setChip)}>
          <option value="">No quick filter</option>
          <option value="past">Open past close time</option>
          <option value="soon">Closing in 24 hours</option>
        </select>
      </div>
      {error && <p className="adm-error" role="alert">{error}</p>}
      <section className="adm-card adm-scroll">
        <table className="adm-table adm-click">
          <thead><tr><th>Contract</th><th>State</th><th>Closes</th><th>Last</th><th>Bid / Ask</th><th>Fills 24h</th><th>Resting</th><th>Last trade</th></tr></thead>
          <tbody>
            {(rows || []).map((c) => (
              <tr key={c.ticker} onClick={() => setSelected(c.ticker)}>
                <td><strong>{c.ticker}</strong><div className="adm-muted adm-small">{(c.question || '').slice(0, 70)}</div></td>
                <td>{c.state}</td>
                <td>{c.close_at ? new Date(c.close_at).toLocaleString() : '—'}</td>
                <td>{c.last_price_ticks ?? '—'}</td>
                <td>{c.best_bid ?? '—'} / {c.best_ask ?? '—'}</td>
                <td>{num(c.fills_24h)}</td>
                <td>{num(c.open_orders)}</td>
                <td>{ago(c.last_trade_at)}</td>
              </tr>
            ))}
            {rows && rows.length === 0 && <tr><td colSpan="8" className="adm-muted">No contracts match.</td></tr>}
          </tbody>
        </table>
      </section>
      <div className="adm-pager">
        <button className="adm-ghost" disabled={offset === 0} onClick={() => setOffset(Math.max(0, offset - LIMIT))}>Previous</button>
        <span className="adm-muted adm-small">{total ? `${offset + 1}–${Math.min(offset + LIMIT, total)} of ${num(total)}` : '0'}</span>
        <button className="adm-ghost" disabled={offset + LIMIT >= total} onClick={() => setOffset(offset + LIMIT)}>Next</button>
      </div>
    </>
  )
}

const dt = (iso) => (iso ? new Date(iso).toLocaleString() : '—')
const qstr = (o) => new URLSearchParams(Object.entries(o).filter(([, v]) => v !== '' && v != null)).toString()

// Loads a list endpoint whenever its parameters change (with a short delay while typing).
function useList(token, path, params, onSignOut) {
  const [state, setState] = useState({ data: null, error: '' })
  const key = params ? qstr(params) : null
  useEffect(() => {
    if (key === null) return undefined
    let live = true
    const t = setTimeout(() => {
      api(`${path}?${key}`, { token })
        .then((data) => live && setState({ data, error: '' }))
        .catch((err) => { if (err.status === 401) onSignOut(); else if (live) setState((s) => ({ ...s, error: err.message })) })
    }, 250)
    return () => { live = false; clearTimeout(t) }
  }, [token, path, key, onSignOut])
  return state
}

function Detail({ title, onClose, children }) {
  return (
    <div className="adm-overlay" onClick={onClose}>
      <div className="adm-card adm-dialog adm-wide" onClick={(e) => e.stopPropagation()}>
        <div className="adm-row"><h2>{title}</h2><button className="adm-ghost" onClick={onClose}>Close</button></div>
        {children}
      </div>
    </div>
  )
}

function OrderDetail({ token, orderId, onClose }) {
  const [d, setD] = useState(null)
  const [err, setErr] = useState('')
  useEffect(() => { api(`/admin/v1/orders/${encodeURIComponent(orderId)}`, { token }).then(setD).catch((e) => setErr(e.message)) }, [token, orderId])
  return (
    <Detail title={`Order ${orderId}`} onClose={onClose}>
      {err && <p className="adm-error">{err}</p>}
      {d && (
        <>
          <pre className="adm-json">{JSON.stringify(d.order, null, 2)}</pre>
          <h3>Fills ({d.fills.length})</h3>
          <table className="adm-table"><thead><tr><th>When</th><th>Price</th><th>Qty</th><th>Role</th><th>Fee</th><th>Posted</th></tr></thead><tbody>
            {d.fills.map((f) => <tr key={f.fill_id}><td>{dt(f.created_at)}</td><td>{f.price_ticks}</td><td>{num(f.count)}</td><td>{f.was_maker ? 'maker' : 'taker'}</td><td>{usdc(f.was_maker ? f.maker_fee_micro_usdc : f.taker_fee_micro_usdc)}</td><td>{f.posted ? 'yes' : 'no'}</td></tr>)}
            {d.fills.length === 0 && <tr><td colSpan="6" className="adm-muted">No fills.</td></tr>}
          </tbody></table>
          {d.hold && <><h3>Hold</h3><pre className="adm-json">{JSON.stringify(d.hold, null, 2)}</pre></>}
        </>
      )}
    </Detail>
  )
}

function Orders({ token, onSignOut }) {
  const [tab, setTab] = useState('orders')
  const [f, setF] = useState({ user_id: '', ticker: '', status: '', reject_code: '' })
  const [cursor, setCursor] = useState({})
  const [history, setHistory] = useState([])
  const [open, setOpen] = useState(null)
  const set = (k) => (e) => { setF({ ...f, [k]: e.target.value }); setCursor({}); setHistory([]) }
  const path = tab === 'orders' ? '/admin/v1/orders' : tab === 'fills' ? '/admin/v1/fills' : '/admin/v1/trigger-orders'
  const params = tab === 'orders' ? { ...f, ...cursor } : tab === 'fills' ? { user_id: f.user_id, ticker: f.ticker, ...cursor } : { user_id: f.user_id, status: f.status }
  const { data, error } = useList(token, path, params, onSignOut)
  const nextCursor = tab === 'orders' ? data?.next : tab === 'fills' && data?.next_before_seq ? { before_seq: data.next_before_seq } : null
  const items = data?.items
  const switchTab = (t) => { setTab(t); setCursor({}); setHistory([]) }
  return (
    <>
      <h1 className="adm-h1">Orders and trades</h1>
      <div className="adm-tabs">
        {['orders', 'fills', 'trigger orders'].map((t) => <button key={t} className={t === tab ? 'on' : ''} onClick={() => switchTab(t)}>{t}</button>)}
      </div>
      <div className="adm-filters">
        <input placeholder="User id" value={f.user_id} onChange={set('user_id')} />
        {tab !== 'trigger orders' && <input placeholder="Contract ticker" value={f.ticker} onChange={set('ticker')} />}
        {tab !== 'fills' && (
          <select value={f.status} onChange={set('status')}>
            <option value="">Any status</option>
            {(tab === 'orders' ? ['PENDING', 'OPEN', 'PARTIAL', 'FILLED', 'CANCELLED', 'REJECTED', 'EXPIRED'] : ['PENDING', 'FIRING', 'FIRED', 'CANCELLED', 'REJECTED', 'EXPIRED']).map((x) => <option key={x}>{x}</option>)}
          </select>
        )}
        {tab === 'orders' && <input placeholder="Reject code" value={f.reject_code} onChange={set('reject_code')} />}
      </div>
      {error && <p className="adm-error" role="alert">{error}</p>}
      <section className="adm-card adm-scroll">
        {tab === 'orders' && (
          <table className="adm-table adm-click"><thead><tr><th>When</th><th>User</th><th>Contract</th><th>Side</th><th>Price</th><th>Filled</th><th>Status</th></tr></thead><tbody>
            {(items || []).map((o) => <tr key={o.order_id} onClick={() => setOpen(o.order_id)}><td>{dt(o.created_at)}</td><td>{o.user_id}</td><td>{o.ticker}</td><td>{ORDER_SIDE[o.side] || o.side}</td><td>{o.price_ticks}</td><td>{num(o.filled_count)}/{num(o.count)}</td><td>{o.status}{o.reject_code ? ` (${o.reject_code})` : ''}</td></tr>)}
            {items && items.length === 0 && <tr><td colSpan="7" className="adm-muted">No orders match.</td></tr>}
          </tbody></table>
        )}
        {tab === 'fills' && (
          <table className="adm-table"><thead><tr><th>When</th><th>Contract</th><th>Price</th><th>Qty</th><th>Maker</th><th>Taker</th><th>Fees</th></tr></thead><tbody>
            {(items || []).map((x) => <tr key={x.seq}><td>{dt(x.created_at)}</td><td>{x.ticker}</td><td>{x.price_ticks}</td><td>{num(x.count)}</td><td>{x.maker_user_id}</td><td>{x.taker_user_id}</td><td>{usdc(x.fees_micro_usdc)}</td></tr>)}
            {items && items.length === 0 && <tr><td colSpan="7" className="adm-muted">No fills match.</td></tr>}
          </tbody></table>
        )}
        {tab === 'trigger orders' && (
          <table className="adm-table"><thead><tr><th>Created</th><th>User</th><th>Contract</th><th>Type</th><th>Trigger</th><th>Qty</th><th>Status</th></tr></thead><tbody>
            {(items || []).map((t) => <tr key={t.trigger_id}><td>{dt(t.created_at)}</td><td>{t.user_id}</td><td>{t.ticker}</td><td>{t.order_type}</td><td>{t.trigger_price_ticks}</td><td>{num(t.count)}</td><td>{t.status}</td></tr>)}
            {items && items.length === 0 && <tr><td colSpan="7" className="adm-muted">No trigger orders.</td></tr>}
          </tbody></table>
        )}
      </section>
      {tab !== 'trigger orders' && (
        <div className="adm-pager">
          <button className="adm-ghost" disabled={history.length === 0} onClick={() => { setCursor(history[history.length - 1]); setHistory(history.slice(0, -1)) }}>Newer</button>
          <button className="adm-ghost" disabled={!nextCursor} onClick={() => { setHistory([...history, cursor]); setCursor(nextCursor) }}>Older</button>
        </div>
      )}
      {open && <OrderDetail token={token} orderId={open} onClose={() => setOpen(null)} />}
    </>
  )
}

function Settlements({ token, onSignOut }) {
  const [tab, setTab] = useState('contracts')
  const [q, setQ] = useState('')
  const [status, setStatus] = useState('')
  const [open, setOpen] = useState(null)
  const path = tab === 'contracts' ? '/admin/v1/settlements' : tab === 'events' ? '/admin/v1/event-settlements' : '/admin/v1/resolutions'
  const { data, error } = useList(token, path, tab === 'resolutions' ? { q } : { q, status }, onSignOut)
  const items = data?.items
  const [detail, setDetail] = useState(null)
  useEffect(() => {
    if (!open) return undefined
    const url = tab === 'contracts' ? `/admin/v1/settlements/${encodeURIComponent(open)}` : `/admin/v1/event-settlements/${encodeURIComponent(open)}`
    let live = true
    api(url, { token }).then((d) => live && setDetail(d)).catch(() => live && setDetail({ error: true }))
    return () => { live = false }
  }, [open, tab, token])
  const close = () => { setOpen(null); setDetail(null) }
  return (
    <>
      <h1 className="adm-h1">Settlements</h1>
      <div className="adm-tabs">
        {['contracts', 'events', 'resolutions'].map((t) => <button key={t} className={t === tab ? 'on' : ''} onClick={() => { setTab(t); setStatus('') }}>{t}</button>)}
      </div>
      <div className="adm-filters">
        <input placeholder="Search ticker" value={q} onChange={(e) => setQ(e.target.value)} />
        {tab !== 'resolutions' && (
          <select value={status} onChange={(e) => setStatus(e.target.value)}>
            <option value="">Any status</option>
            {['PENDING', 'POSTING', 'COMPLETED', 'FAILED'].map((x) => <option key={x}>{x}</option>)}
          </select>
        )}
      </div>
      {error && <p className="adm-error" role="alert">{error}</p>}
      <section className="adm-card adm-scroll">
        {tab === 'contracts' && (
          <table className="adm-table adm-click"><thead><tr><th>Contract</th><th>Status</th><th>Outcome</th><th>Total payout</th><th>Positions</th><th>Started</th></tr></thead><tbody>
            {(items || []).map((x) => <tr key={x.ticker} onClick={() => setOpen(x.ticker)}><td>{x.ticker}</td><td>{x.status}</td><td>{x.numeric_value ?? x.categorical_value ?? '—'}</td><td>{usdc(x.total_payout_micro_usdc)}</td><td>{num(x.positions_settled)}</td><td>{ago(x.started_at)}</td></tr>)}
            {items && items.length === 0 && <tr><td colSpan="6" className="adm-muted">No settlements yet.</td></tr>}
          </tbody></table>
        )}
        {tab === 'events' && (
          <table className="adm-table adm-click"><thead><tr><th>Event</th><th>Status</th><th>Credits</th><th>Debits</th><th>Accounts</th><th>Started</th></tr></thead><tbody>
            {(items || []).map((x) => <tr key={x.event_ticker} onClick={() => setOpen(x.event_ticker)}><td>{x.event_ticker}</td><td>{x.status}</td><td>{usdc(x.total_credits_micro_usdc)}</td><td>{usdc(x.total_debits_micro_usdc)}</td><td>{num(x.accounts_settled)}</td><td>{ago(x.started_at)}</td></tr>)}
            {items && items.length === 0 && <tr><td colSpan="6" className="adm-muted">No event settlements yet.</td></tr>}
          </tbody></table>
        )}
        {tab === 'resolutions' && (
          <table className="adm-table"><thead><tr><th>Event</th><th>Status</th><th>Value</th><th>Attestors</th><th>Finalized</th></tr></thead><tbody>
            {(items || []).map((x) => <tr key={x.event_ticker}><td>{x.event_ticker}</td><td>{x.status}</td><td>{x.numeric_value ?? x.categorical_value ?? '—'}</td><td>{x.attestor_count}/{x.required_quorum}</td><td>{ago(x.finalized_at)}</td></tr>)}
            {items && items.length === 0 && <tr><td colSpan="5" className="adm-muted">No resolutions.</td></tr>}
          </tbody></table>
        )}
      </section>
      {open && (
        <Detail title={`${tab === 'contracts' ? 'Settlement' : 'Event settlement'} ${open}`} onClose={close}>
          {!detail && <p className="adm-muted">Loading…</p>}
          {detail?.error && <p className="adm-error">Could not load.</p>}
          {detail?.settlement && (
            <>
              <pre className="adm-json">{JSON.stringify(detail.settlement, null, 2)}</pre>
              <h3>{tab === 'contracts' ? 'Payouts' : 'Lines'} (largest 300)</h3>
              <table className="adm-table"><thead><tr><th>User</th><th>{tab === 'contracts' ? 'Position' : 'Margin released'}</th><th>{tab === 'contracts' ? 'Payout' : 'Net'}</th><th>Status</th></tr></thead><tbody>
                {(detail.payouts || detail.lines).map((l, i) => <tr key={i}><td>{l.user_id}</td><td>{tab === 'contracts' ? num(l.position_qty) : usdc(l.margin_released_micro_usdc)}</td><td>{usdc(l.payout_micro_usdc ?? l.net_micro_usdc)}</td><td>{l.status}</td></tr>)}
              </tbody></table>
            </>
          )}
        </Detail>
      )}
    </>
  )
}

function TxDetail({ token, txId, onClose }) {
  const [d, setD] = useState(null)
  const [err, setErr] = useState('')
  useEffect(() => { api(`/admin/v1/ledger/transactions/${txId}`, { token }).then(setD).catch((e) => setErr(e.message)) }, [token, txId])
  return (
    <Detail title={`Transaction ${txId}`} onClose={onClose}>
      {err && <p className="adm-error">{err}</p>}
      {d && (
        <>
          <p>{d.reason_code} · {dt(d.posted_at)} · <span className={d.balanced ? 'adm-ok' : 'adm-bad'}>{d.balanced ? 'balanced' : 'NOT BALANCED'}</span> (debits {usdc(d.total_debits_micro_usdc)}, credits {usdc(d.total_credits_micro_usdc)})</p>
          <table className="adm-table"><thead><tr><th>Account</th><th>Dr/Cr</th><th>Amount</th><th>Memo</th></tr></thead><tbody>
            {d.entries.map((e) => <tr key={e.entry_id}><td>{e.account_code}</td><td>{e.direction}</td><td>{usdc(e.amount_micro_usdc)}</td><td className="adm-small">{e.memo || ''}</td></tr>)}
          </tbody></table>
          <pre className="adm-json">{JSON.stringify(d.metadata, null, 2)}</pre>
        </>
      )}
    </Detail>
  )
}

function Ledger({ token, onSignOut }) {
  const [tab, setTab] = useState('accounts')
  const [q, setQ] = useState('')
  const [type, setType] = useState('')
  const [reason, setReason] = useState('')
  const [account, setAccount] = useState(null)
  const [tx, setTx] = useState(null)
  const [before, setBefore] = useState({})
  const [history, setHistory] = useState([])
  const accounts = useList(token, '/admin/v1/ledger/accounts', tab === 'accounts' ? { q, type } : null, onSignOut)
  const txs = useList(token, '/admin/v1/ledger/transactions', tab === 'transactions' ? { reason_code: reason, ...before } : null, onSignOut)
  const holds = useList(token, '/admin/v1/ledger/holds', tab === 'holds' ? { status: type, user_id: q } : null, onSignOut)
  const entries = useList(token, account ? `/admin/v1/ledger/accounts/${account.account_id}/entries` : '', account ? before : null, onSignOut)
  const err = accounts.error || txs.error || holds.error
  const next = tab === 'transactions' ? txs.data?.next_before : null
  return (
    <>
      <h1 className="adm-h1">Ledger</h1>
      <div className="adm-tabs">
        {['accounts', 'transactions', 'holds'].map((t) => <button key={t} className={t === tab ? 'on' : ''} onClick={() => { setTab(t); setQ(''); setType(''); setBefore({}); setHistory([]) }}>{t}</button>)}
      </div>
      <div className="adm-filters">
        {tab === 'accounts' && <><input placeholder="Search account code or user" value={q} onChange={(e) => setQ(e.target.value)} />
          <select value={type} onChange={(e) => setType(e.target.value)}><option value="">Any type</option>{['ASSET', 'LIABILITY', 'EQUITY', 'REVENUE', 'EXPENSE'].map((x) => <option key={x}>{x}</option>)}</select></>}
        {tab === 'transactions' && <input placeholder="Reason code (exact), e.g. TRADE_FEE" value={reason} onChange={(e) => { setReason(e.target.value); setBefore({}); setHistory([]) }} />}
        {tab === 'holds' && <><input placeholder="User id" value={q} onChange={(e) => setQ(e.target.value)} />
          <select value={type} onChange={(e) => setType(e.target.value)}><option value="">Any status</option><option>ACTIVE</option><option>CLOSED</option></select></>}
      </div>
      {err && <p className="adm-error" role="alert">{err}</p>}
      <section className="adm-card adm-scroll">
        {tab === 'accounts' && (
          <table className="adm-table adm-click"><thead><tr><th>Account</th><th>Type</th><th>Balance</th><th>Last entry</th></tr></thead><tbody>
            {(accounts.data?.items || []).map((a) => <tr key={a.account_id} onClick={() => { setAccount(a); setBefore({}) }}><td><strong>{a.account_code}</strong>{!a.user_id && <span className="adm-pill"> house</span>}</td><td>{a.account_type}</td><td>{a.balance_micro_usdc == null ? '—' : usdc(a.balance_micro_usdc)}</td><td>{ago(a.last_entry_at)}</td></tr>)}
          </tbody></table>
        )}
        {tab === 'transactions' && (
          <table className="adm-table adm-click"><thead><tr><th>Transaction</th><th>Reason</th><th>Posted</th></tr></thead><tbody>
            {(txs.data?.items || []).map((t) => <tr key={t.tx_id} onClick={() => setTx(t.tx_id)}><td>{t.tx_id}</td><td>{t.reason_code}</td><td>{dt(t.posted_at)}</td></tr>)}
          </tbody></table>
        )}
        {tab === 'holds' && (
          <table className="adm-table"><thead><tr><th>Hold</th><th>User</th><th>Amount</th><th>Committed</th><th>Released</th><th>Status</th><th>Created</th></tr></thead><tbody>
            {(holds.data?.items || []).map((h) => <tr key={h.hold_id}><td className="adm-small">{h.hold_id}</td><td>{h.user_id}</td><td>{usdc(h.amount_micro_usdc)}</td><td>{usdc(h.committed_micro_usdc)}</td><td>{usdc(h.released_micro_usdc)}</td><td>{h.status}</td><td>{ago(h.created_at)}</td></tr>)}
          </tbody></table>
        )}
      </section>
      {tab === 'transactions' && (
        <div className="adm-pager">
          <button className="adm-ghost" disabled={history.length === 0} onClick={() => { setBefore(history[history.length - 1]); setHistory(history.slice(0, -1)) }}>Newer</button>
          <button className="adm-ghost" disabled={!next} onClick={() => { setHistory([...history, before]); setBefore({ before: next }) }}>Older</button>
        </div>
      )}
      {account && (
        <Detail title={`Account ${account.account_code}`} onClose={() => { setAccount(null); setBefore({}) }}>
          <table className="adm-table adm-click"><thead><tr><th>When</th><th>Dr/Cr</th><th>Amount</th><th>Balance after</th><th>Tx</th></tr></thead><tbody>
            {(entries.data?.items || []).map((e) => <tr key={e.entry_id} onClick={() => setTx(e.tx_id)}><td>{dt(e.posted_at)}</td><td>{e.direction}</td><td>{usdc(e.amount_micro_usdc)}</td><td>{usdc(e.balance_micro_usdc)}</td><td>{e.tx_id}</td></tr>)}
          </tbody></table>
          <div className="adm-pager"><button className="adm-ghost" disabled={!entries.data?.next_before} onClick={() => setBefore({ before: entries.data.next_before })}>Older</button></div>
        </Detail>
      )}
      {tx && <TxDetail token={token} txId={tx} onClose={() => setTx(null)} />}
    </>
  )
}

function downloadCsv(name, rows) {
  if (!rows?.length) return
  const cols = Object.keys(rows[0])
  const body = [cols.join(','), ...rows.map((r) => cols.map((c) => JSON.stringify(r[c] ?? '')).join(','))].join('\n')
  const a = document.createElement('a')
  a.href = URL.createObjectURL(new Blob([body], { type: 'text/csv' }))
  a.download = `${name}.csv`
  a.click()
  URL.revokeObjectURL(a.href)
}

// Plain SVG bar chart: one bar per row, labelled with the first and last day.
function BarChart({ rows, field, label, format = num }) {
  const max = Math.max(1, ...rows.map((r) => r[field]))
  const w = 600
  const h = 140
  const step = w / Math.max(1, rows.length)
  return (
    <figure className="adm-chart">
      <figcaption className="adm-muted adm-small">{label}</figcaption>
      <svg viewBox={`0 0 ${w} ${h + 18}`} role="img" aria-label={label}>
        {rows.map((r, i) => {
          const bh = (r[field] / max) * h
          return <rect key={r.day} x={i * step + 1} y={h - bh} width={Math.max(1, step - 2)} height={bh} className="adm-bar-fill"><title>{`${r.day}: ${format(r[field])}`}</title></rect>
        })}
        <text x="0" y={h + 14} className="adm-axis">{rows[0]?.day}</text>
        <text x={w} y={h + 14} textAnchor="end" className="adm-axis">{rows[rows.length - 1]?.day}</text>
      </svg>
      <div className="adm-muted adm-small">peak {format(max)}</div>
    </figure>
  )
}

function Analytics({ token, onSignOut }) {
  const [days, setDays] = useState(30)
  const [bots, setBots] = useState(false)
  const [dim, setDim] = useState('kind')
  const base = { days, include_bots: bots }
  const daily = useList(token, '/admin/v1/analytics/daily', base, onSignOut).data?.days
  const markets = useList(token, '/admin/v1/analytics/top-markets', { ...base, limit: 10 }, onSignOut).data?.items
  const users = useList(token, '/admin/v1/analytics/top-users', { ...base, limit: 10 }, onSignOut).data?.items
  const split = useList(token, '/admin/v1/analytics/breakdown', { ...base, dim }, onSignOut).data?.items
  const heat = useList(token, '/admin/v1/analytics/heatmap', base, onSignOut).data?.grid
  const share = useList(token, '/admin/v1/analytics/bot-share', { days }, onSignOut).data?.days
  const ostats = useList(token, '/admin/v1/analytics/orders', base, onSignOut).data
  const hmax = Math.max(1, ...(heat || []).flat())
  const DAYS = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat']
  const sum = (f) => (daily || []).reduce((a, r) => a + r[f], 0)
  return (
    <>
      <h1 className="adm-h1">Analytics</h1>
      <div className="adm-filters">
        <select value={days} onChange={(e) => setDays(Number(e.target.value))}>
          {[7, 14, 30, 60, 90].map((d) => <option key={d} value={d}>Last {d} days</option>)}
        </select>
        <label className="adm-check"><input type="checkbox" checked={bots} onChange={(e) => setBots(e.target.checked)} /> Include bots and test accounts</label>
        <button className="adm-ghost" onClick={() => downloadCsv('daily', daily)}>Download daily CSV</button>
      </div>
      {daily && (
        <>
          <section className="adm-grid adm-grid-sm">
            <Tile label={`Volume (${days}d)`} value={usdc(sum('volume_micro_usdc'))} sub={`${num(sum('fills'))} fills`} />
            <Tile label="Fees" value={usdc(sum('fees_micro_usdc'))} />
            <Tile label="Signups" value={num(sum('signups'))} sub={`${num(sum('logins'))} logins`} />
            <Tile label="Orders" value={num(sum('orders'))} />
          </section>
          <section className="adm-charts">
            <BarChart rows={daily} field="volume_micro_usdc" label="Volume per day" format={usdc} />
            <BarChart rows={daily} field="fees_micro_usdc" label="Fees per day" format={usdc} />
            <BarChart rows={daily} field="active_traders" label="Active traders per day" />
            <BarChart rows={daily} field="signups" label="Signups per day" />
            <BarChart rows={daily} field="orders" label="Orders per day" />
            <BarChart rows={daily} field="active_visitors" label="Active API users per day" />
          </section>
        </>
      )}
      <section className="adm-card">
        <div className="adm-row"><h2>Volume by</h2>
          <select value={dim} onChange={(e) => setDim(e.target.value)}><option value="kind">contract kind</option><option value="series">series</option><option value="category">category</option></select>
          <button className="adm-ghost" onClick={() => downloadCsv(`breakdown-${dim}`, split)}>CSV</button></div>
        <table className="adm-table"><tbody>
          {(split || []).map((b) => <tr key={b.bucket}><td>{b.bucket}</td><td>{usdc(b.volume_micro_usdc)}</td><td className="adm-muted">{num(b.fills)} fills</td></tr>)}
          {split && split.length === 0 && <tr><td className="adm-muted">No trades in this period.</td></tr>}
        </tbody></table>
      </section>
      <section className="adm-card">
        <div className="adm-row"><h2>Busiest times (fills by weekday and hour, UTC)</h2></div>
        {heat && (
          <div className="adm-heat">
            {heat.map((row, d) => (
              <div key={d} className="adm-heat-row"><span className="adm-small adm-muted">{DAYS[d]}</span>
                {row.map((n, h) => <i key={h} title={`${DAYS[d]} ${h}:00 UTC: ${num(n)} fills`} style={{ opacity: n ? 0.15 + 0.85 * (n / hmax) : 0.05 }} />)}
              </div>
            ))}
          </div>
        )}
      </section>
      <section className="adm-card adm-scroll">
        <div className="adm-row"><h2>Top contracts</h2><button className="adm-ghost" onClick={() => downloadCsv('top-markets', markets)}>CSV</button></div>
        <table className="adm-table"><thead><tr><th>Contract</th><th>Volume</th><th>Fills</th><th>Traders</th></tr></thead><tbody>
          {(markets || []).map((m) => <tr key={m.ticker}><td>{m.ticker}</td><td>{usdc(m.volume_micro_usdc)}</td><td>{num(m.fills)}</td><td>{num(m.traders)}</td></tr>)}
        </tbody></table>
      </section>
      <section className="adm-card adm-scroll">
        <div className="adm-row"><h2>Top users</h2><button className="adm-ghost" onClick={() => downloadCsv('top-users', users)}>CSV</button></div>
        <table className="adm-table"><thead><tr><th>User</th><th>Volume</th><th>Fills</th><th>Fees paid</th></tr></thead><tbody>
          {(users || []).map((u) => <tr key={u.user_id}><td>{u.user_id}</td><td>{usdc(u.volume_micro_usdc)}</td><td>{num(u.fills)}</td><td>{usdc(u.fees_micro_usdc)}</td></tr>)}
        </tbody></table>
      </section>
      <section className="adm-card adm-scroll">
        <div className="adm-row"><h2>People versus bots (daily volume)</h2><button className="adm-ghost" onClick={() => downloadCsv('bot-share', share)}>CSV</button></div>
        {share && <BarChart rows={share.map((d) => ({ ...d, day: d.day, human: d.human_volume_micro_usdc }))} field="human" label="Volume where a person traded" format={usdc} />}
        <p className="adm-muted adm-small">Bot-only volume over the period: {usdc((share || []).reduce((a, d) => a + d.bot_volume_micro_usdc, 0))}; people: {usdc((share || []).reduce((a, d) => a + d.human_volume_micro_usdc, 0))}.</p>
      </section>
      {ostats && (
        <section className="adm-card adm-scroll">
          <h2>Order outcomes</h2>
          <table className="adm-table"><thead><tr><th>Status</th><th>Orders</th><th>Average size</th></tr></thead><tbody>
            {ostats.by_status.map((o) => <tr key={o.status}><td>{o.status}</td><td>{num(o.orders)}</td><td>{o.avg_size.toFixed(1)}</td></tr>)}
          </tbody></table>
          {ostats.rejects.length > 0 && <p className="adm-muted adm-small">Reject reasons: {ostats.rejects.map((r) => `${r.code} ×${num(r.orders)}`).join(', ')}</p>}
        </section>
      )}
    </>
  )
}

const BLANK_FORM = {
  type: 'pair', eventMode: 'new', eventTicker: '', eventEdit: false, eventTitle: '', titleEdited: false, period: 'monthly',
  seriesMode: 'existing', seriesTicker: '', seriesTitle: '', existingEvent: '', existingSeries: '',
  decimalsOverride: '', question: '', questionEdited: false, unit: '', comparator: 'above', inclusive: false,
  strikes: [{ id: 1, k: '' }], genFrom: '', genTo: '', genStep: '',
  closeAt: '', tz: 'utc', resolveAt: '', source: '', category: 'Economics', subcategory: '', region: 'Global', priority: 'P2', shortTitle: '', whyNow: '',
  underlying: '', bandMin: '', bandMax: '', unitDivider: '100', usdPerUnit: '', maxOrder: '100000', posLimit: '250000', state: 'OPEN',
}

function L({ label, children }) {
  return <label className="adm-field"><span>{label}</span>{children}</label>
}

function CreateContracts({ token, operator, onSignOut }) {
  const [f, setF] = useState(BLANK_FORM)
  const [options, setOptions] = useState(null)
  const [result, setResult] = useState(null)
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const [anyway, setAnyway] = useState(false)
  const [done, setDone] = useState(null)
  const [json, setJson] = useState(false)
  const [genError, setGenError] = useState('')
  const nextId = useRef(2)
  useEffect(() => {
    api('/admin/v1/listing/options', { token }).then(setOptions).catch((err) => { if (err.status === 401) onSignOut() })
  }, [token, onSignOut])
  const reset = () => { setResult(null); setDone(null); setAnyway(false) }
  const patch = (changes) => { setF((prev) => ({ ...prev, ...changes })); reset() }
  const set = (k) => (e) => patch({ [k]: e.target.type === 'checkbox' ? e.target.checked : e.target.value })
  const setRow = (id, k) => patch({ strikes: f.strikes.map((r) => (r.id === id ? { ...r, k } : r)) })
  const addRow = () => patch({ strikes: [...f.strikes, { id: nextId.current++, k: '' }] })
  const removeRow = (id) => patch({ strikes: f.strikes.length > 1 ? f.strikes.filter((r) => r.id !== id) : [{ id: nextId.current++, k: '' }] })
  const generate = () => {
    const r = strikeLadder(f.genFrom, f.genTo, f.genStep)
    if (r.error) { setGenError(r.error); return }
    setGenError('')
    patch({ strikes: r.values.map((k) => ({ id: nextId.current++, k })) })
  }
  const [copyNote, setCopyNote] = useState('')
  const copyLast = async () => {
    setCopyNote('')
    try {
      const last = await api(`/admin/v1/series/${encodeURIComponent(f.existingSeries)}/last-event`, { token })
      const next = fromLastEvent(last, f.period)
      if (!next) { setCopyNote('That series has no contracts to copy from.'); return }
      patch(next)
      setCopyNote(`Copied from ${last.event.event_ticker}. The close time moved one ${f.period === 'daily' ? 'day' : 'month'} on; check the date, strikes and band.`)
    } catch (err) {
      if (err.status === 401) onSignOut()
      else setCopyNote(err.status === 404 ? 'That series has no events yet, so there is nothing to copy.' : err.message)
    }
  }
  const canWrite = operator?.role === 'OWNER' || operator?.role === 'OPERATOR'
  const d = deriveListing(f, options)
  const { body, problems } = buildBody(f, d)
  const post = async (path) => {
    setBusy(true); setError('')
    try { return await api(path, { method: 'POST', token, body: { ...body, accept_warnings: anyway } }) }
    catch (err) { if (err.status === 401) onSignOut(); else setError(err.message); return null } finally { setBusy(false) }
  }
  const check = async () => { setDone(null); const r = await post('/admin/v1/contracts/validate'); if (r) setResult(r) }
  const list = async () => { const r = await post('/admin/v1/contracts'); if (r) { setDone(r); setResult(null) } }
  const events = options?.events || []
  const series = options?.series || []
  const hasErrors = result && result.errors.length > 0
  const needsAck = result && result.warnings > 0
  const toCreate = result ? result.reports.filter((r) => r.outcome === 'create').length : 0
  const newSeries = f.seriesMode === 'new' && f.eventMode === 'new'
  const seriesTaken = newSeries && d.seriesKey && series.some((x) => x.series_ticker === d.seriesKey)
  const reserved = (options?.reserved_series || []).includes(d.seriesKey)
  const periodLabel = f.period === 'daily' ? 'Daily (26DEC15)' : 'Monthly (26DEC)'
  return (
    <>
      <h1 className="adm-h1">Create contracts</h1>
      {!canWrite && <p className="adm-error" role="alert">Your role is read-only, so you can look but not list.</p>}
      <section className="adm-card">
        <h2>1. What to list</h2>
        <div className="adm-form">
          <L label="Type"><select value={f.type} onChange={set('type')}>
            <option value="binary">Yes/no contracts (one or a strike ladder)</option>
            <option value="future">Future only</option>
            <option value="pair">Yes/no contracts plus their future</option>
          </select></L>
          <L label="Starts as"><select value={f.state} onChange={set('state')}>
            <option value="OPEN">Open: trading right away</option>
            <option value="LISTED">Listed: visible, not tradable yet</option>
            <option value="DRAFT">Draft: hidden</option>
          </select></L>
        </div>
      </section>
      <section className="adm-card">
        <h2>2. Series and event</h2>
        <div className="adm-form">
          <L label="Event"><select value={f.eventMode} onChange={set('eventMode')}><option value="new">Create a new event</option><option value="existing">Add to an existing event</option></select></L>
          {f.eventMode === 'existing'
            ? <L label="Existing event"><select value={f.existingEvent} onChange={set('existingEvent')}><option value="">Choose…</option>{events.map((e) => <option key={e.event_ticker} value={e.event_ticker}>{e.event_ticker} — {e.title}</option>)}</select></L>
            : <>
              <L label="Series"><select value={f.seriesMode === 'new' ? '__new' : f.existingSeries} onChange={(e) => (e.target.value === '__new' ? patch({ seriesMode: 'new' }) : patch({ seriesMode: 'existing', existingSeries: e.target.value }))}>
                <option value="">Choose…</option>
                {series.filter((x) => !(options?.reserved_series || []).includes(x.series_ticker)).map((x) => <option key={x.series_ticker} value={x.series_ticker}>{x.series_ticker} — {x.title}</option>)}
                <option value="__new">+ New series…</option>
              </select></L>
              {newSeries && <>
                <L label="Series title (typed once)"><input value={f.seriesTitle} onChange={set('seriesTitle')} placeholder="US CPI YoY" /></L>
                <L label={`Series ticker${f.seriesTicker ? '' : ' (suggested)'}`}><input value={f.seriesTicker} onChange={(e) => patch({ seriesTicker: e.target.value.toUpperCase() })} placeholder={suggestSeriesCode(f.seriesTitle) || 'USCPIYOY'} /></L>
              </>}
              <L label="Period"><select value={f.period} onChange={set('period')}><option value="monthly">Monthly (26DEC)</option><option value="daily">Daily (26DEC15)</option></select></L>
              <L label="Strike decimals (auto from your strikes)"><select value={f.decimalsOverride} onChange={set('decimalsOverride')}><option value="">Auto: {d.decimals}</option>{[0, 1, 2, 3, 4].map((n) => <option key={n} value={n}>{n}</option>)}</select></L>
            </>}
        </div>
        {f.eventMode === 'existing' && d.existing && (
          <p className="adm-muted adm-small">Series <strong>{d.seriesKey}</strong>{d.seriesTitle ? ` — ${d.seriesTitle}` : ''}. Strike decimals are locked to {d.decimals} to match this event. {d.listed.length ? `Already listed: ${sortStrikes(d.listed).join(', ')}.` : ''}</p>
        )}
        {f.eventMode === 'new' && (
          <div className="adm-form">
            <L label={`Event ticker (${periodLabel})`}>
              {f.eventEdit
                ? <input value={f.eventTicker} onChange={(e) => patch({ eventTicker: e.target.value.toUpperCase() })} placeholder="USCPIYOY-26DEC" />
                : <input value={d.eventKey} readOnly placeholder="Pick a series and a close date" />}
            </L>
            <label className="adm-check"><input type="checkbox" checked={f.eventEdit} onChange={(e) => patch({ eventEdit: e.target.checked, eventTicker: e.target.checked ? d.eventKey : '' })} /> Edit the event ticker</label>
            <L label="Event title"><input value={d.eventTitle} onChange={(e) => patch({ eventTitle: e.target.value, titleEdited: true })} placeholder="US CPI YoY — December 2026" /></L>
          </div>
        )}
        {f.eventMode === 'new' && f.seriesMode === 'existing' && f.existingSeries && (
          <div className="adm-row"><button type="button" className="adm-ghost" onClick={copyLast}>Copy from last event</button>{copyNote && <span className="adm-muted adm-small">{copyNote}</span>}</div>
        )}
        {d.renamed && <p className="adm-muted adm-small">That event ticker was taken, so <strong>{d.renamed}</strong> is used instead.</p>}
        {seriesTaken && <p className="adm-error" role="alert">The series {d.seriesKey} already exists. Pick it from the list instead.</p>}
        {reserved && <p className="adm-error" role="alert">{d.seriesKey} is a reserved seed series.</p>}
        <p className="adm-muted adm-small">The seed series XLSX-STANDARD and XLSX-REGIONAL are rewritten on every deploy, so they are not offered.</p>
      </section>
      <section className="adm-card">
        <h2>3. Terms</h2>
        <div className="adm-form">
          <L label="Closes at"><input type="datetime-local" value={f.closeAt} onChange={set('closeAt')} /></L>
          <L label="Time zone of that"><select value={f.tz} onChange={set('tz')}><option value="utc">UTC</option><option value="local">My browser time</option></select></L>
          <L label="Result known by (blank = same as close)"><input type="datetime-local" value={f.resolveAt} onChange={set('resolveAt')} /></L>
          <L label="Settlement source"><input value={f.source} onChange={set('source')} placeholder="Who publishes the deciding number" /></L>
          <L label="Category"><select value={f.category} onChange={set('category')}>{(options?.categories || [f.category]).map((c) => <option key={c}>{c}</option>)}</select></L>
          <L label="Subcategory"><input value={f.subcategory} onChange={set('subcategory')} /></L>
          <L label="Region"><input value={f.region} onChange={set('region')} /></L>
          <L label="Priority"><input value={f.priority} onChange={set('priority')} /></L>
          <L label="Short title"><input value={f.shortTitle} onChange={set('shortTitle')} /></L>
        </div>
        {f.type !== 'future' && <>
          <div className="adm-form">
            <L label="Wins when the result is"><select value={f.comparator} onChange={set('comparator')}><option value="above">above the strike</option><option value="below">below the strike</option></select></L>
            <label className="adm-check"><input type="checkbox" checked={f.inclusive} onChange={set('inclusive')} /> includes the strike itself (“or equal”)</label>
            <L label="Strike unit (shown in the question)"><input value={f.unit} onChange={set('unit')} placeholder="%" maxLength={8} /></L>
          </div>
          <div className="adm-form">
            <L label="Question (the strike goes where {strike} is)"><input className="adm-wide-input" value={d.question} onChange={(e) => patch({ question: e.target.value, questionEdited: true })} /></L>
          </div>
          <h3 className="adm-h3">Strikes</h3>
          <div className="adm-form">
            <L label="From"><input value={f.genFrom} onChange={set('genFrom')} placeholder="1.0" /></L>
            <L label="To"><input value={f.genTo} onChange={set('genTo')} placeholder="3.0" /></L>
            <L label="Step"><input value={f.genStep} onChange={set('genStep')} placeholder="0.5" /></L>
            <button type="button" className="adm-ghost" onClick={generate}>Generate rows</button>
          </div>
          {genError && <p className="adm-error" role="alert">{genError}</p>}
          <div className="adm-strikes">
            {d.listed.length > 0 && sortStrikes(d.listed).map((k) => (
              <div className="adm-strike-row locked" key={`l${k}`}><span className="adm-strike-k">{k}</span><span className="adm-muted adm-small">SX-{d.eventKey}-T{k}</span><span className="adm-muted adm-small">listed</span></div>
            ))}
            {f.strikes.map((r, i) => (
              <div className={d.rowProblems[i] && !d.rowProblems[i].startsWith('Already') ? 'adm-strike-row bad' : 'adm-strike-row'} key={r.id}>
                <input aria-label={`Strike ${i + 1}`} value={r.k} onChange={(e) => setRow(r.id, e.target.value)} placeholder="1.5" inputMode="decimal" />
                <span className="adm-muted adm-small">{r.k.trim() ? `SX-${d.eventKey || '…'}-T${r.k.trim()}` : ''}</span>
                <span className={d.rowProblems[i] ? (d.rowProblems[i].startsWith('Already') ? 'adm-muted adm-small' : 'adm-error adm-small') : 'adm-muted adm-small'}>{d.rowProblems[i] || (r.k.trim() ? d.question.replace(/\{strike\}/g, r.k.trim()) : '')}</span>
                <button type="button" className="adm-ghost" aria-label={`Remove strike ${i + 1}`} onClick={() => removeRow(r.id)}>✕</button>
              </div>
            ))}
            <button type="button" className="adm-ghost" onClick={addRow} disabled={f.strikes.length >= 200}>+ Add strike</button>
            <span className="adm-muted adm-small"> {d.typed.length} strike{d.typed.length === 1 ? '' : 's'} (limit 200). They are listed in ladder order.</span>
          </div>
        </>}
        {f.type !== 'binary' && <div className="adm-form">
          <L label="Future measures"><input value={f.underlying} onChange={set('underlying')} placeholder="US CPI YoY (%), December 2026" /></L>
          <L label="Display units per whole number"><select value={f.unitDivider} onChange={set('unitDivider')}>{[1, 10, 100, 1000, 10000].map((n) => <option key={n}>{n}</option>)}</select></L>
          <L label="Lowest price (display units)"><input value={f.bandMin} onChange={set('bandMin')} placeholder="0.01" /></L>
          <L label="Highest price (display units)"><input value={f.bandMax} onChange={set('bandMax')} placeholder="10" /></L>
          <L label="US$ per 1 display unit, per contract"><input value={f.usdPerUnit} onChange={set('usdPerUnit')} placeholder="100" /></L>
        </div>}
        {f.type !== 'binary' && f.usdPerUnit && f.unitDivider && scaled(f.usdPerUnit, 1_000_000) !== null && (
          <p className="adm-muted adm-small">A move of 1.00 is worth US${(Number(f.usdPerUnit)).toLocaleString('en-US')} per contract; one tick (0.{'0'.repeat(Math.max(0, String(f.unitDivider).length - 2))}1) is US${(Number(f.usdPerUnit) / Number(f.unitDivider)).toLocaleString('en-US', { maximumFractionDigits: 6 })}.</p>
        )}
        <div className="adm-form">
          <L label="Max order size"><input value={f.maxOrder} onChange={set('maxOrder')} /></L>
          <L label="Position limit per user"><input value={f.posLimit} onChange={set('posLimit')} /></L>
        </div>
      </section>
      <section className="adm-card">
        <h2>4. Check and list</h2>
        {problems.length > 0 && <ul className="adm-attn">{problems.slice(0, 6).map((p) => <li key={p} className="adm-sev-info">{p}</li>)}</ul>}
        {error && <p className="adm-error" role="alert">{error}</p>}
        <div className="adm-row">
          <button disabled={busy || !canWrite || problems.length > 0 || seriesTaken || reserved} onClick={check}>{busy ? 'Working…' : 'Check these contracts'}</button>
          {result && !hasErrors && toCreate > 0 && <>
            {needsAck && <label className="adm-check"><input type="checkbox" checked={anyway} onChange={(e) => setAnyway(e.target.checked)} /> List anyway, I read the {result.warnings} warning(s)</label>}
            <button disabled={busy || (needsAck && !anyway)} onClick={list}>List {toCreate} contract{toCreate === 1 ? '' : 's'}</button>
          </>}
        </div>
        {result && (
          <>
            {result.batch_findings.map((x, i) => <p key={i} className={x.severity === 'error' ? 'adm-error' : 'adm-muted'}>{x.message}</p>)}
            <table className="adm-table"><thead><tr><th>Ticker</th><th>Result</th><th>Notes</th></tr></thead><tbody>
              {result.reports.map((r) => (
                <tr key={r.ticker}><td>{r.ticker}</td>
                  <td>{r.outcome === 'create' ? 'Will be listed' : r.outcome === 'skip' ? 'Already exists, skipped' : 'Has errors'}{r.tick_value_micro ? `, tick = ${usdc(r.tick_value_micro)}` : ''}</td>
                  <td>{r.findings.map((x, i) => <div key={i} className={x.severity === 'error' ? 'adm-error' : 'adm-muted adm-small'}>{x.severity === 'error' ? '✕' : '!'} {x.message}</div>)}</td></tr>
              ))}
            </tbody></table>
            <button className="adm-ghost" onClick={() => setJson(!json)}>{json ? 'Hide' : 'Show'} the request</button>
            {json && <pre className="adm-pre">{JSON.stringify(body, null, 2)}</pre>}
          </>
        )}
        {done && <p role="status">Listed {done.created.length}: {done.created.join(', ') || 'nothing new'}{done.skipped.length ? ` (${done.skipped.length} already existed)` : ''}. They are now in the Contracts page.</p>}
      </section>
    </>
  )
}

function Audit({ token, onSignOut }) {
  const [f, setF] = useState({ operator: '', action: '', target_type: '', target_id: '', from: '', to: '' })
  const [cursor, setCursor] = useState({})
  const [history, setHistory] = useState([])
  const set = (k) => (e) => { setF({ ...f, [k]: e.target.value }); setCursor({}); setHistory([]) }
  const iso = (d) => (d ? new Date(`${d}T00:00:00Z`).toISOString() : '')
  const { data, error } = useList(token, '/admin/v1/audit', { ...f, from: iso(f.from), to: f.to ? new Date(new Date(`${f.to}T00:00:00Z`).getTime() + 86400000).toISOString() : '', limit: 50, ...cursor }, onSignOut)
  const items = data?.items
  const next = data?.next_before ? { before: data.next_before } : null
  const [open, setOpen] = useState(null)
  return (
    <>
      <h1 className="adm-h1">Audit log</h1>
      <p className="adm-muted adm-small">Everything operators did. Rows cannot be changed or deleted.</p>
      <div className="adm-filters">
        <input placeholder="Operator" value={f.operator} onChange={set('operator')} />
        <input placeholder="Action (e.g. operator.login)" value={f.action} onChange={set('action')} />
        <input placeholder="Target type" value={f.target_type} onChange={set('target_type')} />
        <input placeholder="Target id" value={f.target_id} onChange={set('target_id')} />
        <label className="adm-small">From <input type="date" value={f.from} onChange={set('from')} /></label>
        <label className="adm-small">To <input type="date" value={f.to} onChange={set('to')} /></label>
      </div>
      {error && <p className="adm-error" role="alert">{error}</p>}
      <section className="adm-card adm-scroll">
        <table className="adm-table adm-click"><thead><tr><th>When</th><th>Operator</th><th>Action</th><th>Target</th></tr></thead><tbody>
          {(items || []).map((a) => <tr key={a.audit_id} onClick={() => setOpen(a)}><td>{dt(a.created_at)}</td><td>{a.operator || '—'}</td><td>{a.action}</td><td>{a.target_type} {a.target_id}</td></tr>)}
          {items && items.length === 0 && <tr><td colSpan="4" className="adm-muted">No entries match.</td></tr>}
        </tbody></table>
      </section>
      <div className="adm-pager">
        <button className="adm-ghost" disabled={history.length === 0} onClick={() => { setCursor(history[history.length - 1]); setHistory(history.slice(0, -1)) }}>Newer</button>
        <button className="adm-ghost" disabled={!next} onClick={() => { setHistory([...history, cursor]); setCursor(next) }}>Older</button>
      </div>
      {open && <Detail title={`${open.action} by ${open.operator || 'nobody'}`} onClose={() => setOpen(null)}>
        <p className="adm-small adm-muted">{dt(open.created_at)} · {open.target_type} {open.target_id}</p>
        <pre className="adm-pre">{JSON.stringify(open.detail, null, 2)}</pre>
      </Detail>}
    </>
  )
}

function Group({ title, rows, children }) {
  return rows?.length ? <section className="adm-card"><h2>{title}</h2><table className="adm-table adm-click"><tbody>{rows.map(children)}</tbody></table></section> : null
}

function SearchResults({ token, q, onSignOut }) {
  const [state, setState] = useState({ q: null, data: null, error: '' })
  const [view, setView] = useState(null)
  useEffect(() => {
    let live = true
    api(`/admin/v1/search?${qstr({ q })}`, { token })
      .then((data) => live && setState({ q, data, error: '' }))
      .catch((err) => { if (err.status === 401) onSignOut(); else if (live) setState({ q, data: null, error: err.message }) })
    return () => { live = false }
  }, [token, q, onSignOut])
  if (view?.kind === 'user') return <UserProfile token={token} userId={view.id} onBack={() => setView(null)} onSignOut={onSignOut} />
  if (view?.kind === 'contract') return <ContractDetail token={token} ticker={view.id} onBack={() => setView(null)} onSignOut={onSignOut} />
  const d = state.q === q ? state.data : null
  const none = d && ['users', 'contracts', 'events', 'orders', 'fills', 'api_keys'].every((k) => d[k].length === 0)
  return (
    <>
      <h1 className="adm-h1">Search: {q}</h1>
      {state.error && <p className="adm-error" role="alert">{state.error}</p>}
      {!d && !state.error && <p className="adm-muted">Searching…</p>}
      {none && <p className="adm-muted">Nothing found. Orders and fills need the exact id.</p>}
      {d && <>
        <Group title="Users" rows={d.users}>{(u) => <tr key={u.user_id} onClick={() => setView({ kind: 'user', id: u.user_id })}><td>{u.user_id}</td><td>{u.email}</td></tr>}</Group>
        <Group title="Contracts" rows={d.contracts}>{(c) => <tr key={c.ticker} onClick={() => setView({ kind: 'contract', id: c.ticker })}><td>{c.ticker}</td><td>{c.question}</td><td>{c.kind}</td><td>{c.state}</td></tr>}</Group>
        <Group title="Events" rows={d.events}>{(e) => <tr key={e.event_ticker}><td>{e.event_ticker}</td><td>{e.title}</td><td>{e.series_ticker}</td></tr>}</Group>
        <Group title="Orders" rows={d.orders}>{(o) => <tr key={o.order_id} onClick={() => setView({ kind: 'order', id: o.order_id })}><td>{o.order_id}</td><td>{o.user_id}</td><td>{o.ticker}</td><td>{o.status}</td></tr>}</Group>
        <Group title="Fills" rows={d.fills}>{(x) => <tr key={x.fill_id} onClick={() => setView({ kind: 'order', id: x.taker_order_id })}><td>{x.fill_id}</td><td>{x.ticker}</td><td>{num(x.count)} @ {x.price_ticks}</td><td className="adm-small adm-muted">opens taker order</td></tr>}</Group>
        <Group title="API keys" rows={d.api_keys}>{(k) => <tr key={k.key_prefix} onClick={() => setView({ kind: 'user', id: k.user_id })}><td>{k.key_prefix}…</td><td>{k.name}</td><td>{k.user_id}</td><td>{k.revoked ? 'revoked' : 'active'}</td></tr>}</Group>
      </>}
      {view?.kind === 'order' && <OrderDetail token={token} orderId={view.id} onClose={() => setView(null)} />}
    </>
  )
}

const PAGES = [['overview', 'Overview'], ['analytics', 'Analytics'], ['contracts', 'Contracts'], ['create', 'Create contracts'], ['comms', 'Comms'], ['orders', 'Orders and trades'], ['users', 'Users'], ['ledger', 'Ledger'], ['settlements', 'Settlements'], ['audit', 'Audit log'], ['health', 'System health']]


function Feed({ token, onSignOut }) {
  const [items, setItems] = useState(null)
  useEffect(() => {
    let live = true
    const load = () => api('/admin/v1/activity?limit=40', { token }).then((r) => live && setItems(r.items)).catch((err) => { if (err.status === 401) onSignOut() })
    load()
    const t = setInterval(load, REFRESH_MS)
    return () => { live = false; clearInterval(t) }
  }, [token, onSignOut])
  return (
    <section className="adm-card adm-scroll">
      <h2>Latest activity</h2>
      <table className="adm-table"><tbody>
        {(items || []).map((i, k) => <tr key={k}><td className="adm-small adm-muted">{ago(i.at)}</td><td><span className="adm-pill">{i.kind}</span></td><td className="adm-small">{i.text}</td></tr>)}
      </tbody></table>
    </section>
  )
}

function Dashboard({ token, operator, onSignOut }) {
  const [data, setData] = useState(null)
  const [error, setError] = useState('')
  const [internal, setInternal] = useState(false)
  const [page, setPage] = useState(() => { const h = window.location.hash.slice(1); return PAGES.some(([k]) => k === h) ? h : 'overview' })
  const go = (k) => { setPage(k); window.history.replaceState(null, "", `#${k}`) }
  const [query, setQuery] = useState('')
  const [searching, setSearching] = useState('')
  const [passwordOpen, setPasswordOpen] = useState(false)
  const [twoFactorOpen, setTwoFactorOpen] = useState(false)
  const [twoFactorOn, setTwoFactorOn] = useState(!!operator?.totp_enabled)

  const load = useCallback(async () => {
    try {
      setData(await api(`/admin/v1/overview?include_internal=${internal}`, { token }))
      setError('')
    } catch (err) {
      if (err.status === 401) return onSignOut()
      setError(err.message)
    }
  }, [token, internal, onSignOut])

  useEffect(() => {
    if (page !== 'overview') return undefined
    const first = setTimeout(load, 0)
    const timer = setInterval(load, REFRESH_MS)
    return () => { clearTimeout(first); clearInterval(timer) }
  }, [load, page])

  const ex = data?.exchange
  const states = data?.contracts?.by_state || {}

  return (
    <div className="adm">
      <header className="adm-bar">
        <Brand />
        <div className="adm-actions">
          <form onSubmit={(e) => { e.preventDefault(); if (query.trim().length >= 2) setSearching(query.trim()) }}>
            <input className="adm-search" placeholder="Search user, contract, order id…" value={query} onChange={(e) => { setQuery(e.target.value); if (!e.target.value) setSearching('') }} />
          </form>
          <span className="adm-who">{operator?.username} ({operator?.role})</span>
          <label className="adm-check">
            <input type="checkbox" checked={internal} onChange={(e) => setInternal(e.target.checked)} /> Include bots and test accounts
          </label>
          <button className="adm-ghost" onClick={() => setTwoFactorOpen(true)}>Two-factor: {twoFactorOn ? 'on' : 'off'}</button>
          <button className="adm-ghost" onClick={() => setPasswordOpen(true)}>Change password</button>
          <button className="adm-ghost" onClick={onSignOut}>Sign out</button>
        </div>
      </header>
      <div className="adm-layout">
      <nav className="adm-side">
        {PAGES.map(([k, label]) => <button key={k} className={k === page && !searching ? 'on' : ''} onClick={() => { setSearching(''); setQuery(''); go(k) }}>{label}</button>)}
      </nav>
      <main className="adm-page">
      {searching && <SearchResults token={token} q={searching} onSignOut={onSignOut} />}
      {!searching && <>
      {page === 'analytics' && <Analytics token={token} onSignOut={onSignOut} />}
      {page === 'orders' && <Orders token={token} onSignOut={onSignOut} />}
      {page === 'ledger' && <Ledger token={token} onSignOut={onSignOut} />}
      {page === 'settlements' && <Settlements token={token} onSignOut={onSignOut} />}
      {page === 'contracts' && <Contracts token={token} onSignOut={onSignOut} />}
      {page === 'users' && <Users token={token} onSignOut={onSignOut} />}
      {page === 'create' && <CreateContracts token={token} operator={operator} onSignOut={onSignOut} />}
      {page === 'comms' && <Comms token={token} operator={operator} onSignOut={onSignOut} api={api} base={ADMIN_API} />}
      {page === 'audit' && <Audit token={token} onSignOut={onSignOut} />}
      {page === 'health' && <Health token={token} onSignOut={onSignOut} />}
      {page === 'overview' && error && <p className="adm-error" role="alert">{error}</p>}
      {page === 'overview' && !data && !error && <p className="adm-muted">Loading…</p>}

      {page === 'overview' && data && (
        <>
          <section className="adm-grid">
            <Tile label="Exchange" value={ex ? ex.mode : '—'} sub={ex?.in_maintenance ? 'In maintenance window' : ex?.message || undefined} />
            <Tile label="Users" value={num(data.users.total)} sub={`+${num(data.users.new_24h)} today, +${num(data.users.new_7d)} this week${data.users.suspended ? `, ${data.users.suspended} suspended` : ''}`} />
            <Tile label="API users (48h)" value={num(data.users.active_visitors_48h)} />
            <Tile label="Volume (24h)" value={usdc(data.activity_24h.volume_micro_usdc)} sub={`${num(data.activity_24h.fills)} fills, ${num(data.activity_24h.active_traders)} traders`} />
            <Tile label="Volume (7d)" value={usdc(data.activity_7d.volume_micro_usdc)} sub={`${num(data.activity_7d.fills)} fills, ${num(data.activity_7d.active_traders)} traders`} />
            <Tile label="Fees (24h)" value={usdc(data.activity_24h.fees_micro_usdc)} sub={`7d: ${usdc(data.activity_7d.fees_micro_usdc)}`} />
            <Tile label="Resting orders" value={num(data.open_orders)} />
            <Tile label="User cash" value={usdc(data.funds.cash_micro_usdc)} sub={`${usdc(data.funds.held_micro_usdc)} held, ${num(data.funds.accounts)} accounts`} />
            <Tile label="Open contracts" value={num(states.OPEN || 0)} sub={Object.entries(states).filter(([k]) => k !== 'OPEN').map(([k, v]) => `${v} ${k.toLowerCase()}`).join(', ')} />
          </section>

          <section className="adm-card">
            <h2>Needs attention</h2>
            {data.attention.length === 0 ? (
              <p className="adm-muted">Nothing needs attention.</p>
            ) : (
              <ul className="adm-attn">
                {data.attention.map((a) => (
                  <li key={a.code} className={`adm-sev-${a.severity}`}>
                    <strong>{a.count}</strong> {a.message}{' '}
                    {a.link && a.link !== 'overview' && <button className="adm-link" onClick={() => go(a.link)}>View</button>}
                  </li>
                ))}
              </ul>
            )}
          </section>
          <Feed token={token} onSignOut={onSignOut} />
          <p className="adm-muted adm-small adm-updated">Updated {new Date(data.generated_at).toLocaleTimeString()}; refreshes every {REFRESH_MS / 1000}s.</p>
        </>
      )}
      </>}
      </main>
      </div>
      {twoFactorOpen && <TwoFactorDialog token={token} enabled={twoFactorOn} onChanged={setTwoFactorOn} onClose={() => setTwoFactorOpen(false)} />}
      {passwordOpen && <PasswordDialog token={token} onClose={() => setPasswordOpen(false)} />}
    </div>
  )
}

export default function AdminApp() {
  const [session, setSession] = useState(null)
  const [checking, setChecking] = useState(() => !!storage.get())

  useEffect(() => {
    const meta = document.createElement('meta')
    meta.name = 'robots'
    meta.content = 'noindex'
    document.head.appendChild(meta)
    document.title = 'SarvaEX Admin'
    return () => meta.remove()
  }, [])

  useEffect(() => {
    const token = storage.get()
    if (!token) return
    api('/admin/v1/auth/me', { token })
      .then((d) => setSession({ token, operator: d.operator }))
      .catch(() => storage.clear())
      .finally(() => setChecking(false))
  }, [])

  const signOut = useCallback(() => { storage.clear(); setSession(null) }, [])

  if (checking) return <main className="adm adm-center"><p className="adm-muted">Loading…</p></main>
  if (!session) return <Login onSignedIn={(token, operator) => setSession({ token, operator })} />
  return <Dashboard token={session.token} operator={session.operator} onSignOut={signOut} />
}
