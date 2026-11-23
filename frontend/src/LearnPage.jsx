// SarvaEX Education hub — /learn
// Routes (handled inside this page, like TradingApiPage handles its own items):
//   /learn                      hub
//   /learn/101/<lesson-slug>    a Prediction Markets 101 lesson
//   /learn/glossary             glossary
import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { ArrowLeft, ArrowRight, BookOpen, Check, CheckCircle2, ChevronDown, ChevronRight, Clock3, GraduationCap, Lightbulb, Search, ShieldAlert, X } from 'lucide-react'
import { GLOSSARY, LESSONS, MODULES, TRACKS } from './learn/lessons'
import { WIDGETS } from './learn/LearnWidgets'
import './learn/learn.css'

const STORAGE_KEY = 'sarvex_learn_progress'

function readProgress() {
  try {
    const saved = JSON.parse(localStorage.getItem(STORAGE_KEY) || '{}')
    return saved && typeof saved === 'object' ? saved : {}
  } catch { return {} }
}
function writeProgress(value) {
  try { localStorage.setItem(STORAGE_KEY, JSON.stringify(value)) } catch { /* private mode: progress lives for this visit only */ }
}

function routeFromPath(pathname) {
  const m = /^\/learn\/101\/([^/]+)/.exec(pathname)
  if (m && LESSONS.some((l) => l.slug === m[1])) return { page: 'lesson', slug: m[1] }
  if (pathname.startsWith('/learn/glossary')) return { page: 'glossary' }
  return { page: 'hub' }
}
function pathFor(route) {
  if (route.page === 'lesson') return `/learn/101/${route.slug}`
  if (route.page === 'glossary') return '/learn/glossary'
  return '/learn'
}

// Tiny inline formatter: **bold** and *italic*. Content is our own, never user input.
function Rich({ text }) {
  const parts = String(text).split(/(\*\*[^*]+\*\*|\*[^*]+\*)/g)
  return parts.map((p, i) => {
    if (p.startsWith('**')) return <strong key={i}>{p.slice(2, -2)}</strong>
    if (p.startsWith('*') && p.length > 1) return <em key={i}>{p.slice(1, -1)}</em>
    return <Fragment key={i}>{p}</Fragment>
  })
}

function Block({ block, onNavigate, id }) {
  switch (block.type) {
    case 'h': return <h3 className="learn-h learn-anchor" id={id}>{block.text}</h3>
    case 'p': return <p className="learn-p"><Rich text={block.text} /></p>
    case 'def': return <div className="learn-def"><span>{block.term}</span><p><Rich text={block.text} /></p></div>
    case 'note': return <p className="learn-note"><Rich text={block.text} /></p>
    case 'list': return <ul className="learn-list">{block.items.map((it) => <li key={it}><Rich text={it} /></li>)}</ul>
    case 'olist': return <ol className="learn-list ordered">{block.items.map((it) => <li key={it}><Rich text={it} /></li>)}</ol>
    case 'table': return (
      <div className="learn-table-wrap"><table className="learn-table">
        <thead><tr>{block.head.map((h) => <th key={h}>{h}</th>)}</tr></thead>
        <tbody>{block.rows.map((r) => <tr key={r.join('|')}>{r.map((c, i) => <td key={i}><Rich text={c} /></td>)}</tr>)}</tbody>
      </table></div>
    )
    case 'widget': {
      const Widget = WIDGETS[block.id]
      if (!Widget) return null
      return (
        <figure className="learn-widget learn-anchor" id={id}>
          <figcaption><span>Interactive</span>{block.caption}</figcaption>
          <Widget {...(block.props || {})} />
        </figure>
      )
    }
    case 'teaser': return (
      <aside className="learn-teaser learn-anchor" id={id}>
        <header><span className="learn-svx">{block.badge}</span><strong>{block.title}</strong></header>
        <dl>{block.items.map(([k, v]) => <div key={k}><dt>{k}</dt><dd>{v}</dd></div>)}</dl>
        <footer><p>{block.text}</p>{onNavigate ? <button type="button" className="learn-btn" onClick={() => onNavigate({ page: 'lesson', slug: block.slug })}>{block.cta} <ArrowRight size={13} /></button> : null}</footer>
      </aside>
    )
    case 'mistakes': return <div className="learn-anchor" id={id}><MistakeList items={block.items} /></div>
    case 'rules': return <ol className="learn-rule-list learn-anchor" id={id}>{block.items.map((r, i) => <li key={r.t}><span>Rule {i + 1}</span><strong>{r.t}</strong><p>{r.d}</p></li>)}</ol>
    default: return null
  }
}

