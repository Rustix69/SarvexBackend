import { useState } from 'react'
import { Plug } from 'lucide-react'
import { CopyBlock, Tabs } from './docsBits'

const SERVER_URL = 'https://mcp.sarvaex.com/mcp'

const CONNECTORS = [
  {
    id: 'claude',
    label: 'Claude.ai',
    where: 'In Claude, open Settings, then Connectors, then Add custom connector. Paste the address below and give it a name. On a team plan, the owner adds it once under Organization settings, then each member clicks Connect.',
    code: SERVER_URL,
    extra: 'Claude finds the sign-in on its own. You do not need a client ID or a secret.',
  },
  {
    id: 'chatgpt',
    label: 'ChatGPT',
    where: 'In ChatGPT, open Settings, then Connectors, then Create (turn on developer mode first if you do not see it). Paste the address below and choose OAuth as the authentication.',
    code: SERVER_URL,
    extra: 'You are sent to Sarvaex to sign in, and then back to ChatGPT.',
  },
  {
    id: 'claude-code',
    label: 'Claude Code',
    where: 'Run this in your terminal. The first time you use a Sarvaex tool, Claude Code opens the sign-in page.',
    code: `claude mcp add --transport http sarvaex ${SERVER_URL}`,
  },
  {
    id: 'key',
    label: 'Cursor, Windsurf and others',
    where: 'Any tool that lets you set a header can skip the sign-in page and use an API key instead. Add this to its MCP settings (for Cursor, ~/.cursor/mcp.json) and restart it.',
    code: `{\n  "mcpServers": {\n    "sarvaex": {\n      "url": "${SERVER_URL}",\n      "headers": { "Authorization": "Bearer svx_live_REPLACE_ME" }\n    }\n  }\n}`,
    extra: 'Replace svx_live_REPLACE_ME with your own API key. Treat it like a password and never share it. Prefer to run it on your own computer? The CLI page explains the local option.',
  },
]

const EXAMPLES = [
  {
    title: 'Look around the markets',
    items: [
      ['Which Sarvaex markets are open right now? Show the ones closing this week first.', 'list_markets'],
      ['Find markets about bitcoin and show their Yes and No prices.', 'search_markets, get_market_stats'],
      ['Show me the order book for the Fed rate market, five levels deep.', 'search_markets, get_orderbook'],
      ['How has the price of that market moved over the last day?', 'get_candles'],
    ],
  },
  {
    title: 'Check your account',
    items: [
      ['What is my balance and how much is held in open orders?', 'get_balance'],
      ['Show my open positions and tell me which ones are losing money.', 'list_positions, get_portfolio'],
      ['What happened on my account today? Include fills and cash movements.', 'get_account_activity'],
      ['How much margin am I using on my futures?', 'get_account_margin'],
    ],
  },
  {
    title: 'Place and manage orders',
    items: [
      ['Check what it would cost to buy 10 Yes at 51 cents on that market, but do not place it.', 'place_order (dry run), preview_margin'],
      ['Place a limit order to buy 10 Yes at 51 cents.', 'place_order'],
      ['Cancel all my working orders on that market.', 'cancel_all_orders'],
      ['Close half of my position in that market.', 'close_position'],
    ],
  },
]

