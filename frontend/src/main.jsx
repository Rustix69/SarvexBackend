import { StrictMode, lazy, Suspense } from 'react'
import { createRoot } from 'react-dom/client'
import './index.css'

const App = lazy(() => import('./App.jsx'))
const AdminApp = lazy(() => import('./AdminApp.jsx'))

const path = window.location.pathname
const isAdmin = path === '/admin' || path.startsWith('/admin/')

// "/" is the marketing landing page (a standalone page in /public); the app lives on /discover and the other routes.
function Landing() {
  return <iframe title="SarvaEX" src="/landing.html" style={{ position: 'fixed', inset: 0, width: '100%', height: '100%', border: 0, background: '#0a0a0a' }} />
}

createRoot(document.getElementById('root')).render(
  <StrictMode>
    {isAdmin ? <Suspense fallback={null}><AdminApp /></Suspense> : path === '/' ? <Landing /> : <Suspense fallback={null}><App /></Suspense>}
  </StrictMode>,
)
