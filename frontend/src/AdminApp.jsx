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
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)

  const submit = async (e) => {
    e.preventDefault()
    setBusy(true)
    setError('')
    try {
      const data = await api('/admin/v1/auth/login', { method: 'POST', body: { username, password } })
      storage.set(data.token)
      onSignedIn(data.token, data.operator)
    } catch (err) {
      setError(err.message)
      setPassword('')
    } finally {
      setBusy(false)
    }
  }

  return (
    <main className="adm adm-center">
      <form className="adm-card adm-login" onSubmit={submit}>
        <Brand />
        <p className="adm-muted">Operators only.</p>
        <label>Username
          <input value={username} onChange={(e) => setUsername(e.target.value)} autoComplete="username" autoFocus required />
        </label>
        <label>Password
          <input type="password" value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="current-password" required />
        </label>
        {error && <p className="adm-error" role="alert">{error}</p>}
        <button type="submit" disabled={busy}>{busy ? 'Signing in…' : 'Sign in'}</button>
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

function Tile({ label, value, sub }) {
  return (
    <div className="adm-card adm-tile">
      <div className="adm-muted">{label}</div>
      <div className="adm-big">{value}</div>
      {sub && <div className="adm-muted adm-small">{sub}</div>}
    </div>
  )
}

function Dashboard({ token, operator, onSignOut }) {
  const [data, setData] = useState(null)
  const [error, setError] = useState('')
  const [internal, setInternal] = useState(false)
  const [passwordOpen, setPasswordOpen] = useState(false)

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
    const first = setTimeout(load, 0)
    const timer = setInterval(load, REFRESH_MS)
    return () => { clearTimeout(first); clearInterval(timer) }
  }, [load])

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
          <button className="adm-ghost" onClick={() => setPasswordOpen(true)}>Change password</button>
          <button className="adm-ghost" onClick={onSignOut}>Sign out</button>
        </div>
      </header>
      <main className="adm-page">
      {error && <p className="adm-error" role="alert">{error}</p>}
      {!data && !error && <p className="adm-muted">Loading…</p>}

      {data && (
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
