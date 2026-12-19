import { test, expect } from '@playwright/test'
import { activitySeries } from '../src/activity'
import { railOutline, railPlacement } from '../src/railGeometry'

test('分时粒度和输入顺序不改变用量或单模型加权均速', () => {
  const rows = Array.from({ length: 1440 }, (_, minute) => ({
    minute,
    at: minute * 60000,
    model: minute % 2 ? 'one' : 'two',
    read: minute % 37,
    miss: minute % 11,
    output: 199 + (minute % 101),
    duration: [999, 1000, 2210, 3600000, 3600001, null, 2000][minute % 7],
  }))
  const baseline = activitySeries(rows, 1)
  const total = rows.reduce((sum, r) => sum + r.read + r.miss + r.output, 0)
  const reversed = [...rows].reverse()
  for (let interval = 1; interval <= 60; interval++) {
    const data = activitySeries(reversed, interval)
    expect(data.total).toBe(total)
    expect(data.points.reduce((sum, p) => sum + p.total, 0)).toBe(total)
    expect(data.rate).toBe(baseline.rate)
    expect(data.models.map((m) => m.name).sort()).toEqual(['one', 'two'])
    for (const m of data.models) {
      const requests = rows.filter(
        (r) =>
          r.model === m.name &&
          r.output >= 200 &&
          r.duration != null &&
          r.duration >= 1000 &&
          r.duration <= 3600000,
      )
      const avg =
        (1000 * requests.reduce((sum, r) => sum + r.output, 0)) /
        requests.reduce((sum, r) => sum + r.duration!, 0)
      expect(m.avg).toBeCloseTo(avg, 10)
      expect(m.peak).toBeGreaterThanOrEqual(m.avg)
      const last = new Map(requests.map((r) => [r.minute - (r.minute % interval), r.at]))
      expect(m.points.map((p) => [p.minute, p.at])).toEqual([...last])
    }
  }
})

