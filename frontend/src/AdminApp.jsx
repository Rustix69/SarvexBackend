import { useCallback, useEffect, useState } from 'react'
import './AdminApp.css'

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

const PAGES = [['overview', 'Overview'], ['contracts', 'Contracts'], ['users', 'Users'], ['health', 'System health']]

function Dashboard({ token, operator, onSignOut }) {
  const [data, setData] = useState(null)
  const [error, setError] = useState('')
  const [internal, setInternal] = useState(false)
  const [page, setPage] = useState(() => { const h = window.location.hash.slice(1); return PAGES.some(([k]) => k === h) ? h : 'overview' })
  const go = (k) => { setPage(k); window.history.replaceState(null, "", `#${k}`) }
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
        {PAGES.map(([k, label]) => <button key={k} className={k === page ? 'on' : ''} onClick={() => go(k)}>{label}</button>)}
      </nav>
      <main className="adm-page">
      {page === 'contracts' && <Contracts token={token} onSignOut={onSignOut} />}
      {page === 'users' && <Users token={token} onSignOut={onSignOut} />}
      {page === 'health' && <Health token={token} onSignOut={onSignOut} />}
      {page === 'overview' && error && <p className="adm-error" role="alert">{error}</p>}
      {page === 'overview' && !data && !error && <p className="adm-muted">Loading…</p>}

      {page === 'overview' && data && (
        <>
          <section className="adm-grid">
            <Tile label="Exchange" value={ex ? ex.mode : '—'} sub={ex?.in_maintenance ? 'In maintenance window' : ex?.message || undefined} />
            <Tile label="Users" value={num(data.users.total)} sub={`+${num(data.users.new_24h)} today, +${num(data.users.new_7d)} this week`} />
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
                    <strong>{a.count}</strong> {a.message}
                  </li>
                ))}
              </ul>
            )}
          </section>
          <p className="adm-muted adm-small adm-updated">Updated {new Date(data.generated_at).toLocaleTimeString()}; refreshes every {REFRESH_MS / 1000}s.</p>
        </>
      )}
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
