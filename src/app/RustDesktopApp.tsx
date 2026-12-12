import { useCallback, useEffect, useRef, useState } from 'react'
import {
  DisplayChoice, HotkeyRegistration, MODULE_META, ModuleId, PanelAnchor, WORLDSTATE_MODULE_IDS,
} from '../../shared/types'
import { OverlayLayoutStage } from '../components/OverlayLayoutStage'
import { useColorTheme } from '../hooks/useColorTheme'
import { NowProvider } from '../hooks/NowContext'
import { useSettings, useWorldstate } from '../hooks/useVoidLens'
import { connectRustWindow, onRustDisplaysChanged } from '../lib/rustDesktop'
import { LayoutEditor } from './companion/LayoutEditor'
import '../styles/companion.css'
import '../styles/overlay.css'
import '../styles/rust-desktop.css'

const liveModules = WORLDSTATE_MODULE_IDS.filter((id) => id !== 'relicRecommend')

export function RustDesktopApp({ mode }: { mode: 'companion' | 'overlay' }) {
  const { settings, ready, updateSettings, setModuleEnabled } = useSettings()
  const { data, loading, error, refresh } = useWorldstate()
  const [displays, setDisplays] = useState<DisplayChoice[]>([])
  const [hotkeys, setHotkeys] = useState<HotkeyRegistration[]>([])
  const [nativeError, setNativeError] = useState('')
  useColorTheme(settings.colorTheme, settings.customPalette)

  const apply = useCallback((action: Promise<unknown>) => {
    setNativeError('')
    void action.catch((reason: unknown) => setNativeError(reason instanceof Error ? reason.message : String(reason)))
  }, [])

  useEffect(() => connectRustWindow(mode === 'companion', refresh), [mode, refresh])
  useEffect(() => {
    if (mode !== 'companion') return
    apply(window.voidlens.listDisplays().then(setDisplays))
    apply(window.voidlens.getHotkeyStatus().then(setHotkeys))
    return onRustDisplaysChanged(setDisplays)
  }, [mode, apply])

  if (!ready) return null
  if (mode === 'overlay') {
    return settings.overlayVisible
      ? <RustOverlay settings={settings} data={data} />
      : null
  }

  const backendStatus = error || data.error
  const editShortcut = hotkeys.find((item) => item.id === 'editLayout')?.registered
  const visibilityShortcut = hotkeys.find((item) => item.id === 'toggleOverlay')?.registered
  return (
    <main className="companion-root rust-companion">
      <header className="rust-companion__heading">
        <div>
          <h1>Everything Warframe</h1>
          <p>Windows Rust preview · Overlay layout and live worldstate</p>
        </div>
        <div className="rust-companion__buttons">
          <button className="btn" aria-pressed={settings.overlayVisible} onClick={() => apply(window.voidlens.toggleOverlay())}>
            {settings.overlayVisible ? 'Hide overlay' : 'Show overlay'}
          </button>
          <button className="btn" aria-pressed={settings.layoutEditMode} onClick={() => apply(window.voidlens.setLayoutEditMode(!settings.layoutEditMode))}>
            {settings.layoutEditMode ? 'Lock panels' : 'Move panels'}
          </button>
        </div>
      </header>
      <div className="rust-companion__controls">
        <label htmlFor="rust-display">Overlay display</label>
        <select
          id="rust-display"
          value={displays.some((display) => display.id === settings.ocrDisplayId) ? settings.ocrDisplayId! : ''}
          onChange={(event) => apply(updateSettings({ ocrDisplayId: event.target.value ? Number(event.target.value) : null }))}
        >
          <option value="">Primary display</option>
          {displays.map((display) => (
            <option key={display.id} value={display.id}>{display.label} · {display.width} × {display.height}</option>
          ))}
        </select>
        <button className="btn" disabled={loading} onClick={() => void refresh()}>
          {loading ? 'Refreshing worldstate…' : 'Refresh worldstate'}
        </button>
      </div>
      <fieldset className="rust-companion__modules">
        <legend>Live panels</legend>
        {liveModules.map((id) => (
          <label key={id}>
            <input type="checkbox" checked={settings.modules[id]} onChange={(event) => apply(setModuleEnabled(id, event.target.checked))} />
            {MODULE_META[id].label}
          </label>
        ))}
      </fieldset>
      {nativeError || backendStatus ? <p role="status">{nativeError || backendStatus}</p> : null}
      <p className="rust-companion__shortcuts">
        {visibilityShortcut ? <>Show or hide <kbd>{visibilityShortcut}</kbd> · </> : null}
        {editShortcut ? <>Move or lock <kbd>{editShortcut}</kbd></> : 'Use Move panels to unlock the overlay.'}
      </p>
      <section aria-label="Overlay layout">
        <LayoutEditor
          key={settings.ocrDisplayId ?? displays.find((display) => display.isPrimary)?.id}
          availableModules={liveModules}
          settingsModules={settings.modules}
          panelAnchors={settings.panelAnchors}
          opacity={settings.opacity}
          moduleOpacity={settings.moduleOpacity}
          overlayScale={settings.overlayScale}
          fissureTiers={settings.fissureTiers}
          interactionHotkey={editShortcut ?? ''}
          liveData={data}
          onSaveAnchors={(anchors) => apply(updateSettings({ panelAnchors: anchors }))}
        />
      </section>
    </main>
  )
}

function RustOverlay({ settings, data }: {
  settings: ReturnType<typeof useSettings>['settings']
  data: ReturnType<typeof useWorldstate>['data']
}) {
  const [anchors, setAnchors] = useState(settings.panelAnchors)
  const [lockError, setLockError] = useState('')
  const saving = useRef(false)
  useEffect(() => {
    if (!saving.current) setAnchors(settings.panelAnchors)
  }, [settings.panelAnchors])

  const move = (value: Partial<Record<ModuleId, PanelAnchor>>) => {
    saving.current = true
    setAnchors(value)
  }
  const commit = (value: Partial<Record<ModuleId, PanelAnchor>>) => {
    void window.voidlens.updateSettings({ panelAnchors: value }).then((next) => setAnchors(next.panelAnchors))
      .catch((error) => {
        console.error(error)
        setAnchors(settings.panelAnchors)
      }).finally(() => { saving.current = false })
  }
  const lock = () => {
    void window.voidlens.setLayoutEditMode(false).catch((error: unknown) => {
      setLockError(error instanceof Error ? error.message : String(error))
    })
  }

  return (
    <NowProvider active intervalMs={1000}>
      <OverlayLayoutStage
        mode="live"
        editable={settings.layoutEditMode}
        modules={liveModules.filter((id) => settings.modules[id])}
        data={data}
        anchors={anchors}
        opacity={settings.opacity}
        moduleOpacity={settings.moduleOpacity}
        overlayScale={settings.overlayScale}
        fissureTiers={settings.fissureTiers}
        hint={settings.layoutEditMode ? 'Drag to move panels. Lock the overlay when finished.' : undefined}
        onAnchorsChange={move}
        onAnchorsCommit={commit}
      />
      {settings.layoutEditMode ? (
        <div className="rust-overlay-lock">
          <button className="btn" onClick={lock}>Lock overlay</button>
          {lockError ? <span role="alert">{lockError}</span> : null}
        </div>
      ) : null}
    </NowProvider>
  )
}
