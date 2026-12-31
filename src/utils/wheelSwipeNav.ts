export type SwipeDirection = 'next' | 'prev'

export interface WheelSwipeResult {
  /** 是否应阻止浏览器默认水平滚动/手势 */
  preventDefault: boolean
  /** 触发的切换方向，未触发时为 null */
  direction: SwipeDirection | null
}

export interface WheelSwipeOptions {
  /** 触发切换所需的累计水平滑动距离（px） */
  threshold?: number
  /** 两次水平事件间隔超过该时长（ms）视为上一次手势（含惯性）已结束 */
  idleResetMs?: number
  /** 触发后允许反向滑动提前解锁的最短间隔（ms） */
  reverseCooldownMs?: number
  /** 触发后允许同向重新发力提前解锁的最短间隔（ms） */
  reaccelCooldownMs?: number
}

/**
 * 触摸板水平滑动切换笔记状态机。
 *
 * 解决 macOS 触摸板一次轻扫产生长达数百毫秒的惯性（momentum）wheel 事件、
 * 导致单次滑动连续触发多次翻页的问题：
 * 1. 需要累计水平位移达到阈值才触发，避免斜向滚动或轻触误切；
 * 2. 触发后进入锁定态，吞掉本次手势剩余滑动与全部惯性事件；
 * 3. 直到连续 idleResetMs 无水平事件，或检测到明确反向滑动 / 冷却后明显同向再加速，才解锁下一次切换。
 */
export function createWheelSwipeNavigator(options: WheelSwipeOptions = {}) {
  const threshold = options.threshold ?? 45
  const idleResetMs = options.idleResetMs ?? 220
  const reverseCooldownMs = options.reverseCooldownMs ?? 120
  const reaccelCooldownMs = options.reaccelCooldownMs ?? 350

  let locked = false
  let lockedDirection = 0 // 1 for next (deltaX > 0), -1 for prev (deltaX < 0)
  let lockedAt = 0
  let lastEventAt = 0
  let accumulatedX = 0
  let lastAbsDeltaX = 0
  let peakAbsDeltaX = 0
  let hasDecelerated = false

  function reset() {
    locked = false
    lockedDirection = 0
    lockedAt = 0
    lastEventAt = 0
    accumulatedX = 0
    lastAbsDeltaX = 0
    peakAbsDeltaX = 0
    hasDecelerated = false
  }

  function handleWheel(
    deltaX: number,
    deltaY: number,
    now: number = performance.now()
  ): WheelSwipeResult {
    const absX = Math.abs(deltaX)
    const absY = Math.abs(deltaY)

    // 长时间无水平事件，视为上一次手势（含惯性）已结束
    if (lastEventAt > 0 && now - lastEventAt >= idleResetMs) {
      reset()
    }

    if (locked) {
      // 明确垂直滚动时放行，不阻塞用户阅读新笔记
      if (absX === 0 || absY > absX) {
        return { preventDefault: false, direction: null }
      }

      lastEventAt = now
      const sign = Math.sign(deltaX)
      const elapsedSinceLock = now - lockedAt

      // 情况 1：用户主动反向滑动，提前解锁并开始累计反向位移
      if (sign !== lockedDirection && elapsedSinceLock >= reverseCooldownMs && absX >= 6) {
        locked = false
        lockedDirection = 0
        accumulatedX = deltaX
        lastAbsDeltaX = absX
        peakAbsDeltaX = absX
        hasDecelerated = false
        return { preventDefault: true, direction: null }
      }

      // 情况 2：冷却期已过、此前已减速，且同向速度出现明显跃升，视为用户发起了新一次同向滑动
      if (
        sign === lockedDirection &&
        elapsedSinceLock >= reaccelCooldownMs &&
        hasDecelerated &&
        absX >= 18 &&
        lastAbsDeltaX > 0 &&
        absX > lastAbsDeltaX * 1.8
      ) {
        locked = false
        lockedDirection = 0
        accumulatedX = deltaX
        lastAbsDeltaX = absX
        peakAbsDeltaX = absX
        hasDecelerated = false
        return { preventDefault: true, direction: null }
      }

      // 追踪减速过程：记录峰值并在速度回落后标记已进入惯性/减速段
      if (absX > peakAbsDeltaX) {
        peakAbsDeltaX = absX
      } else if (absX < lastAbsDeltaX || absX <= peakAbsDeltaX * 0.7) {
        hasDecelerated = true
      }

      lastAbsDeltaX = absX
      return { preventDefault: true, direction: null }
    }

    // 非锁定态：只响应明确水平主导的滑动，避免上下滚动带轻微斜向时误触
    if (absX < 2 || absX <= absY * 1.2) {
      // 明确垂直滚动时清零残余水平累计
      if (absY > absX) {
        accumulatedX = 0
      }
      return { preventDefault: false, direction: null }
    }

    lastEventAt = now

    // 未触发前方向翻转，重新累计
    if (accumulatedX !== 0 && Math.sign(deltaX) !== Math.sign(accumulatedX)) {
      accumulatedX = 0
    }

    accumulatedX += deltaX

    if (Math.abs(accumulatedX) >= threshold) {
      const direction: SwipeDirection = accumulatedX > 0 ? 'next' : 'prev'
      locked = true
      lockedDirection = accumulatedX > 0 ? 1 : -1
      lockedAt = now
      accumulatedX = 0
      lastAbsDeltaX = absX
      peakAbsDeltaX = absX
      hasDecelerated = false
      return { preventDefault: true, direction }
    }

    return { preventDefault: true, direction: null }
  }

  return {
    handleWheel,
    reset,
  }
}
