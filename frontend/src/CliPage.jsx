import { useState } from 'react'
import { Check, Copy, ExternalLink, TerminalSquare } from 'lucide-react'

const REPO = 'https://github.com/Quantinsider/SarvaexCLI'
const RAW = 'https://raw.githubusercontent.com/Quantinsider/SarvaexCLI/main'

const INSTALLS = [
  {
    id: 'unix',
    label: 'macOS / Linux',
    note: 'Downloads the right build for your machine, checks its checksum and puts sarvaex in ~/.local/bin.',
    code: `curl -fsSL ${RAW}/install.sh | sh`,
  },
  {
    id: 'windows',
    label: 'Windows',
    note: 'Run in PowerShell. It installs sarvaex for your user and adds it to your PATH.',
    code: `irm ${RAW}/install.ps1 | iex`,
  },
  {
    id: 'source',
    label: 'From source',
    note: 'If you have Rust (1.89 or newer) installed.',
    code: `cargo install --git ${REPO} sarvaex-cli`,
  },
]

const QUICK_START = [
  ['List open binary markets (markets past their close time are hidden)', 'sarvaex markets list --kind binary'],
  ['Read the Yes and No book of one market', 'sarvaex markets book SX-FEDDEC-26OCT-H25'],
  ['Check an order without sending it', 'sarvaex orders place SX-FEDDEC-26OCT-H25 --side yes --action buy --price 0.51 --count 10 --dry-run'],
  ['Place it for real', 'sarvaex orders place SX-FEDDEC-26OCT-H25 --side yes --action buy --price 0.51 --count 10'],
  ['See your positions and balance', 'sarvaex positions list && sarvaex account balance'],
]

const AGENTS = [
  {
    id: 'claude-code',
    label: 'Claude Code',
    where: 'Run this in your terminal. It adds Sarvaex to Claude Code.',
    code: 'claude mcp add sarvaex -e SARVAEX_API_KEY=svx_live_REPLACE_ME -- sarvaex mcp stdio',
    extra: 'Optional: run sarvaex docs install inside a project to also add a Sarvaex skill file, which teaches the agent how prices work and how to retry safely.',
  },
  {
    id: 'claude-desktop',
    label: 'Claude Desktop',
    where: 'Add this to claude_desktop_config.json (macOS: ~/Library/Application Support/Claude, Windows: %APPDATA%\\Claude), then restart Claude Desktop.',
    code: '{\n  "mcpServers": {\n    "sarvaex": {\n      "command": "sarvaex",\n      "args": ["mcp", "stdio"],\n      "env": { "SARVAEX_API_KEY": "svx_live_REPLACE_ME" }\n    }\n  }\n}',
  },
  {
    id: 'cursor',
    label: 'Cursor / Windsurf',
    where: 'Add the same block to ~/.cursor/mcp.json for Cursor, or ~/.codeium/windsurf/mcp_config.json for Windsurf, then reload the editor.',
    code: '{\n  "mcpServers": {\n    "sarvaex": {\n      "command": "sarvaex",\n      "args": ["mcp", "stdio"],\n      "env": { "SARVAEX_API_KEY": "svx_live_REPLACE_ME" }\n    }\n  }\n}',
  },
]

const PROMPTS = [
  'Which Sarvaex markets close this week, and what are their Yes and No prices?',
  'Show my open positions and tell me which ones are losing money.',
  'Check what it would cost to buy 10 Yes on SX-FEDDEC-26OCT-H25 at 51 cents, but do not place it.',
]

