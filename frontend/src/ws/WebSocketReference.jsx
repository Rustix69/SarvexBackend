import { ArrowDownLeft, ArrowUpRight, LockKeyhole } from 'lucide-react'
import spec from './spec.generated.json'
import { receiveMessages, sendMessages, typeTag } from './specModel.js'
import JsonView from './JsonView.jsx'

export default function WebSocketReference({ onOpenPlayground }) {
  return (
    <div className="api-guide-content ws-ref">
      <p>{spec.info.description.split('\n\n')[0]}</p>
      <div className="api-guide-block">
        <h3>Servers</h3>
        <div className="ws-ref-servers">
          {spec.servers.map((s) => <div key={s.key}><span className="api-method ws">{s.protocol.toUpperCase()}</span><code>{s.url}</code><em>{s.summary}</em></div>)}
        </div>
      </div>
      <div className="api-guide-block">
        <h3>Session flow</h3>
        <pre>{'1. open the socket                    ← {"type":"connected","authenticated":false}\n2. (optional) {"op":"auth","token":"<jwt>"}   ← {"type":"authenticated","user_id":"…"}\n3. {"op":"subscribe","channel":"market","ticker":"SX-…"}\n                                       ← subscribed → market_book_snapshot → market_book_delta* / market_trade*\n4. {"op":"unsubscribe", …}             ← unsubscribed\n5. apply a delta only when book_seq == last_book_seq + 1; otherwise resubscribe for a fresh snapshot'}</pre>
      </div>
      {onOpenPlayground ? <button type="button" className="api-run-button ws-ref-open" onClick={onOpenPlayground}>Try it in the WebSocket Playground →</button> : null}

      <Section title="Client → server" icon={<ArrowUpRight size={13} className="ws-pg-dir send" />} messages={sendMessages(spec)} />
      <Section title="Server → client" icon={<ArrowDownLeft size={13} className="ws-pg-dir recv" />} messages={receiveMessages(spec)} />
    </div>
  )
}

function Section({ title, icon, messages }) {
  return (
    <div className="ws-ref-section">
      <div className="api-section-title"><span>{title}</span><span className="api-muted">{messages.length} messages</span></div>
      {messages.map((m) => (
        <div className="ws-ref-message" key={m.key} id={`ws-msg-${m.key}`}>
          <div className="ws-ref-message-head">{icon}<code>{m.name}</code>{m.private ? <span className="ws-pg-private"><LockKeyhole size={10} /> auth</span> : null}<em>{m.summary}</em></div>
          {m.description ? <p>{m.description}</p> : null}
          <div className="api-field-table">
            {m.fields.map((f) => (
              <div className="api-field-row" key={f.name}>
                <div><code>{f.name}</code>{f.required ? <b>required</b> : null}</div>
                <span>{typeTag(f)}{f.enum && f.enum.length > 1 ? ` · ${f.enum.join(' | ')}` : f.enum?.length === 1 ? ` · ${f.enum[0]}` : ''}</span>
                <p>{f.description}</p>
              </div>
            ))}
          </div>
          {m.example ? <div className="api-response-example"><div className="api-section-title"><span>Example</span><span className="api-muted">{m.direction === 'send' ? 'client sends' : 'server sends'}</span></div><JsonView value={m.example} /></div> : null}
        </div>
      ))}
    </div>
  )
}
