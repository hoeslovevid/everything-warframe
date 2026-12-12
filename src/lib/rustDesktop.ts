import type { AppSettings, DisplayChoice, HotkeyRegistration, RelicScanState, RivenScanState, VoidLensApi, WorldstateSnapshot } from '../../shared/types'
import { fetchWorldstate, nextWorldstateExpiryMs } from '../../shared/worldstate'
import { emptyWorldstate } from '../hooks/useVoidLens'

const origin = 'https://everything-warframe.local'
type WebView = {
  postMessage: (message: { id: number; method: string; value?: unknown }) => void
  addEventListener: (name: 'message', handler: (event: MessageEvent<unknown>) => void) => void
}
type Response = { id?: number; event?: string; value?: unknown; error?: string }
type Pending = { accept: (value: unknown) => void; reject: (error: Error) => void; timer: number }
type NativeApi = VoidLensApi

let desktop: ReturnType<typeof desktopTransport> | undefined

function desktopTransport(webview: WebView) {
  const pending = new Map<number, Pending>()
  const events = new Map<string, Set<(value: unknown) => void>>()
  let counter = 0
  webview.addEventListener('message', ({ data }) => {
    if (!data || typeof data !== 'object') return
    const message = data as Response
    if (typeof message.event === 'string') {
      events.get(message.event)?.forEach((handler) => handler(message.value))
    } else if (typeof message.id === 'number') {
      const request = pending.get(message.id)
      if (!request) return
      pending.delete(message.id)
      window.clearTimeout(request.timer)
      if (message.error) request.reject(new Error(message.error))
      else request.accept(message.value)
    }
  })

  function invoke<T>(method: string, value?: unknown, timeout = 5000): Promise<T> {
    const id = ++counter
    return new Promise((resolve, reject) => {
      const timer = window.setTimeout(() => {
        pending.delete(id)
        reject(new Error('The desktop host did not respond.'))
      }, timeout)
      pending.set(id, { accept: (response) => resolve(response as T), reject, timer })
      try {
        webview.postMessage({ id, method, value })
      } catch (error) {
        pending.delete(id)
        window.clearTimeout(timer)
        reject(error)
      }
    })
  }

  function listen<T>(event: string, handler: (value: T) => void) {
    const listeners = events.get(event) ?? new Set<(value: unknown) => void>()
    events.set(event, listeners)
    const listener = (value: unknown) => handler(value as T)
    listeners.add(listener)
    return () => {
      listeners.delete(listener)
      if (!listeners.size) events.delete(event)
    }
  }

  return { invoke, listen }
}

export function installRustDesktopBridge() {
  const webview = (window as Window & { chrome?: { webview?: WebView } }).chrome?.webview
  if (window.location.origin !== origin || !webview?.postMessage ||
      new URLSearchParams(window.location.search).get('desktop') !== 'rust') return
  desktop = desktopTransport(webview)
  const { invoke, listen } = desktop
  let refresh: Promise<WorldstateSnapshot> | undefined
  let relicScan: RelicScanState = {
    active: false,
    scanning: false,
    scannedAt: '',
    trigger: 'none',
    error: null,
    rewards: [],
    inventoryLoaded: false,
    celebration: false,
    squadSize: null,
    scanMeta: null,
  }
  let rivenScan: RivenScanState = {
    active: false,
    scanning: false,
    scannedAt: '',
    trigger: 'none',
    error: null,
    current: null,
    reroll: null,
    recommendation: 'none',
  }
  const emptyScan = (): RelicScanState => ({
    active: false,
    scanning: false,
    scannedAt: new Date().toISOString(),
    trigger: 'manual',
    error: null,
    rewards: [],
    inventoryLoaded: false,
    celebration: false,
    squadSize: null,
    scanMeta: null,
  })
  const captureScan = async (target: 'relic' | 'rivenCurrent' | 'rivenReroll', filter: string) => {
    const frame = await invoke<{ width: number; height: number; text: string | null; backend: string }>(
      'ocr:prepare',
      { target, filter },
      12_000,
    )
    const scan = emptyScan()
    scan.scanMeta = {
      theme: `${frame.backend} ${frame.width}×${frame.height}`,
      slotHint: null,
      trimmedTo: null,
      formaSlots: 0,
    }
    scan.error = frame.text
      ? `Read: ${frame.text}`
      : 'Rust captured this region at native resolution. Install Tesseract on PATH to turn the crop into text until item matching moves into the desktop host.'
    if (target === 'relic') relicScan = scan
    return scan
  }
  const implemented = {
    getSettings: () => invoke<AppSettings>('settings:get'),
    updateSettings: (value: Partial<AppSettings>) => invoke<AppSettings>('settings:update', value),
    setModuleEnabled: (id: string, enabled: boolean) => invoke<AppSettings>('settings:setModule', { id, enabled }),
    getPrimaryDisplay: () => invoke('display:selected'),
    listDisplays: () => invoke('display:list'),
    toggleOverlay: async () => (await invoke<AppSettings>('overlay:toggle')).overlayVisible,
    setLayoutEditMode: (enabled: boolean) => invoke<AppSettings>('overlay:edit', enabled),
    getHotkeyStatus: () => invoke<HotkeyRegistration[]>('hotkeys:status'),
    getAppVersion: () => invoke<string>('app:version'),
    getOcrWarmupStatus: () => invoke('ocr:warmupStatus'),
    getInventoryStatus: async () => ({
      path: '',
      source: 'none' as const,
      consent: false,
      lastSynced: '',
      itemCount: 0,
      uniqueCount: 0,
      revision: 0,
      loaded: false,
      helperReady: false,
      helperVersion: '',
      warframeRunning: false,
      stale: true,
      staleAgeMs: null,
      platform: 'win32',
      protonPlay: false,
      error: 'Inventory sync is still on the Electron build.',
      candidates: [],
      playerLevel: null,
    }),
    getUpdateStatus: async () => ({
      supported: false,
      checking: false,
      available: false,
      downloading: false,
      downloaded: false,
      currentVersion: '0.9.96',
      latestVersion: null,
      progress: 0,
      error: null,
      message: 'Updates stay on the Electron build until the Rust host owns releases.',
    }),
    getRelicScan: async () => relicScan,
    clearRelicScan: async () => {
      relicScan = emptyScan()
      return relicScan
    },
    ackRelicCelebration: async () => {
      relicScan = { ...relicScan, celebration: false }
      return relicScan
    },
    getRivenScan: async () => rivenScan,
    getWorldstate: async () => (await invoke<WorldstateSnapshot | null>('worldstate:get')) ?? emptyWorldstate,
    refreshWorldstate: () => {
      if (!refresh) {
        refresh = invoke<Record<string, unknown>>('worldstate:fetch', undefined, 30_000)
          .then((responses) => fetchWorldstate({ responses }))
          .then((snapshot) => invoke<WorldstateSnapshot>('worldstate:publish', snapshot))
          .finally(() => { refresh = undefined })
      }
      return refresh
    },
    scanRelicRewards: () => captureScan('relic', 'relic'),
    scanRivens: async () => {
      const current = await captureScan('rivenCurrent', 'riven')
      rivenScan = {
        active: false,
        scanning: false,
        scannedAt: current.scannedAt,
        trigger: 'manual',
        error: current.error,
        current: null,
        reroll: null,
        recommendation: 'none',
      }
      return rivenScan
    },
    clearRivenScan: async () => {
      rivenScan = { ...rivenScan, active: false, scanning: false, error: null, current: null, reroll: null, recommendation: 'none' }
      return rivenScan
    },
    onSettingsChanged: (handler: (settings: AppSettings) => void) => listen('settings:changed', handler),
    onWorldstateUpdated: (handler: (snapshot: WorldstateSnapshot) => void) => listen('worldstate:updated', handler),
    onOverlayVisibilityChanged: (handler: (visible: boolean) => void) => listen('overlay:visibility', handler),
  }
  const api = new Proxy(implemented, {
    get(target, prop, receiver) {
      if (typeof prop === 'string' && prop in target) return Reflect.get(target, prop, receiver)
      if (typeof prop === 'string' && prop.startsWith('on')) return () => () => {}
      return async () => {
        throw new Error('This action is not in the Rust desktop host yet.')
      }
    },
  }) as unknown as NativeApi
  Object.defineProperty(window, 'voidlens', { value: api })
}