const GUARDS = [
  ['SARVAEX_READ_ONLY=1', 'Block every call that changes anything. A good way to start.'],
  ['SARVAEX_MAX_ORDER_NOTIONAL_USDC=500', 'Reject orders whose estimated cost is above the cap'],
  ['SARVAEX_MAX_ORDER_COUNT=50', 'Reject orders above this size'],
  ['SARVAEX_ALLOWED_TICKERS=SX-A,SX-B', 'Only allow orders on these markets'],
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

const COMMANDS = [
  {
    title: 'Trade',
    code: [
      'sarvaex orders amend ORDER_ID --price 0.52          # in place when possible, otherwise cancel and replace',
      'sarvaex orders batch orders.json                    # 1-20 orders from a JSON file (or - for stdin)',
      'sarvaex orders cancel-batch ID ID ...               # up to 50 orders in one call',
      'sarvaex orders cancel-all --ticker SX-FEDDEC-26OCT-H25',
      'sarvaex positions close SX-FEDDEC-26OCT-H25         # reduce-only; add --price for a limit order',
    ].join('\n'),
  },
  {
    title: 'Stops and take-profits (futures only)',
    code: [
      'sarvaex orders place SXF-USCPIYOY-26SEP --side long --action sell --count 2 --type stop-market --trigger-price 4.20',
      'sarvaex orders place SXF-USCPIYOY-26SEP --side long --action sell --count 2 --type take-profit-limit --trigger-price 4.60 --price 4.55',
      'sarvaex orders list --status trigger-pending        # what is waiting to fire',
      'sarvaex orders cancel trg_...                       # remove one',
    ].join('\n'),
    note: 'The exchange places the order for you when the last trade price reaches the trigger. These only reduce a position unless you add --allow-open, and a trigger the market has already reached is refused.',
  },
  {
    title: 'Know where you stand',
    code: [
      'sarvaex account activity --types fill,order         # fills, orders, settlements and cash in one feed',
      'sarvaex account fees                                # your 30-day volume and the fees you paid',
      'sarvaex account settlements                         # payouts from settled markets',
      'sarvaex account portfolio                           # balance, equity, positions, margin and what is still working',
      'sarvaex account notifications list --unread         # a stop fired, the switch fired, a key changed...',
      'sarvaex account notifications read --all',
      'sarvaex rfq list --role any --status open           # your own RFQs',
    ].join('\n'),
  },
  {
    title: 'Market data',
    code: [
      'sarvaex markets stats SX-A SX-B                     # last price, 24h volume, best bid and ask',
      'sarvaex markets candles SX-A --interval 1h --limit 24',
      'sarvaex markets trades SX-A --from 2026-11-10T00:00:00Z',
      'sarvaex markets books SX-A SX-B --depth 5           # several books in one call',
    ].join('\n'),
  },
  {
    title: 'Is the exchange open?',
    code: [
      'sarvaex exchange status                             # OPEN, CANCEL_ONLY or CLOSED, and any maintenance window',
      'sarvaex exchange schedule                           # what closes in the next 7 days',
      'sarvaex exchange fees                               # taker fee and maker incentive',
    ].join('\n'),
  },
  {
    title: 'Live streams',
    code: [
      'sarvaex stream --orders --exchange --lifecycle      # your order updates, exchange mode, markets opening and closing',
      'sarvaex stream --notifications                      # account notifications as they happen',
      'sarvaex stream SX-A --ticker-stats --candles 1m     # live statistics and candles',
    ].join('\n'),
  },
]

const SAFETY_EXTRAS = [
  ['sarvaex account limits --max-order-size 500 --daily-loss-limit 2000 --position-limit SX-A=20', 'Lower your own limits on the exchange. They only go down: a higher value is refused and nothing changes, and only the exchange operator can raise a limit. Run it with no flags to see what applies now.'],
  ['sarvaex account cancel-after set 60', 'Dead man’s switch. If 60 seconds pass without a refresh, every working order is cancelled. Placing an order refreshes it. Turn it off with `off`.'],
  ['sarvaex auth keys create --name bot --max-order-count 20 --max-order-notional-usdc 50 --allow-ticker SX-A', 'A key the exchange itself holds to a limit. Anything beyond it is refused with KEY_LIMIT_EXCEEDED, even if the agent tries.'],
]

const TOOLS = [
  'list_markets', 'search_markets', 'get_market', 'get_orderbook', 'get_recent_fills', 'get_open_interest',
  'get_event', 'get_resolution', 'get_settlement', 'get_balance', 'get_account_risk', 'get_account_margin',
  'list_positions', 'get_fill_history', 'get_ledger_history', 'list_orders', 'get_order', 'place_order',
  'cancel_order', 'cancel_all_orders', 'preview_margin', 'credit_demo_funds', 'get_trading_rules',
  'get_exchange_status', 'get_fee_schedule', 'get_market_stats', 'get_candles', 'get_account_activity',
  'amend_order', 'cancel_orders', 'close_position', 'set_cancel_after',
  'get_portfolio', 'get_account_limits', 'lower_account_limits', 'get_notifications',
  'mark_notifications_read', 'list_my_rfqs',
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
      <button type="button" onClick={copy} aria-label={label || 'Copy'}>
        {copied ? <Check size={13} /> : <Copy size={13} />}
        <span>{copied ? 'Copied' : 'Copy'}</span>
      </button>
    </div>
  )
}

function Tabs({ items, value, onChange, label }) {
  return (
    <div className="cli-tabs" role="tablist" aria-label={label}>
      {items.map((item) => (
        <button
          key={item.id}
          type="button"
          role="tab"
          aria-selected={value === item.id}
          className={value === item.id ? 'active' : ''}
          onClick={() => onChange(item.id)}
        >
          {item.label}
        </button>
      ))}
    </div>
  )
}

