<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from 'vue'

// 主面板背景的轻量粒子星图：低透明度、低帧率负担、不影响文字对比度。
const canvas = ref<HTMLCanvasElement | null>(null)
let frame = 0
let stop = false
let resizeObserver: ResizeObserver | null = null

type Particle = {
  x: number
  y: number
  vx: number
  vy: number
  r: number
  hue: number
  alpha: number
  phase: number
  speed: number
}

onMounted(() => {
  const el = canvas.value
  if (!el) return
  const ctx = el.getContext('2d')
  if (!ctx) return

  const reduced = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ?? false
  let width = 0
  let height = 0
  let dpr = 1
  let particles: Particle[] = []

  const seed = () => {
    const count = Math.max(18, Math.min(34, Math.round((width * height) / 9000)))
    particles = Array.from({ length: count }, () => ({
      x: Math.random() * width,
      y: Math.random() * height,
      vx: (Math.random() - 0.5) * 0.16,
      vy: (Math.random() - 0.5) * 0.16,
      r: 0.7 + Math.random() * 1.5,
      hue: [206, 222, 258, 188][Math.floor(Math.random() * 4)],
      alpha: 0.22 + Math.random() * 0.34,
      phase: Math.random() * Math.PI * 2,
      speed: 0.006 + Math.random() * 0.012,
    }))
    el.dataset.particles = String(count)
  }

  const resize = () => {
    const rect = el.getBoundingClientRect()
    width = Math.max(1, rect.width)
    height = Math.max(1, rect.height)
    dpr = Math.min(window.devicePixelRatio || 1, 2)
    el.width = Math.round(width * dpr)
    el.height = Math.round(height * dpr)
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0)
    seed()
    if (reduced) draw(0)
  }

  const draw = (time: number) => {
    ctx.clearRect(0, 0, width, height)
    const light = document.documentElement.dataset.theme === 'light'
    const linkAlpha = light ? 0.1 : 0.14
    const maxLink = Math.min(92, Math.max(64, width * 0.17))

    // 连线：仅连接较近的粒子，避免整屏网格化。
    for (let i = 0; i < particles.length; i++) {
      const a = particles[i]
      for (let j = i + 1; j < particles.length; j++) {
        const b = particles[j]
        const dx = a.x - b.x
        const dy = a.y - b.y
        const d2 = dx * dx + dy * dy
        if (d2 > maxLink * maxLink) continue
        const d = Math.sqrt(d2)
        const strength = (1 - d / maxLink) * linkAlpha
        ctx.strokeStyle = `hsla(${(a.hue + b.hue) / 2}, 88%, ${light ? 52 : 68}%, ${strength})`
        ctx.lineWidth = 0.6
        ctx.beginPath()
        ctx.moveTo(a.x, a.y)
        ctx.lineTo(b.x, b.y)
        ctx.stroke()
      }
    }

    for (const p of particles) {
      if (!reduced) {
        p.x += p.vx
        p.y += p.vy
        if (p.x < -8) p.x = width + 8
        if (p.x > width + 8) p.x = -8
        if (p.y < -8) p.y = height + 8
        if (p.y > height + 8) p.y = -8
      }
      const twinkle = reduced ? 1 : 0.72 + 0.28 * Math.sin(time * p.speed + p.phase)
      const alpha = p.alpha * twinkle * (light ? 0.72 : 1)
      const glow = ctx.createRadialGradient(p.x, p.y, 0, p.x, p.y, p.r * 4)
      glow.addColorStop(0, `hsla(${p.hue}, 95%, ${light ? 50 : 72}%, ${alpha})`)
      glow.addColorStop(1, `hsla(${p.hue}, 95%, 60%, 0)`)
      ctx.fillStyle = glow
      ctx.beginPath()
      ctx.arc(p.x, p.y, p.r * 4, 0, Math.PI * 2)
      ctx.fill()
      ctx.fillStyle = `hsla(${p.hue}, 100%, ${light ? 46 : 86}%, ${Math.min(1, alpha * 1.5)})`
      ctx.beginPath()
      ctx.arc(p.x, p.y, p.r, 0, Math.PI * 2)
      ctx.fill()
    }
  }

  const loop = (time: number) => {
    if (stop) return
    if (!document.hidden) draw(time)
    frame = requestAnimationFrame(loop)
  }

  resizeObserver = new ResizeObserver(() => resize())
  resizeObserver.observe(el)
  resize()

  if (!reduced) frame = requestAnimationFrame(loop)
})

onBeforeUnmount(() => {
  stop = true
  cancelAnimationFrame(frame)
  resizeObserver?.disconnect()
})
</script>

<template>
  <canvas ref="canvas" class="particles" aria-hidden="true"></canvas>
</template>

<style scoped>
.particles {
  position: absolute;
  inset: 0;
  z-index: -1;
  width: 100%;
  height: 100%;
  pointer-events: none;
  opacity: 0.9;
  mask-image: radial-gradient(120% 105% at 50% 0%, #000 35%, rgba(0, 0, 0, 0.35) 100%);
}
:global(:root[data-theme='light']) .particles {
  opacity: 0.62;
}
</style>