// access: 'read' works on every connection; 'trade' needs "Allow trading" when you connect.
const GROUPS = [
  {
    title: 'Markets and data',
    tools: [
      ['list_markets', 'List markets. Open ones by default, with filters for kind, series, event and category.', 'read'],
      ['search_markets', 'Search by words across ticker, question and underlying, for example “fed rate” or “CPI”.', 'read'],
      ['get_market', 'Full details for one contract: question, state, price grid, limits, close time and how it resolves.', 'read'],
      ['get_orderbook', 'The order book for a contract with best bid and ask, in display units.', 'read'],
      ['get_recent_fills', 'Recent public trades on a contract, newest first.', 'read'],
      ['get_market_stats', 'Last price, 24h volume, trades, high, low, change, best bid and ask, and open interest.', 'read'],
      ['get_candles', 'Price candles for a market, oldest first.', 'read'],
      ['get_open_interest', 'Total open long and short contracts for a contract.', 'read'],
      ['get_event', 'An event and the contracts grouped under it: title, description and expected resolution.', 'read'],
      ['get_resolution', 'Whether an event has resolved, and its outcome and sources.', 'read'],
      ['get_settlement', 'The result for a settled contract: payout per contract and positions settled.', 'read'],
      ['get_exchange_status', 'Whether the exchange is open, cancel-only or closed.', 'read'],
      ['get_fee_schedule', 'The taker fee and maker incentive, and how fees are charged.', 'read'],
      ['get_trading_rules', 'The exchange’s trading conventions in plain words. A good first call for an agent.', 'read'],
    ],
  },
  {
    title: 'Your account',
    tools: [
      ['get_balance', 'Cash, held collateral and total balance.', 'read'],
      ['get_portfolio', 'Everything in one call: cash, equity, profit and loss, positions and working orders.', 'read'],
      ['get_account_risk', 'Collateral, equity, realized and unrealized profit and loss, and the limits you have set.', 'read'],
      ['get_account_margin', 'Margin per event for futures positions.', 'read'],
      ['list_positions', 'Open positions with quantity, average cost and profit and loss.', 'read'],
      ['list_orders', 'Your orders. Working orders by default; pass a status to see others.', 'read'],
      ['get_order', 'One order by id: status, filled and remaining counts, average price.', 'read'],
      ['get_fill_history', 'Your own executions, optionally for one market or order.', 'read'],
      ['get_ledger_history', 'Deposits, holds, fills, fees and settlements posted to your account.', 'read'],
      ['get_account_activity', 'One feed of fills, order updates, settlements and cash movements, newest first.', 'read'],
      ['list_my_rfqs', 'Your requests for quote, the ones you created or quoted.', 'read'],
      ['preview_margin', 'What an order would do to your margin, before you place it. Nothing is sent.', 'read'],
    ],
  },
  {
    title: 'Orders and account controls',
    tools: [
      ['place_order', 'Place an order. Use dry run first to check it without sending anything.', 'trade'],
      ['amend_order', 'Change the price or size of a working order, in place when possible.', 'trade'],
      ['cancel_order', 'Cancel one working order.', 'trade'],
      ['cancel_orders', 'Cancel up to 50 orders by id in one call.', 'trade'],
      ['cancel_all_orders', 'Cancel every working order, or only those on one market.', 'trade'],
      ['close_position', 'Close all or part of a position with a reduce-only order.', 'trade'],
      ['set_cancel_after', 'Dead man’s switch: if it is not refreshed within 1 to 3600 seconds, every working order is cancelled.', 'trade'],
      ['get_account_limits', 'The limits on your account: largest order, daily loss and position limits.', 'trade'],
      ['lower_account_limits', 'Lower your own limits. They only go down here; only the exchange operator can raise them.', 'trade'],
      ['get_notifications', 'Account notifications, newest first: a stop fired, the switch fired, a key changed.', 'trade'],
      ['mark_notifications_read', 'Mark notifications as read, by id or all at once.', 'trade'],
      ['credit_demo_funds', 'Play-money funds for the demo exchange only. It fails on the real exchange.', 'trade'],
    ],
  },
]

const TOOL_COUNT = GROUPS.reduce((sum, group) => sum + group.tools.length, 0)

const CONTROLS = [
  ['Start read-only', 'When you connect, leave “Allow trading” off. The assistant can look at markets and your account, and every order tool refuses.'],
  ['A key just for this connection', 'Sarvaex creates a separate API key for each connection. It is stored encrypted, and it is revoked when you disconnect.'],
  ['Ask before each call', 'Claude lets you choose, tool by tool, whether it asks first. Keep “Needs approval” on the order tools so you confirm each trade.'],
  ['Check before placing', 'Ask the assistant to run an order as a dry run first. It shows the cost and the margin change without sending anything.'],
  ['Limits and the switch', 'Use lower_account_limits to cap order size and daily loss, and set_cancel_after to cancel everything if the connection goes quiet.'],
]

const TROUBLE = [
  ['“authorised as read-only”', 'You connected without “Allow trading”. Disconnect, connect again and tick it. Tools that read your limits and notifications also need it.'],
  ['The sign-in page does not open', 'Allow pop-ups for your AI tool, then try Connect again. Check that the address ends in /mcp.'],
  ['“request is not authenticated”', 'The connection expired or was revoked. Reconnect, or check the API key if you use a header.'],
  ['An order was rejected', 'The message comes from the exchange: a price off the grid, a market that is closed or expired, or a limit you set. Ask the assistant to read it back to you.'],
]