function MistakeList({ items }) {
  const [open, setOpen] = useState(0)
  return (
    <div className="learn-accordion">
      {items.map((m, i) => (
        <div key={m.t} className={open === i ? 'open' : ''}>
          <button type="button" aria-expanded={open === i} onClick={() => setOpen(open === i ? -1 : i)}>
            <span>{String(i + 1).padStart(2, '0')}</span><strong>{m.t}</strong><small>From lesson {m.from}</small><ChevronRight size={14} />
          </button>
          {open === i ? <div className="learn-accordion-body"><p>{m.d}</p><p className="fix"><b>How to check:</b> {m.fix}</p></div> : null}
        </div>
      ))}
    </div>
  )
}

function Quiz({ lesson, answers, onAnswer, onReset }) {
  const correct = lesson.quiz.filter((q, i) => answers[i] === q.answer).length
  const answered = Object.keys(answers).length
  const allRight = correct === lesson.quiz.length
  return (
    <section className="learn-quiz learn-anchor" id="lesson-quiz" aria-labelledby="quick-check">
      <header><h3 id="quick-check">Quick check</h3><span className={allRight ? 'pos' : ''}>{correct} / {lesson.quiz.length} correct</span></header>
      {lesson.quiz.map((q, qi) => {
        const picked = answers[qi]
        const done = picked !== undefined
        return (
          <div className="learn-q" key={q.q}>
            <p><b>{qi + 1}.</b> {q.q}</p>
            <div className="learn-options">
              {q.options.map((o, oi) => (
                <button key={o} type="button" disabled={done}
                  className={!done ? '' : oi === q.answer ? 'right' : oi === picked ? 'wrong' : 'dim'}
                  onClick={() => onAnswer(qi, oi)}>
                  {done && oi === q.answer ? <Check size={13} /> : done && oi === picked ? <X size={13} /> : <i />}
                  {o}
                </button>
              ))}
            </div>
            {done ? <p className={`learn-explain ${picked === q.answer ? 'pos' : 'neg'}`}>{picked === q.answer ? 'Correct. ' : 'Not quite. '}{q.explain}</p> : null}
          </div>
        )
      })}
      {answered === lesson.quiz.length && !allRight ? <button type="button" className="learn-btn" onClick={onReset}>Try the questions again</button> : null}
      {allRight ? <p className="learn-complete"><CheckCircle2 size={16} /> Lesson complete</p> : null}
    </section>
  )
}

const WIDGET_NAMES = {
  'exposure-picker': 'Exposure picker', 'contract-builder': 'Contract builder', 'price-gauge': 'Price → chance',
  'news-price': 'News moves the price', 'hundred-markets': '100 markets', 'hedge-builder': 'Hedge builder',
  'hedge-cost': 'Hedge cost calculator', 'sell-early': 'Sell or keep', 'order-book': 'Live order book',
  spread: 'Liquid vs illiquid market', slippage: 'Slippage ladder', lifecycle: 'Market lifecycle', 'rules-vs-title': 'Rules vs title',
  'basis-grid': 'Basis-risk grid',
  'futures-hedge': 'Futures hedge chart',
}

