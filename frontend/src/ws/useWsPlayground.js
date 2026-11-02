import { useCallback, useEffect, useRef, useState } from 'react'
import { LOG_CAP, appendLog, redact } from './specModel.js'

let counter = 0
const nextId = () => (globalThis.crypto?.randomUUID ? globalThis.crypto.randomUUID() : `log-${Date.now()}-${(counter += 1)}`)

/**
 * Owns one browser WebSocket and the message log.
 *
 * status: 'disconnected' | 'connecting' | 'connected' | 'error'
 * log:    [{ id, direction: 'out' | 'in', at, raw, json, label, expanded }]
 *
 * `authenticate` (optional) is `{ token }` or `{ api_key }`; when set, the hook sends the
 * `auth` op right after the server's `connected` frame. Secrets are redacted in the log.
 */
export function useWsPlayground() {
  const wsRef = useRef(null)
  const authRef = useRef(null)
  const [status, setStatus] = useState('disconnected')
  const [log, setLog] = useState([])
  const [error, setError] = useState('')
  const [authState, setAuthState] = useState('none') // none | pending | ok | failed

  const push = useCallback((direction, raw) => {
    let json
    try {
      json = JSON.parse(raw)
    } catch {
      json = undefined
    }
    const visible = json === undefined ? raw : JSON.stringify(redact(json))
    setLog((current) => appendLog(current, { id: nextId(), direction, at: Date.now(), raw: visible, json: json === undefined ? undefined : redact(json), expanded: false }, LOG_CAP))
    return json
  }, [])

  const sendRaw = useCallback((payload) => {
    const ws = wsRef.current
    if (!ws || ws.readyState !== WebSocket.OPEN) return false
    const raw = JSON.stringify(payload)
    ws.send(raw)
    push('out', raw)
    return true
  }, [push])

  const disconnect = useCallback(() => {
    const ws = wsRef.current
    wsRef.current = null
    if (ws) {
      ws.onopen = ws.onmessage = ws.onerror = ws.onclose = null
      try {
        ws.close(1000, 'client disconnect')
      } catch {
        /* already closed */
      }
    }
    setStatus('disconnected')
    setAuthState('none')
  }, [])

  const connect = useCallback((url, authenticate) => {
    disconnect()
    setError('')
    setLog([])
    setStatus('connecting')
    authRef.current = authenticate || null
    setAuthState(authenticate ? 'pending' : 'none')
    let ws
    try {
      ws = new WebSocket(url)
    } catch (err) {
      setStatus('error')
      setError(`Could not open socket: ${err.message}`)
      return
    }
    wsRef.current = ws
    ws.onopen = () => setStatus('connected')
    ws.onmessage = (event) => {
      const data = typeof event.data === 'string' ? event.data : '[binary frame]'
      const json = push('in', data)
      if (json === undefined && data !== '[binary frame]') setError('Server sent a frame that is not valid JSON')
      if (json && json.type === 'connected' && authRef.current) {
        const auth = authRef.current
        authRef.current = null
        sendRaw({ op: 'auth', ...auth })
      }
      if (json && json.type === 'authenticated') setAuthState('ok')
      if (json && json.type === 'error' && json.code === 'UNAUTHENTICATED') setAuthState('failed')
    }
    ws.onerror = () => {
      setStatus('error')
      setError('Connection failed. Check the server URL, your network, or whether the gateway is reachable from the browser.')
    }
    ws.onclose = (event) => {
      if (wsRef.current === ws) wsRef.current = null
      setStatus((current) => (current === 'error' ? 'error' : 'disconnected'))
      setAuthState('none')
      if (event.code !== 1000) setError((current) => current || `Socket closed by server (code ${event.code}${event.reason ? `: ${event.reason}` : ''})`)
    }
  }, [disconnect, push, sendRaw])

  const clear = useCallback(() => setLog([]), [])
  const toggle = useCallback((id) => setLog((current) => current.map((entry) => (entry.id === id ? { ...entry, expanded: !entry.expanded } : entry))), [])

  // Close on unmount and when the tab is being unloaded.
  useEffect(() => {
    const onUnload = () => wsRef.current?.close()
    window.addEventListener('beforeunload', onUnload)
    return () => {
      window.removeEventListener('beforeunload', onUnload)
      wsRef.current?.close()
      wsRef.current = null
    }
  }, [])

  return { status, log, error, authState, connect, disconnect, send: sendRaw, clear, toggle }
}
