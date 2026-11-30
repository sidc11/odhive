import { defineConfig, devices } from '@playwright/test'

/** What a WebKitGTK web view (the desktop app's window on Linux) sends. */
const WEBKITGTK_USER_AGENT =
  'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15'

// End-to-end tests drive the real `odhive` binary (with the UI embedded) and
// the fake odoo-bin. Build both first: `pnpm build && cargo build -p odhive`.
// One service is shared by all tests, so they run one at a time.
//
// Two engines: Chromium (the browser tab) and WebKit, which on Linux is the
// WebKitGTK port the desktop app's window runs on (macOS's WKWebView is
// WebKit too). The tests change the service's state, so run one engine per
// `pnpm e2e --project=<name>` (CI runs each in its own job).
export default defineConfig({
  testDir: './e2e',
  // Real Odoo: its own config (playwright.real.config.ts).
  testIgnore: 'real/**',
  globalSetup: './e2e/global-setup.ts',
  fullyParallel: false,
  workers: 1,
  forbidOnly: !!process.env.CI,
  retries: 0,
  timeout: 60_000,
  expect: { timeout: 15_000 },
  reporter: process.env.CI ? [['list'], ['html', { open: 'never' }]] : 'list',
  use: {
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
  },
  projects: [
    { name: 'chromium', use: { ...devices['Desktop Chrome'] } },
    // As the desktop window on Linux: WebKitGTK, which says X11/Linux (so the
    // UI writes Ctrl, not ⌘), at the Safari device's size and scale 1.
    {
      name: 'webkit',
      use: {
        ...devices['Desktop Safari'],
        deviceScaleFactor: 1,
        userAgent: WEBKITGTK_USER_AGENT,
      },
    },
  ],
})
