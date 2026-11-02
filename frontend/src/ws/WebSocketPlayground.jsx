import { useEffect, useMemo, useRef, useState } from 'react'
import { ArrowDownLeft, ArrowUpRight, ChevronDown, ChevronRight, LockKeyhole, Play, Plug, Trash2, Wifi, WifiOff } from 'lucide-react'
import spec from './spec.generated.json'
import { buildPayload, controlFor, findServer, frameLabel, initialValues, preview, receiveMessages, sendMessages, splitUrl, typeTag, validate } from './specModel.js'
import { useWsPlayground } from './useWsPlayground.js'
import JsonView from './JsonView.jsx'

/**
 * Props
 *  - defaultServerKey: 'production' | 'local' (picked from the docs base URL)
 *  - localUrl: optional override for the local server URL (derived from VITE_API_BASE_URL)
 *  - credentialMode / credential: the docs console credential ('bearer' | 'apikey')
 */
export default function WebSocketPlayground({ defaultServerKey = 'production', localUrl, credentialMode = 'apikey', credential = '' }) {
  const servers = useMemo(() => spec.servers.map((s) => (s.key === 'local' && localUrl ? { ...s, url: localUrl } : s)), [localUrl])
  const [serverKey, setServerKey] = useState(() => (servers.some((s) => s.key === defaultServerKey) ? defaultServerKey : servers[0].key))
  const server = findServer({ servers }, serverKey)
  const [authenticate, setAuthenticate] = useState(false)
  const [openKey, setOpenKey] = useState(null)
  const [values, setValues] = useState(() => Object.fromEntries(sendMessages(spec).map((m) => [m.key, initialValues(m)])))
  const [touched, setTouched] = useState({})
  const pg = useWsPlayground()

  const connected = pg.status === 'connected'
  const { origin, path } = splitUrl(server.url)
  const hasCredential = credential.trim() !== ''

  const onConnect = () => {
    const auth = authenticate && hasCredential ? (credentialMode === 'bearer' ? { token: credential.trim() } : { api_key: credential.trim() }) : null
    pg.connect(server.url, auth)
  }

  const setField = (messageKey, field, value) => {
    setValues((current) => ({ ...current, [messageKey]: { ...current[messageKey], [field]: value } }))
  }
  const sendMessage = (message) => {
    const current = values[message.key]
    const errors = validate(message, current)
    setTouched((t) => ({ ...t, [message.key]: true }))
    if (Object.keys(errors).length) return
    pg.send(buildPayload(message, current))
  }

  return (
    <div className="ws-pg">
      <header className="ws-pg-header">
        <label className="ws-pg-server">
          <span className="api-method ws">WSS</span>
          <select value={serverKey} onChange={(event) => { if (!connected) setServerKey(event.target.value) }} disabled={connected} aria-label="Server">
            {servers.map((s) => <option key={s.key} value={s.key}>{s.title}</option>)}
          </select>
        </label>
        <div className="ws-pg-url" title={server.summary}><code><span>{origin}</span><b>{path}</b></code></div>
        {connected || pg.status === 'connecting'
          ? <button type="button" className="ws-pg-disconnect" onClick={pg.disconnect}><WifiOff size={13} /> Disconnect</button>
          : <button type="button" className="ws-pg-connect" onClick={onConnect}><Play size={12} /> Connect</button>}
      </header>

      <div className="ws-pg-auth">
        <label className={`ws-pg-check ${hasCredential ? '' : 'disabled'}`}>
          <input type="checkbox" checked={authenticate && hasCredential} disabled={!hasCredential || connected} onChange={(event) => setAuthenticate(event.target.checked)} />
          <LockKeyhole size={12} />
          <span>Authenticate on connect with the console {credentialMode === 'bearer' ? 'Bearer token' : 'API key'} (sends <code>op: auth</code>; needed for <code>private</code>)</span>
        </label>
        {!hasCredential ? <small>Enter a credential in any authenticated REST route's console to enable this. Nothing is stored.</small> : null}
        {pg.authState !== 'none' ? <span className={`ws-pg-authstate ${pg.authState}`}>{pg.authState === 'pending' ? 'authenticating…' : pg.authState === 'ok' ? 'authenticated' : 'auth failed'}</span> : null}
      </div>

      {pg.error ? <div className="ws-pg-error">{pg.error}</div> : null}

      <div className="ws-pg-columns">
        <section className="ws-pg-send">
          <div className="ws-pg-section-head">
            <div><h3>{spec.channel.title}</h3><p>{spec.channel.description}</p></div>
            <span className="ws-pg-count">{sendMessages(spec).length} operations</span>
          </div>
          {sendMessages(spec).map((message) => (
            <MessageAccordion
              key={message.key}
              message={message}
              open={openKey === message.key}
              onToggle={() => setOpenKey(openKey === message.key ? null : message.key)}
              values={values[message.key]}
              errors={touched[message.key] ? validate(message, values[message.key]) : {}}
              onChange={(field, value) => setField(message.key, field, value)}
              onSend={() => sendMessage(message)}
              canSend={connected}
            />
          ))}
        </section>

        <section className="ws-pg-messages">
          <div className="ws-pg-section-head">
            <div><h3>Messages</h3><p>{connected ? `${pg.log.length} in this session` : 'Everything this server can send or receive'}</p></div>
            <div className="ws-pg-status-row">
              <span className={`ws-pg-pill ${pg.status}`}>{pg.status === 'connected' ? <Wifi size={11} /> : <Plug size={11} />} {pg.status.toUpperCase()}</span>
              {pg.log.length ? <button type="button" className="ws-pg-clear" onClick={pg.clear} title="Clear log"><Trash2 size={12} /> Clear</button> : null}
            </div>
          </div>
          {pg.status === 'disconnected' && pg.log.length === 0 ? <Catalog /> : <LiveLog log={pg.log} onToggle={pg.toggle} />}
        </section>
      </div>
    </div>
  )
}

function MessageAccordion({ message, open, onToggle, values, errors, onChange, onSend, canSend }) {
  const [showProps, setShowProps] = useState(false)
  const hasErrors = Object.keys(errors).length > 0
  return (
    <div className={`ws-pg-item ${open ? 'open' : ''}`}>
      <button type="button" className="ws-pg-item-head" onClick={onToggle} aria-expanded={open}>
        {open ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
        <ArrowUpRight size={13} className="ws-pg-dir send" />
        <strong>{message.name}</strong>
        <span className="ws-pg-tag">type: object</span>
        {message.private ? <span className="ws-pg-private"><LockKeyhole size={10} /> auth</span> : null}
        <em>{message.summary}</em>
      </button>
      {!open ? (
        <div className="ws-pg-item-collapsed">
          <button type="button" className="ws-pg-props-toggle" onClick={() => setShowProps((s) => !s)}>{showProps ? 'hide' : 'show'} {message.fields.length} properties</button>
          {showProps ? <ul className="ws-pg-props">{message.fields.map((f) => <li key={f.name}><code>{f.name}</code><span>{typeTag(f)}</span>{f.required ? <b>required</b> : null}</li>)}</ul> : null}
        </div>
      ) : (
        <div className="ws-pg-form">
          {message.description ? <p className="ws-pg-item-desc">{message.description}</p> : null}
          {message.fields.map((field) => <FieldRow key={field.name} field={field} value={values[field.name]} error={errors[field.name]} onChange={(v) => onChange(field.name, v)} />)}
          <div className="ws-pg-form-foot">
            {!canSend ? <small>Connect to send</small> : hasErrors ? <small className="err">Fix the highlighted fields</small> : <small>Sends <code>{JSON.stringify(safePayload(message, values))}</code></small>}
            <button type="button" className="ws-pg-send-btn" disabled={!canSend} onClick={onSend}><Play size={11} /> Send message</button>
          </div>
        </div>
      )}
    </div>
  )
}

function safePayload(message, values) {
  try {
    const payload = buildPayload(message, values)
    for (const key of ['token', 'api_key']) if (key in payload) payload[key] = '•••'
    return payload
  } catch {
    return {}
  }
}

function FieldRow({ field, value, error, onChange }) {
  const control = controlFor(field)
  const id = `ws-field-${field.name}`
  return (
    <div className={`ws-pg-field ${error ? 'has-error' : ''}`}>
      <div className="ws-pg-field-meta">
        <label htmlFor={id}><code>{field.name}</code></label>
        <span className="ws-pg-type">{typeTag(field)}</span>
        {field.required ? <b className="ws-pg-required">required</b> : null}
        {field.description ? <p>{field.description}</p> : null}
        {error ? <p className="ws-pg-field-error">{error}</p> : null}
      </div>
      <div className="ws-pg-field-input">
        {control === 'fixed' ? <input id={id} value={value} readOnly /> : null}
        {control === 'select' ? (
          <select id={id} value={value} onChange={(e) => onChange(e.target.value)}>
            <option value="">select {field.name}</option>
            {field.enum.map((option) => <option key={String(option)} value={String(option)}>{String(option)}</option>)}
          </select>
        ) : null}
        {control === 'text' ? <input id={id} type={field.format === 'password' ? 'password' : 'text'} value={value} placeholder={field.examples?.[0] ? `e.g. ${field.examples[0]}` : `enter ${field.name}`} autoComplete="off" spellCheck="false" onChange={(e) => onChange(e.target.value)} /> : null}
        {control === 'number' ? <input id={id} type="number" value={value} placeholder={`enter ${field.name}`} onChange={(e) => onChange(e.target.value)} /> : null}
        {control === 'toggle' ? <label className="ws-pg-toggle"><input id={id} type="checkbox" checked={value === 'true'} onChange={(e) => onChange(e.target.checked ? 'true' : '')} /><span>{value === 'true' ? 'true' : 'false'}</span></label> : null}
        {control === 'json' ? <textarea id={id} value={value} placeholder={`JSON for ${field.name}`} spellCheck="false" onChange={(e) => onChange(e.target.value)} /> : null}
      </div>
    </div>
  )
}

function Catalog() {
  const sends = sendMessages(spec)
  const receives = receiveMessages(spec)
  return (
    <div className="ws-pg-catalog">
      <div className="ws-pg-catalog-group"><span>Client sends</span>{sends.map((m) => <div key={m.key} className="ws-pg-catalog-row"><ArrowUpRight size={13} className="ws-pg-dir send" /><code>{m.name}</code><em>{m.summary}</em>{m.private ? <LockKeyhole size={11} className="ws-pg-lock" /> : null}</div>)}</div>
      <div className="ws-pg-catalog-group"><span>Server sends</span>{receives.map((m) => <div key={m.key} className="ws-pg-catalog-row"><ArrowDownLeft size={13} className="ws-pg-dir recv" /><code>{m.name}</code><em>{m.summary}</em>{m.private ? <LockKeyhole size={11} className="ws-pg-lock" /> : null}</div>)}</div>
      <p className="ws-pg-catalog-hint">Connect, then expand an operation on the left to send it. Market data is public; <code>private</code> needs the authenticate box ticked.</p>
    </div>
  )
}

function LiveLog({ log, onToggle }) {
  const ref = useRef(null)
  const stickRef = useRef(true)
  useEffect(() => {
    const el = ref.current
    if (el && stickRef.current) el.scrollTop = el.scrollHeight
  }, [log])
  const onScroll = () => {
    const el = ref.current
    if (!el) return
    stickRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24
  }
  if (!log.length) return <div className="ws-pg-empty">Waiting for the server's <code>connected</code> frame…</div>
  return (
    <div className="ws-pg-log" ref={ref} onScroll={onScroll}>
      {log.map((entry) => (
        <div key={entry.id} className={`ws-pg-row ${entry.direction} ${entry.expanded ? 'open' : ''} ${entry.json?.type === 'error' ? 'is-error' : ''}`}>
          <button type="button" className="ws-pg-row-head" onClick={() => onToggle(entry.id)} aria-expanded={entry.expanded}>
            {entry.direction === 'out' ? <ArrowUpRight size={13} className="ws-pg-dir send" /> : <ArrowDownLeft size={13} className="ws-pg-dir recv" />}
            <span className="ws-pg-row-label">{entry.direction === 'out' ? 'sent' : frameLabel(entry.json)}</span>
            <span className="ws-pg-row-preview">{preview(entry.json, entry.raw)}</span>
            <time dateTime={new Date(entry.at).toISOString()}>{new Date(entry.at).toLocaleTimeString([], { hour12: false })}</time>
          </button>
          {entry.expanded ? <JsonView value={entry.json} raw={entry.raw} /> : null}
        </div>
      ))}
    </div>
  )
}
