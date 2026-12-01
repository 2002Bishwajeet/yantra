import { lazy, Suspense, useEffect, useState } from 'react'
import { QueryClientProvider } from '@tanstack/react-query'
import { createBrowserHistory, RouterProvider } from '@tanstack/react-router'
import { ErrorBoundary } from 'react-error-boundary'
import { makeQueryClient } from '@/api/client'
import { followPush } from '@/api/push'
import { useSignedOut } from '@/api/signedIn'
import { GuestFailed } from '@/multiplayer/GuestFailed'
import { type AppRouter, getRouter } from '@/router'

/** The page is the router's — `Shell` in `shell/` is the chrome and the
 *  `<Outlet/>`. A router is made per mount rather than once per module: it holds
 *  the history subscription and the match state, and a test that reused them
 *  would start where the last one finished. The query cache is the same kind of
 *  thing, so it is made the same way, and the router carries it as context so
 *  a loader can warm a read. */
const SignIn = lazy(() => import('@/screens/sign-in/SignIn').then((module) => ({ default: module.SignIn })))
class ChunkError extends Error {}
const Guest = lazy(() =>
  import('@/multiplayer/Guest').then(
    (module) => ({ default: module.Guest }),
    (cause: unknown) => {
      throw new ChunkError('the guest page did not load', { cause })
    },
  ),
)

/** The code of a guest link, `/join/<code>` (ADR-0048 decision 1). */
function guestCode(path: string): string | null {
  return /^\/join\/([^/]+)\/?$/.exec(path)?.[1] ?? null
}

function Owner({ router }: { router?: AppRouter }) {
  const [client] = useState(makeQueryClient)
  const [made] = useState(() => router ?? getRouter(createBrowserHistory(), client))
  const out = useSignedOut()
  useEffect(() => followPush((path) => made.history.push(path)), [made])
  return (
    <QueryClientProvider client={client}>
      {/* ADR-0044: while the daemon says 401, the sign-in screen takes the page.
          The router stays made, so a sign-in lands back where it was. */}
      {out ? (
        <Suspense fallback={null}>
          <SignIn />
        </Suspense>
      ) : (
        <RouterProvider router={made} />
      )}
    </QueryClientProvider>
  )
}

export default function App({ router }: { router?: AppRouter }) {
  // ADR-0048 decision 4: a guest gets one page and no router, so no other route exists for it.
  const [code] = useState(() => guestCode(location.pathname))
  if (code === null) return <Owner router={router} />
  return (
    // The kit's boundary asks the router and Query, and a guest has neither.
    <ErrorBoundary fallbackRender={({ error }) => <GuestFailed kind={error instanceof ChunkError ? 'chunk' : 'broke'} />}>
      <Suspense fallback={null}>
        <Guest code={code} />
      </Suspense>
    </ErrorBoundary>
  )
}