// The in-page index for one lesson: headings, interactive widgets and the fixed end sections.
function lessonSections(lesson) {
  const out = []
  lesson.blocks.forEach((b, i) => {
    const id = `s${i}`
    if (b.type === 'h') out.push({ id, label: b.text, level: 1 })
    else if (b.type === 'widget') out.push({ id, label: b.props?.steps === 'sarvaex' ? 'SarvaEX settlement' : WIDGET_NAMES[b.id] || 'Interactive', level: 2 })
    else if (b.type === 'teaser') out.push({ id, label: b.title, level: 2, svx: true })
    else if (b.type === 'mistakes') out.push({ id, label: 'The mistakes', level: 1 })
    else if (b.type === 'rules') out.push({ id, label: 'The rules', level: 1 })
  })
  if (!out.length || lesson.blocks[0].type !== 'h') out.unshift({ id: 'lesson-top', label: 'Introduction', level: 1 })
  if (lesson.risk.length) out.push({ id: 'lesson-risk', label: 'Risk note', level: 1 })
  out.push({ id: 'lesson-key', label: 'Key idea', level: 1 }, { id: 'lesson-quiz', label: 'Quick check', level: 1 })
  return out
}

function useScrollSpy(ids) {
  const [state, setState] = useState({ active: ids[0], read: 0 })
  useEffect(() => {
    let frame = 0
    const measure = () => {
      frame = 0
      let active = ids[0]
      for (const id of ids) {
        const el = document.getElementById(id)
        if (el && el.getBoundingClientRect().top < 150) active = id
      }
      const max = document.documentElement.scrollHeight - window.innerHeight
      if (max > 0 && window.scrollY >= max - 4) active = ids[ids.length - 1]
      setState({ active, read: max > 0 ? Math.min(1, window.scrollY / max) : 0 })
    }
    const onScroll = () => { if (!frame) frame = requestAnimationFrame(measure) }
    measure()
    window.addEventListener('scroll', onScroll, { passive: true })
    window.addEventListener('resize', onScroll)
    return () => { window.removeEventListener('scroll', onScroll); window.removeEventListener('resize', onScroll); if (frame) cancelAnimationFrame(frame) }
  }, [ids])
  return state
}

