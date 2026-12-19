import { defineConfig } from '@playwright/test'

export default defineConfig({
  testDir: 'e2e',
  outputDir: 'build/e2e',
  workers: 1,
  timeout: 60_000,
  reporter: 'line',
  // Quota: 本机只安装了 Edge（无 Chrome），e2e 统一用系统 Edge 渠道；可用 PW_CHANNEL 覆盖。
  // Quota: 1420 落在 Windows 系统保留端口段（1386-1485）内无法监听，开发端口改为 5173。
  use: { baseURL: 'http://127.0.0.1:5173', channel: (process.env.PW_CHANNEL as 'chrome' | 'msedge') || 'msedge', viewport: { width: 460, height: 612 } },
  webServer: { command: 'npm run dev', url: 'http://127.0.0.1:5173', reuseExistingServer: false },
})
