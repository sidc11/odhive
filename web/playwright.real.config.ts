import { defineConfig } from '@playwright/test'

// End-to-end on a real Odoo (see e2e/real/real-odoo.spec.ts): API only, no
// browser. Build `odhive` first: `pnpm build && cargo build -p odhive`.
export default defineConfig({
  testDir: './e2e/real',
  fullyParallel: false,
  workers: 1,
  forbidOnly: !!process.env.CI,
  retries: 0,
  reporter: 'list',
})