function goTo(id) {
  const el = document.getElementById(id)
  if (!el) return
  el.scrollIntoView({ behavior: window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth', block: 'start' })
  if (!el.hasAttribute('tabindex')) el.setAttribute('tabindex', '-1')
  el.focus({ preventScroll: true })
}

function TocList({ sections, active, onPick }) {
  return (
    <ol className="learn-toc-list">
      {sections.map((sec) => (
        <li key={sec.id} className={`l${sec.level} ${active === sec.id ? 'active' : ''} ${sec.svx ? 'svx' : ''}`}>
          <a href={`#${sec.id}`} aria-current={active === sec.id ? 'location' : undefined}
            onClick={(e) => { e.preventDefault(); goTo(sec.id); onPick?.() }}>
            {sec.level === 2 ? <span className="tag">{sec.svx ? 'SarvaEX' : 'Try it'}</span> : null}{sec.label}
          </a>
        </li>
      ))}
    </ol>
  )
}

function LessonView({ lesson, progress, done, onAnswer, onResetQuiz, onNavigate }) {
  const sections = useMemo(() => lessonSections(lesson), [lesson])
  const ids = useMemo(() => sections.map((x) => x.id), [sections])
  const { active, read } = useScrollSpy(ids)
  const [sheet, setSheet] = useState(false)
  const idx = LESSONS.findIndex((l) => l.slug === lesson.slug)
  const prev = LESSONS[idx - 1], next = LESSONS[idx + 1]
  const answers = progress[lesson.slug]?.answers || {}
  return (
    <>
    <article className="learn-lesson">
      <div className="learn-crumb"><button type="button" onClick={() => onNavigate({ page: 'hub' })}>Learn</button><ChevronRight size={12} /><span>{TRACKS[0].title}</span><ChevronRight size={12} /><span>Lesson {lesson.n}</span></div>
      <header className="learn-lesson-head learn-anchor" id="lesson-top">
        <span className="learn-lesson-n">{String(lesson.n).padStart(2, '0')}</span>
        <div>
          {lesson.sarvaex ? <span className="learn-svx">SarvaEX product</span> : null}
          <h1>{lesson.title}</h1>
          <div className="learn-meta"><span><GraduationCap size={13} /> {lesson.goal}</span><span><Clock3 size={13} /> {lesson.minutes} min</span></div>
        </div>
      </header>
      <details className="learn-toc-inline">
        <summary>On this page <em>{sections.length} sections</em></summary>
        <TocList sections={sections} active={active} onPick={() => {}} />
      </details>
      {lesson.blocks.map((b, i) => <Block key={i} id={`s${i}`} block={b} onNavigate={onNavigate} />)}
      {lesson.risk.length ? (
        <aside className="learn-risk learn-anchor" id="lesson-risk"><ShieldAlert size={16} /><div><strong>Risk note</strong>{lesson.risk.map((r) => <p key={r}>{r}</p>)}</div></aside>
      ) : null}
      <aside className="learn-key learn-anchor" id="lesson-key"><Lightbulb size={16} /><div><strong>Key idea</strong><p>{lesson.keyIdea}</p></div></aside>
      <Quiz lesson={lesson} answers={answers} onAnswer={(qi, oi) => onAnswer(lesson.slug, qi, oi)} onReset={() => onResetQuiz(lesson.slug)} />
      <nav className="learn-pager">
        {prev ? <button type="button" onClick={() => onNavigate({ page: 'lesson', slug: prev.slug })}><small><ArrowLeft size={12} /> Previous</small><span>{prev.title}</span></button> : <span />}
        {next ? <button type="button" className="next" onClick={() => onNavigate({ page: 'lesson', slug: next.slug })}><small>Next <ArrowRight size={12} /></small><span>{next.title}</span></button>
          : <button type="button" className="next" onClick={() => onNavigate({ page: 'glossary' })}><small>Finish <ArrowRight size={12} /></small><span>Glossary</span></button>}
      </nav>
      <p className="learn-disclaimer">Educational content only. Not financial advice. All prices and examples are made up. Trading involves risk of loss.</p>
    </article>
    <aside className="learn-toc" aria-label="On this page">
      <div className="learn-toc-head"><span>On this page</span><em>{Math.round(read * 100)}%</em></div>
      <div className="learn-toc-read"><i style={{ transform: `scaleX(${read})` }} /></div>
      <TocList sections={sections} active={active} />
      <button type="button" className="learn-toc-top" onClick={() => goTo('lesson-top')}>Back to top ↑</button>
    </aside>
    {sheet ? <div className="learn-sheet-backdrop" onClick={() => setSheet(false)} aria-hidden="true" /> : null}
    <div className={`learn-sheet ${sheet ? 'open' : ''}`} role="dialog" aria-label="On this page" aria-hidden={!sheet}>
      <div className="learn-sheet-head"><span>On this page</span><button type="button" onClick={() => setSheet(false)} aria-label="Close"><X size={16} /></button></div>
      <TocList sections={sections} active={active} onPick={() => setSheet(false)} />
    </div>
    <MobileBar lesson={lesson} done={done} onNavigate={onNavigate} onIndex={() => setSheet((v) => !v)} sectionLabel={sections.find((x) => x.id === active)?.label} />
    </>
  )
}

function Glossary({ onNavigate }) {
  const [q, setQ] = useState('')
  const rows = [...GLOSSARY].sort((a, b) => a[0].localeCompare(b[0])).filter(([t, d]) => `${t} ${d}`.toLowerCase().includes(q.trim().toLowerCase()))
  return (
    <article className="learn-lesson">
      <div className="learn-crumb"><button type="button" onClick={() => onNavigate({ page: 'hub' })}>Learn</button><ChevronRight size={12} /><span>Glossary</span></div>
      <header className="learn-lesson-head"><span className="learn-lesson-n">{String(LESSONS.length + 1).padStart(2, '0')}</span><div><h1>Glossary</h1><div className="learn-meta"><span>Every term from the lessons, one line each.</span></div></div></header>
      <label className="learn-search"><Search size={14} /><input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Find a term" aria-label="Find a term" /></label>
      <dl className="learn-glossary">
        {rows.map(([t, d, n]) => {
          const l = LESSONS.find((x) => x.n === n)
          return <div key={t}><dt>{t}</dt><dd>{d}</dd><button type="button" onClick={() => onNavigate({ page: 'lesson', slug: l.slug })}>Lesson {n}</button></div>
        })}
        {!rows.length ? <p className="learn-hint">No terms match.</p> : null}
      </dl>
    </article>
  )
}

function Hub({ progress, onNavigate, onStartTrading }) {
  const done = LESSONS.filter((l) => progress[l.slug]?.complete).length
  const nextLesson = LESSONS.find((l) => !progress[l.slug]?.complete) || LESSONS[0]
  const totalMin = LESSONS.reduce((s, l) => s + l.minutes, 0)
  return (
    <div className="learn-hub">
      <section className="learn-hero">
        <span className="learn-kicker">SarvaEX Learn</span>
        <h1>Price and trade <em>real-world</em> event risk.</h1>
        <p>Weather, interest rates, oil prices, exchange rates, corporate events and macroeconomic events (such as inflation reports) create financial risk for people and businesses. Learn how event contracts work and how people use them to manage those risks. Short, hands-on lessons for complete beginners.</p>
        <div className="learn-actions">
          <button type="button" className="learn-btn primary lg" onClick={() => onNavigate({ page: 'lesson', slug: nextLesson.slug })}>{done ? 'Continue' : 'Start lesson 1'} <ArrowRight size={14} /></button>
          <button type="button" className="learn-btn lg" onClick={() => onNavigate({ page: 'glossary' })}><BookOpen size={14} /> Glossary</button>
        </div>
      </section>
      <section className="learn-ways" aria-label="Two ways people use event contracts">
        <div><small>Hedge</small><strong>Reduce a risk you already have</strong><p>A stall owner who loses sales on very hot days holds contracts that pay when it's very hot. The two roughly cancel out.</p></div>
        <div><small>Speculate</small><strong>Take a view, with no exposure</strong><p>Someone who thinks the price is wrong takes the other side. Hedgers need them, but every dollar they put in is at risk.</p></div>
        <div className="note"><small>This course</small><strong>Starts from hedging</strong><p>You'll learn prices, payouts, order books and settlement through one hedger's story, then how SarvaEX event futures hedge risks that grow with the size of a move.</p></div>
      </section>
      <section className="learn-spotlight" aria-label="SarvaEX event futures">
        <div>
          <span className="learn-svx">SarvaEX product</span>
          <h2>Event futures: hedge the size of a move.</h2>
          <p>A YES/NO contract pays a fixed amount if an event happens. Many risks depend on how far a number moves, such as an interest rate, an inflation reading or an oil price. A SarvaEX event future gains or loses in proportion to that move, within a set band, so the most you can lose is known when you open the position. It settles to the same official source as the YES/NO contracts on the same event.</p>
          <button type="button" className="learn-btn" onClick={() => onNavigate({ page: 'lesson', slug: 'sarvaex-event-futures' })}>Lesson 12 <ArrowRight size={13} /></button>
        </div>
        <ul>
          <li><b>Linear</b>Gains or losses grow with the size of the move</li>
          <li><b>Banded</b>A floor and a cap bound every position</li>
          <li><b>Collateralised</b>The most you can lose is locked when you open</li>
          <li><b>Paired</b>Same source, same time as the YES/NO ladder</li>
        </ul>
      </section>
      <section className="learn-tracks">
        {TRACKS.map((t) => (
          <div key={t.id} className={`learn-track ${t.status}`}>
            <small>{t.kicker}</small>
            <h2>{t.title}</h2>
            <p>{t.blurb}</p>
            {t.status === 'live' ? (
              <>
                <div className="learn-progress" aria-label={`${done} of ${LESSONS.length} lessons complete`}><i style={{ width: `${(done / LESSONS.length) * 100}%` }} /></div>
                <span className="learn-track-meta">{done} of {LESSONS.length} lessons · about {totalMin} min</span>
              </>
            ) : <span className="learn-badge">Coming soon</span>}
          </div>
        ))}
      </section>
      <section>
        <h2 className="learn-section-title">{TRACKS[0].title}</h2>
        {MODULES.map((m) => (
          <div key={m.title} className={`learn-module ${m.sarvaex ? 'svx' : ''}`}>
            <h3>{m.title}<span>Lessons {m.from}–{m.to}</span></h3>
            <ol className="learn-lesson-grid">
              {LESSONS.filter((l) => l.n >= m.from && l.n <= m.to).map((l) => {
                const complete = progress[l.slug]?.complete
                return (
                  <li key={l.slug}>
                    <button type="button" className={complete ? 'complete' : ''} onClick={() => onNavigate({ page: 'lesson', slug: l.slug })}>
                      <span className="n">{complete ? <Check size={14} /> : String(l.n).padStart(2, '0')}</span>
                      {l.sarvaex ? <span className="learn-svx svx-tag">SarvaEX</span> : null}
                      <strong>{l.title}</strong>
                      <small>{l.goal}</small>
                      <em><Clock3 size={11} /> {l.minutes} min{l.blocks.some((b) => b.type === 'widget') ? ' · interactive' : ''}</em>
                    </button>
                  </li>
                )
              })}
            </ol>
          </div>
        ))}
      </section>
      {onStartTrading ? (
        <section className="learn-cta">
          <div><h2>Ready to look at real markets?</h2><p>Browse markets on Discover. You don't need to trade to read prices and rules.</p></div>
          <button type="button" className="learn-btn" onClick={onStartTrading}>Go to Discover <ArrowRight size={14} /></button>
        </section>
      ) : null}
      <p className="learn-disclaimer">Educational content only. Not financial advice. Trading involves risk of loss.</p>
    </div>
  )
}

function MobileBar({ lesson, done, onNavigate, onIndex, sectionLabel }) {
  const i = LESSONS.indexOf(lesson)
  const prev = LESSONS[i - 1], next = LESSONS[i + 1]
  return (
    <nav className="learn-mobilebar" aria-label="Lesson navigation">
      <button type="button" disabled={!prev} onClick={() => prev && onNavigate({ page: 'lesson', slug: prev.slug })} aria-label="Previous lesson"><ArrowLeft size={16} /></button>
      <button type="button" className="learn-mobilebar-index" onClick={onIndex} aria-label="Open the index for this lesson">
        <span>Lesson {lesson.n}/{LESSONS.length} · Index <ChevronDown size={12} /></span>
        <small>{sectionLabel}</small>
        <i><b style={{ width: `${(done / LESSONS.length) * 100}%` }} /></i>
      </button>
      <button type="button" onClick={() => onNavigate(next ? { page: 'lesson', slug: next.slug } : { page: 'glossary' })} aria-label={next ? 'Next lesson' : 'Glossary'}>{next ? 'Next' : 'Glossary'} <ArrowRight size={16} /></button>
    </nav>
  )
}

export default function LearnPage({ onStartTrading }) {
  const [route, setRoute] = useState(() => routeFromPath(window.location.pathname))
  const [progress, setProgress] = useState(readProgress)

  useEffect(() => {
    const onPop = () => setRoute(routeFromPath(window.location.pathname))
    window.addEventListener('popstate', onPop)
    return () => window.removeEventListener('popstate', onPop)
  }, [])

  const navigate = useCallback((next) => {
    const path = pathFor(next)
    if (window.location.pathname !== path) {
      try { window.history.pushState({}, '', path) } catch { /* sandboxed preview: keep in-memory route */ }
    }
    setRoute(next)
    window.scrollTo({ top: 0, behavior: 'smooth' })
  }, [])

  const update = useCallback((fn) => setProgress((cur) => { const nxt = fn(cur); writeProgress(nxt); return nxt }), [])
  const onAnswer = useCallback((slug, qi, oi) => update((cur) => {
    const lesson = LESSONS.find((l) => l.slug === slug)
    const answers = { ...(cur[slug]?.answers || {}), [qi]: oi }
    const complete = lesson.quiz.every((q, i) => answers[i] === q.answer)
    return { ...cur, [slug]: { answers, complete: complete || Boolean(cur[slug]?.complete) } }
  }), [update])
  const onResetQuiz = useCallback((slug) => update((cur) => ({ ...cur, [slug]: { ...cur[slug], answers: {} } })), [update])

  const lesson = route.page === 'lesson' ? LESSONS.find((l) => l.slug === route.slug) : null
  const navRef = useRef(null)
  // On phones the lesson list is a horizontal strip: keep the current lesson centred in it.
  useEffect(() => {
    const nav = navRef.current
    if (!nav || nav.scrollWidth <= nav.clientWidth) return
    const el = nav.querySelector('[aria-current="page"], .active')
    if (el) nav.scrollTo({ left: el.offsetLeft - nav.clientWidth / 2 + el.clientWidth / 2, behavior: 'smooth' })
  }, [route])
  const done = useMemo(() => LESSONS.filter((l) => progress[l.slug]?.complete).length, [progress])

  // ← / → move between lessons when not typing in a field.
  useEffect(() => {
    if (!lesson) return undefined
    const onKey = (e) => {
      if (e.target.closest?.('input, textarea, select') || e.metaKey || e.ctrlKey || e.altKey) return
      const i = LESSONS.indexOf(lesson)
      if (e.key === 'ArrowRight' && LESSONS[i + 1]) navigate({ page: 'lesson', slug: LESSONS[i + 1].slug })
      if (e.key === 'ArrowLeft' && LESSONS[i - 1]) navigate({ page: 'lesson', slug: LESSONS[i - 1].slug })
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [lesson, navigate])

  return (
    <main className="learn-page">
      {route.page === 'hub' ? <Hub progress={progress} onNavigate={navigate} onStartTrading={onStartTrading} /> : (
        <div className={`learn-layout ${lesson ? 'has-toc' : ''}`}>
          <aside className="learn-sidebar">
            <button type="button" className="learn-back" onClick={() => navigate({ page: 'hub' })}><ArrowLeft size={12} /> All tracks</button>
            <div className="learn-side-head"><span>{TRACKS[0].title}</span><em>{done}/{LESSONS.length}</em></div>
            <div className="learn-progress thin"><i style={{ width: `${(done / LESSONS.length) * 100}%` }} /></div>
            <nav aria-label="Lessons" ref={navRef}>
              {MODULES.map((m) => (
                <Fragment key={m.title}>
                  <span className={`learn-side-module ${m.sarvaex ? 'svx' : ''}`}>{m.title}</span>
                  {LESSONS.filter((l) => l.n >= m.from && l.n <= m.to).map((l) => (
                    <button key={l.slug} type="button" aria-current={lesson?.slug === l.slug ? 'page' : undefined}
                      className={`${lesson?.slug === l.slug ? 'active' : ''} ${progress[l.slug]?.complete ? 'complete' : ''}`}
                      onClick={() => navigate({ page: 'lesson', slug: l.slug })}>
                      <span>{progress[l.slug]?.complete ? <Check size={11} /> : String(l.n).padStart(2, '0')}</span>{l.short}
                    </button>
                  ))}
                </Fragment>
              ))}
              <span className="learn-side-module">Reference</span>
              <button type="button" className={route.page === 'glossary' ? 'active' : ''} onClick={() => navigate({ page: 'glossary' })}><span>{LESSONS.length + 1}</span>Glossary</button>
            </nav>
            <div className="learn-side-next"><small>Track 02</small><strong>How SarvaEX works</strong><span className="learn-badge">Coming soon</span></div>
          </aside>
          {lesson ? <LessonView key={lesson.slug} lesson={lesson} progress={progress} done={done} onAnswer={onAnswer} onResetQuiz={onResetQuiz} onNavigate={navigate} />
            : <Glossary onNavigate={navigate} />}
        </div>
      )}
    </main>
  )
}