export function isRustDesktop() {
  return desktop !== undefined
}

export function onRustDisplaysChanged(handler: (displays: DisplayChoice[]) => void) {
  return desktop?.listen('display:changed', handler)
}

let smokeStarted = false
export function connectRustWindow(companion: boolean, runWorldstate: (quiet?: boolean) => void) {
  const bridge = desktop
  if (!bridge) return
  let smoke = false
  let cancelled = false
  let refreshTimer: number | undefined
  const scheduleRefresh = (snapshot?: WorldstateSnapshot) => {
    const now = Date.now()
    const expiry = snapshot ? nextWorldstateExpiryMs(snapshot, now) : null
    const delay = expiry === null ? 60_000 : Math.min(60_000, expiry - now + 250)
    window.clearTimeout(refreshTimer)
    refreshTimer = window.setTimeout(() => {
      runWorldstate(true)
      scheduleRefresh()
    }, delay)
  }
  const cleanups = companion ? [
    bridge.listen('desktop:smokeReady', () => {
      if (smokeStarted) return
      smokeStarted = true
      void bridge.invoke('settings:update', { opacity: 0.72, layoutEditMode: true }).catch(console.error)
    }),
    bridge.listen('desktop:smokeOverlayConfirmed', async () => {
      try {
        const before = await bridge.invoke<AppSettings>('settings:get')
        const after = await bridge.invoke<AppSettings>('settings:update', { overlayVisible: false })
        await window.voidlens?.refreshWorldstate()
        const worldstate = await window.voidlens?.getWorldstate()
        const passed = before.layoutEditMode && before.opacity === 0.72 &&
          !after.layoutEditMode && !after.overlayVisible && worldstate?.cycles[0]?.state === 'night'
        await bridge.invoke('desktop:smokeAck', passed)
      } catch (error) {
        console.error(error)
        await bridge.invoke('desktop:smokeAck', false)
      }
    }),
  ] : [
    bridge.listen<AppSettings>('settings:changed', (settings) => {
      if (smoke && settings.opacity === 0.72 && settings.layoutEditMode) {
        void bridge.invoke('desktop:smokeOverlayAck').catch(console.error)
      }
    }),
  ]
  void bridge.invoke<{ smoke: boolean }>('desktop:ready').then((response) => {
    if (cancelled) return
    smoke = response.smoke
    if (companion && !smoke) {
      cleanups.push(bridge.listen<WorldstateSnapshot>('worldstate:updated', scheduleRefresh))
      scheduleRefresh()
      runWorldstate()
    }
  }).catch(console.error)
  return () => {
    cancelled = true
    window.clearTimeout(refreshTimer)
    cleanups.forEach((cleanup) => cleanup())
  }
}
