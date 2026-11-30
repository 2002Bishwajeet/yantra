import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { defineConfig } from 'vitest/config'
import react, { reactCompilerPreset } from '@vitejs/plugin-react'
import babel from '@rolldown/plugin-babel'
import tailwindcss from '@tailwindcss/vite'

// A bail-out is otherwise silent: panicThreshold defaults to "none", so a
// component the compiler declined builds, exits 0, and is emitted unchanged.
const logger = {
  logEvent(
    filename: string | null,
    event: { kind: string; detail?: { reason?: string } },
  ) {
    if (event.kind !== 'CompileSuccess') {
      console.warn(
        `react-compiler: ${event.kind} in ${filename ?? '<unknown>'}: ${event.detail?.reason ?? ''}`,
      )
    }
  },
}

export default defineConfig({
  plugins: [
    react(),
    babel({ presets: [reactCompilerPreset({ logger })] }),
    tailwindcss(),
  ],
  resolve: {
    alias: [
      { find: '@', replacement: fileURLToPath(new URL('./src', import.meta.url)) },
      // Both keep the diff panel from putting hundreds of Shiki files in dist.
      { find: /^shiki$/, replacement: fileURLToPath(new URL('./src/screens/session/diff/shiki.ts', import.meta.url)) },
      { find: /^shiki\/wasm$/, replacement: fileURLToPath(new URL('./src/screens/session/diff/noWasm.ts', import.meta.url)) },
      {
        find: /^@pierre\/theming\/themes$/,
        replacement: fileURLToPath(new URL('./src/screens/session/diff/themes.ts', import.meta.url)),
      },
    ],
  },
  build: {
    rolldownOptions: {
      output: {
        // Y-842: the guest page shares the chat's markdown, so Rolldown moves it out of the chat's
        // chunk into a shared one. The diff viewer needs these few modules out of it. In a chunk of
        // their own, the panel's budget counts them and not the whole markdown.
        codeSplitting: {
          groups: [
            {
              name: 'diff-shared',
              test: /\/screens\/session\/diff\/editors\.ts$|\/node_modules\/(?:property-information|space-separated-tokens|comma-separated-tokens|ccount|hast-util-whitespace)\//,
            },
          ],
        },
      },
    },
  },
  // yantrad binds this machine's Tailscale addresses and refuses loopback
  // (R-22), so `npm run dev` supplies the real target.
  server: {
    // Y-788: loopback unless `--host` asks. Vite's default, `localhost`, can resolve to ::1.
    host: '127.0.0.1',
    // A phone or a Mac on the tailnet opens the dev server by its MagicDNS
    // name, which Vite refuses unless the host is listed.
    allowedHosts: ['.ts.net'],
    proxy: {
      // `ws`, because the terminal is an upgrade on this same prefix and the
      // string form of a proxy entry forwards only the plain requests.
      '/api': {
        target: process.env.YANTRA_API ?? 'http://127.0.0.1:7717',
        ws: true,
      },
    },
  },
  // Y-785: the e2e suite reads the built page under yantrad's policy, so a screen it
  // breaks fails console.spec.ts. Not the dev server: its HMR preamble is inline.
  preview: {
    headers: {
      'Content-Security-Policy': readFileSync(new URL('../crates/yantrad/src/web/policy.txt', import.meta.url), 'utf8').trim(),
    },
  },
  test: {
    environment: 'jsdom',
    setupFiles: ['src/test/setup.ts'],
    // The build loop runs up to three rows' suites on one box, and a loaded box takes mid-file tests to about 4 s.
    testTimeout: 15_000,
    // Playwright's specs live under e2e/ and refuse Vitest's runner.
    exclude: ['e2e/**', 'node_modules/**', 'dist/**', 'design/**'],
    // R14 §2.1: the colour package's own imports lack `.js`, so Node refuses
    // them and only Vite's resolver loads it.
    server: { deps: { inline: ['@material/material-color-utilities'] } },
  },
})