export default function McpPage() {
  const [connector, setConnector] = useState('claude')
  const chosen = CONNECTORS.find((item) => item.id === connector)

  return (
    <main className="cli-page">
      <header className="cli-hero">
        <span className="cli-icon"><Plug size={20} /></span>
        <div>
          <h1>Sarvaex <span>MCP</span></h1>
          <p>Connect Claude, ChatGPT or another AI assistant to your Sarvaex account. Ask it about markets and your positions in plain words, and let it place orders when you allow it. It uses the same public API, limits and rules as this website.</p>
        </div>
      </header>

      <section className="cli-section">
        <h2>Server address</h2>
        <p>This is the one address every tool needs.</p>
        <CopyBlock code={SERVER_URL} label="Copy server address" />
      </section>

      <section className="cli-section">
        <h2>Get started in three steps</h2>
        <ol className="cli-three">
          <li><b>1</b><span><strong>Have an account.</strong> Log in or sign up on this site. The assistant uses the same account and the same funds.</span></li>
          <li><b>2</b><span><strong>Add the connector.</strong> Paste the server address into your AI tool, as shown below.</span></li>
          <li><b>3</b><span><strong>Sign in and choose access.</strong> A Sarvaex page opens. Sign in, then choose whether to allow trading, and approve.</span></li>
        </ol>
      </section>

      <section className="cli-section">
        <h2>Connect your tool</h2>
        <Tabs items={CONNECTORS} value={connector} onChange={setConnector} label="AI tool" />
        <p>{chosen.where}</p>
        <CopyBlock code={chosen.code} />
        {chosen.extra ? <p className="cli-note">{chosen.extra}</p> : null}
      </section>

      <section className="cli-section">
        <h2>What happens when you connect</h2>
        <p>On the Sarvaex page you sign in with your account, or paste an API key. You then choose whether the assistant may trade. Sarvaex creates a key for this connection only, keeps it encrypted, and revokes it when you disconnect. With trading off, the assistant can read markets and your account but every order tool refuses.</p>
        <p className="cli-note">You can disconnect at any time from your AI tool’s connector settings.</p>
      </section>

      <section className="cli-section">
        <h2>Things to ask</h2>
        <p>Talk to it the way you would to a colleague. The tools it uses are shown beside each example.</p>
        {EXAMPLES.map((group) => (
          <div key={group.title}>
            <h3 className="cli-sub">{group.title}</h3>
            <ul className="cli-prompts mcp-prompts">
              {group.items.map(([prompt, tools]) => (
                <li key={prompt}>
                  <span>{prompt}</span>
                  <code>{tools}</code>
                </li>
              ))}
            </ul>
          </div>
        ))}
        <p className="cli-note">Prices on Yes/No contracts are in cents. Buying No costs 100 minus the best Yes bid. Ask the assistant to explain a price if anything looks unfamiliar.</p>
      </section>

      <section className="cli-section">
        <h2>Everything the assistant can do</h2>
        <p>{TOOL_COUNT} tools. <span className="mcp-badge read">Read</span> tools work on every connection. <span className="mcp-badge trade">Trading access</span> tools need “Allow trading” when you connect, and refuse on a read-only connection.</p>
        {GROUPS.map((group) => (
          <div key={group.title}>
            <h3 className="cli-sub">{group.title}</h3>
            <div className="cli-table mcp-tools">
              {group.tools.map(([name, text, access]) => (
                <div className="cli-row mcp-tool" key={name}>
                  <code>{name}</code>
                  <span>{text}</span>
                  <i className={`mcp-badge ${access}`}>{access === 'trade' ? 'Trading access' : 'Read'}</i>
                </div>
              ))}
            </div>
          </div>
        ))}
      </section>

      <section className="cli-section">
        <h2>Stay in control</h2>
        <p>An assistant with trading access can place real orders with your funds. Set these up before you allow it.</p>
        <div className="cli-steps">
          {CONTROLS.map(([title, text], index) => (
            <div className="cli-step" key={title}>
              <span className="cli-step-n">{index + 1}</span>
              <div>
                <p><strong className="mcp-strong">{title}.</strong> {text}</p>
              </div>
            </div>
          ))}
        </div>
      </section>

      <section className="cli-section">
        <h2>If something goes wrong</h2>
        <div className="cli-table">
          {TROUBLE.map(([problem, fix]) => (
            <div className="cli-row" key={problem}><code>{problem}</code><span>{fix}</span></div>
          ))}
        </div>
        <p className="cli-note">Want it on your own computer instead, or want a command-line tool? See the <a href="/cli">CLI page</a>.</p>
      </section>
    </main>
  )
}