export default function CliPage() {
  const [install, setInstall] = useState('unix')
  const [agent, setAgent] = useState('claude-code')
  const chosenInstall = INSTALLS.find((item) => item.id === install)
  const chosenAgent = AGENTS.find((item) => item.id === agent)

  return (
    <main className="cli-page">
      <header className="cli-hero">
        <span className="cli-icon"><TerminalSquare size={20} /></span>
        <div>
          <h1>Sarvaex <span>CLI</span></h1>
          <p>Trade Yes/No contracts and futures from your terminal, or let an AI agent like Claude do it for you. It uses the same public API, limits and rules as this website.</p>
          <a className="cli-repo-link" href={REPO} target="_blank" rel="noreferrer">Source on GitHub <ExternalLink size={12} /></a>
        </div>
      </header>

      <section className="cli-section">
        <h2>Get started in three steps</h2>
        <ol className="cli-three">
          <li><b>1</b><span><strong>Have an account.</strong> Log in or sign up on this site. The CLI uses the same account and the same funds.</span></li>
          <li><b>2</b><span><strong>Install the CLI.</strong> One command, below.</span></li>
          <li><b>3</b><span><strong>Sign in from the terminal.</strong> Run <code>sarvaex auth login</code> and enter your email or user ID and password. It creates an API key for this computer and stores it for you.</span></li>
        </ol>
      </section>

      <section className="cli-section">
        <h2>Install</h2>
        <Tabs items={INSTALLS} value={install} onChange={setInstall} label="Install method" />
        <p>{chosenInstall.note}</p>
        <CopyBlock code={chosenInstall.code} />
        <p className="cli-note">Check it worked with <code>sarvaex --version</code>. If your terminal says the command is not found, open a new terminal window or add the install folder to your PATH.</p>
        <CopyBlock code="sarvaex auth login" />
      </section>

      <section className="cli-section">
        <h2>Try it</h2>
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
        <h2>Everything the CLI can do</h2>
        <p>These need CLI version 0.4.0 or newer (check with <code>sarvaex --version</code>). Every command takes <code>--json</code>, and a batch file is a JSON array such as <code>{'[{"ticker":"SX-A","side":"yes","action":"buy","price":"0.48","count":5}]'}</code>.</p>
        {COMMANDS.map((group) => (
          <div key={group.title}>
            <h3 className="cli-sub">{group.title}</h3>
            <CopyBlock code={group.code} label={`Copy ${group.title} commands`} />
            {group.note ? <p className="cli-note">{group.note}</p> : null}
          </div>
        ))}
      </section>

      <section className="cli-section">
        <h2>Connect an AI agent</h2>
        <p>Your agent runs <code>sarvaex</code> on your own computer, using your API key. Run <code>sarvaex mcp config claude-desktop --with-key</code> (or <code>claude-code</code>, <code>cursor</code>, <code>windsurf</code>) to print these settings with your real key filled in.</p>
        <Tabs items={AGENTS} value={agent} onChange={setAgent} label="Agent" />
        <p>{chosenAgent.where}</p>
        <CopyBlock code={chosenAgent.code} />
        {chosenAgent.extra ? <p className="cli-note">{chosenAgent.extra}</p> : null}
        <p className="cli-note">Replace <code>svx_live_REPLACE_ME</code> with your own key. Treat it like a password and never share it.</p>

        <div className="cli-callout">
          <strong>Claude.ai and ChatGPT on the web: coming soon.</strong>
          <span>They need a hosted connector, which is not available yet. Use one of the options above in the meantime.</span>
        </div>

        <h3 className="cli-sub">Things to ask your agent</h3>
        <ul className="cli-prompts">
          {PROMPTS.map((prompt) => <li key={prompt}>{prompt}</li>)}
        </ul>
      </section>

      <section className="cli-section">
        <h2>Stay in control</h2>
        <p>Set these before you connect an agent. The client refuses to send anything outside them, before a request leaves your computer, and an agent cannot override them. Starting read-only is a good idea.</p>
        <div className="cli-table">
          {GUARDS.map(([name, text]) => (
            <div className="cli-row" key={name}><code>{name}</code><span>{text}</span></div>
          ))}
        </div>
        <h3 className="cli-sub">More ways to limit an agent</h3>
        <div className="cli-steps">
          {SAFETY_EXTRAS.map(([code, text]) => (
            <div className="cli-step" key={code}>
              <span className="cli-step-n">+</span>
              <div>
                <p>{text}</p>
                <CopyBlock code={code} />
              </div>
            </div>
          ))}
        </div>
        <p className="cli-note">The agent can also place real orders with your funds when trading is not blocked. A market past its close time that is still waiting to be settled is marked <code>EXPIRED</code>, and the CLI refuses to trade it.</p>
      </section>

      <section className="cli-section">
        <h2>Yes and No prices</h2>
        <p>Each market shows both sides: <code>YES bid / ask</code> and <code>NO bid / ask</code>. Buying No costs 100 minus the best Yes bid, and a No order is priced in No terms.</p>
      </section>

      <section className="cli-section">
        <h2>What the agent can do</h2>
        <p>{TOOLS.length} tools. In read-only mode, every trading tool refuses.</p>
        <div className="cli-chips">
          {TOOLS.map((tool) => <code key={tool}>{tool}</code>)}
        </div>
      </section>

      <section className="cli-section">
        <h2>If something goes wrong</h2>
        <p>Errors are JSON on stderr, for example <code>{'{"error":{"code":"VALIDATION","message":"..."}}'}</code>. The exit code tells scripts what happened.</p>
        <div className="cli-table cli-table-narrow">
          {EXIT_CODES.map(([code, text]) => (
            <div className="cli-row" key={code}><code>{code}</code><span>{text}</span></div>
          ))}
        </div>
      </section>
    </main>
  )
}
