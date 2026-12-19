import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'

export default defineConfig({
  plugins: [vue()],
  clearScreen: false,
  // 桌面壳与构建产物不参与前端热更新或依赖扫描。
  server: {
    watch: {
      ignored: ['**/src-tauri/**', '**/build/**', '**/dist*/**'],
    },
  },
  optimizeDeps: { entries: ['index.html'] },
  // 前端清理构建目录时不能碰同级的 Windows 程序及其 data 目录。
  build: { target: 'es2022', outDir: 'dist/frontend' },
})
