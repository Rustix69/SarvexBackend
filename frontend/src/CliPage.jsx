import { useState } from 'react'
import { Check, Copy, TerminalSquare } from 'lucide-react'

const INSTALL = 'cargo install --path cli/sarvaex-cli/crates/sarvaex-cli'

const QUICK_START = [
  ['Sign in and create a scoped API key for this machine', 'sarvaex auth login'],
  ['List open binary markets (expired ones are hidden)', 'sarvaex markets list --kind binary'],
  ['Read the Yes and No book', 'sarvaex markets book SX-FEDDEC-26OCT-H25'],
  ['Check an order without sending it', 'sarvaex orders place SX-FEDDEC-26OCT-H25 --side yes --action buy --price 0.51 --count 10 --dry-run'],
  ['Place it', 'sarvaex orders place SX-FEDDEC-26OCT-H25 --side yes --action buy --price 0.51 --count 10'],
  ['See your positions and balance', 'sarvaex positions list && sarvaex account balance'],
]

const GUARDS = [
  ['SARVAEX_READ_ONLY=1', 'Block every call that changes anything'],
  ['SARVAEX_MAX_ORDER_NOTIONAL_USDC=500', 'Reject orders whose estimated cost is above the cap'],
  ['SARVAEX_MAX_ORDER_COUNT=50', 'Reject orders above this size'],
  ['SARVAEX_ALLOWED_TICKERS=SX-A,SX-B', 'Only allow orders on these markets'],
]

const AGENTS = [
  {
    title: 'Claude Code, Codex, Cursor',
    text: 'The CLI plus a skill file that teaches the agent how prices work, that HTTP 200 is not a fill, and how to retry safely.',
    code: 'sarvaex docs install\nsarvaex mcp config claude-code',
  },
  {
    title: 'Claude Desktop, Cursor, Windsurf',
    text: 'A local MCP server that runs on your machine with your stored API key. Paste the printed JSON into the client config.',
    code: 'sarvaex mcp config claude-desktop --with-key',
  },
  {
    title: 'Claude.ai and ChatGPT',
    text: 'Run the hosted MCP server behind HTTPS, then add its /mcp address as a custom connector. Users sign in with their Sarvaex account and choose whether to allow trading.',
    code: 'sarvaex mcp serve --public-url https://<your-host> \\\n  --bind 0.0.0.0:8787 --state-dir /var/lib/sarvaex-mcp',
  },
]

const EXIT_CODES = [
  ['0', 'ok'],
  ['1', 'error'],
  ['2', 'usage or validation'],
  ['3', 'auth'],
  ['4', 'order rejected by the exchange'],
  ['5', 'rate limited'],
  ['6', 'network'],
  ['7', 'blocked by a local safety guard'],
]

const TOOLS = [
  'list_markets', 'search_markets', 'get_market', 'get_orderbook', 'get_recent_fills', 'get_open_interest',
  'get_event', 'get_resolution', 'get_settlement', 'get_balance', 'get_account_risk', 'get_account_margin',
  'list_positions', 'get_fill_history', 'get_ledger_history', 'list_orders', 'get_order', 'place_order',
  'cancel_order', 'cancel_all_orders', 'preview_margin', 'credit_demo_funds', 'get_trading_rules',
]

function CopyBlock({ code, label }) {
  const [copied, setCopied] = useState(false)
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(code)
      setCopied(true)
      window.setTimeout(() => setCopied(false), 1500)
    } catch {
      setCopied(false)
    }
  }
  return (
    <div className="cli-code">
      <pre>{code}</pre>
      <button type="button" onClick={copy} aria-label={label || 'Copy command'}>
        {copied ? <Check size={13} /> : <Copy size={13} />}
        <span>{copied ? 'Copied' : 'Copy'}</span>
      </button>
    </div>
  )
}

export default function CliPage() {
  return (
    <main className="cli-page">
      <header className="cli-hero">
        <span className="cli-icon"><TerminalSquare size={20} /></span>
        <div>
          <h1>Sarvaex <span>CLI</span></h1>
          <p>Trade Yes/No contracts and futures from a terminal, a script or an AI agent. It talks only to the public gateway, with the same limits and rules as the web app.</p>
        </div>
      </header>

      <section className="cli-section">
        <h2>Install</h2>
        <p>Build it from the repository with Rust installed. Pre-built downloads are not published yet.</p>
        <CopyBlock code={INSTALL} />
      </section>

      <section className="cli-section">
        <h2>Quick start</h2>
        <div className="cli-steps">
          {QUICK_START.map(([text, code], index) => (
            <div className="cli-step" key={code}>
              <span className="cli-step-n">{index + 1}</span>
              <div>
                <p>{text}</p>
                <CopyBlock code={code} />
              </div>
            </div>
          ))}
        </div>
        <p className="cli-note">Prices are typed as <code>0.51</code> or <code>51c</code> on Yes/No contracts, and in display units on futures. Add <code>--json</code> for machine output; it is automatic when the output is piped.</p>
      </section>

      <section className="cli-section">
        <h2>Yes and No prices</h2>
        <p>Each market shows both sides: <code>YES bid / ask</code> and <code>NO bid / ask</code>. Buying No costs 100 minus the best Yes bid, and a No order is priced in No terms. A market past its close time that is still waiting to be settled is marked <code>EXPIRED</code>, and the CLI refuses to place orders on it.</p>
      </section>

      <section className="cli-section">
        <h2>Safety guards</h2>
        <p>Set these in the environment. The client refuses to send anything outside them, before a request leaves your machine, and an agent cannot override them.</p>
        <div className="cli-table">
          {GUARDS.map(([name, text]) => (
            <div className="cli-row" key={name}><code>{name}</code><span>{text}</span></div>
          ))}
        </div>
      </section>

      <section className="cli-section">
        <h2>Connect an AI agent</h2>
        <div className="cli-cards">
          {AGENTS.map((agent) => (
            <article className="cli-card" key={agent.title}>
              <h3>{agent.title}</h3>
              <p>{agent.text}</p>
              <CopyBlock code={agent.code} />
            </article>
          ))}
        </div>
      </section>

      <section className="cli-section">
        <h2>MCP tools</h2>
        <p>{TOOLS.length} tools. Read-only connections can browse markets and positions; every trading tool refuses.</p>
        <div className="cli-chips">
          {TOOLS.map((tool) => <code key={tool}>{tool}</code>)}
        </div>
      </section>

      <section className="cli-section">
        <h2>Exit codes</h2>
        <p>Errors are JSON on stderr, for example <code>{'{"error":{"code":"VALIDATION","message":"..."}}'}</code>.</p>
        <div className="cli-table cli-table-narrow">
          {EXIT_CODES.map(([code, text]) => (
            <div className="cli-row" key={code}><code>{code}</code><span>{text}</span></div>
          ))}
        </div>
      </section>
    </main>
  )
}
