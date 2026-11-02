// Renders pretty-printed JSON with token classes: key, string, number, boolean, null, punct.
const TOKEN = /("(?:\\.|[^"\\])*")(\s*:)?|(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)|\b(true|false)\b|\b(null)\b|([{}[\],])/g

function tokenizeJson(text) {
  const out = []
  let last = 0
  for (const match of text.matchAll(TOKEN)) {
    if (match.index > last) out.push({ cls: 'ws', text: text.slice(last, match.index) })
    if (match[1] !== undefined) {
      if (match[2] !== undefined) {
        out.push({ cls: 'key', text: match[1] })
        out.push({ cls: 'punct', text: match[2] })
      } else {
        out.push({ cls: 'string', text: match[1] })
      }
    } else if (match[3] !== undefined) out.push({ cls: 'number', text: match[3] })
    else if (match[4] !== undefined) out.push({ cls: 'boolean', text: match[4] })
    else if (match[5] !== undefined) out.push({ cls: 'null', text: match[5] })
    else if (match[6] !== undefined) out.push({ cls: 'punct', text: match[6] })
    last = match.index + match[0].length
  }
  if (last < text.length) out.push({ cls: 'ws', text: text.slice(last) })
  return out
}

export default function JsonView({ value, raw }) {
  const text = value === undefined ? String(raw ?? '') : JSON.stringify(value, null, 2)
  return (
    <pre className="ws-json">
      {tokenizeJson(text).map((token, index) => (token.cls === 'ws' ? token.text : <span key={index} className={`ws-json-${token.cls}`}>{token.text}</span>))}
    </pre>
  )
}
