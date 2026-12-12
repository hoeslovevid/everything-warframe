use crate::capture;
use crate::webview::{self, Controller, Environment, Loader, View};
use everything_warframe_ocr::{prepare, Crop, Filter, MAX_PIXELS};
use serde_json::{json, Map, Value};
use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmExtendFrameIntoClientArea;
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, VK_TAB,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

type Result<T> = std::result::Result<T, String>;
const SETTINGS_FILE: &str = "preview-settings.json";
const HOTKEY_OVERLAY: i32 = 1;
const HOTKEY_EDIT: i32 = 2;
const HOTKEY_COMPANION: i32 = 3;
const SMOKE_TIMER: usize = 100;
const WORLDSTATE_RESULT: u32 = WM_APP + 1;
type WorldstateResult = (u64, Result<Value>);
const OVERLAY_PASSIVE: u32 = WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_NOACTIVATE;
const OBJECT_PATCHES: &[&str] = &[
    "modules",
    "panelAnchors",
    "moduleOpacity",
    "ocrScanRegions",
    "customPalette",
];

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

fn app() -> Option<Rc<App>> {
    APP.with(|slot| slot.borrow().clone())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Companion,
    Overlay,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Companion => "companion",
            Self::Overlay => "overlay",
        }
    }
}

#[derive(Clone)]
struct Display {
    id: u32,
    label: String,
    bounds: RECT,
    scale: f64,
    primary: bool,
}

impl Display {
    fn width(&self) -> i32 {
        self.bounds.right - self.bounds.left
    }
    fn height(&self) -> i32 {
        self.bounds.bottom - self.bounds.top
    }

    fn json(&self) -> Value {
        json!({
            "id": self.id, "label": self.label, "isPrimary": self.primary, "scaleFactor": self.scale,
            "width": (f64::from(self.width()) / self.scale).round(),
            "height": (f64::from(self.height()) / self.scale).round(),
        })
    }
}

fn displays() -> Vec<Display> {
    unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> i32 {
        let Some(output) = (data as *mut Vec<Display>).as_mut() else {
            return 0;
        };
        let mut info: MONITORINFOEXW = std::mem::zeroed();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(monitor, &mut info.monitorInfo) == 0 {
            return 1;
        }
        let name = String::from_utf16_lossy(&info.szDevice)
            .trim_end_matches('\0')
            .to_owned();
        let id = name.bytes().fold(2166136261u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(16777619)
        });
        let mut x = 96;
        let mut y = 96;
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) < 0 || x == 0 {
            x = 96;
        }
        let label = name
            .strip_prefix(r"\\.\")
            .unwrap_or(&name)
            .replace("DISPLAY", "Display ");
        output.push(Display {
            id,
            label,
            bounds: info.monitorInfo.rcMonitor,
            scale: f64::from(x) / 96.0,
            primary: info.monitorInfo.dwFlags & 1 != 0,
        });
        1
    }
    let mut output = Vec::<Display>::new();
    unsafe {
        EnumDisplayMonitors(
            null_mut(),
            null(),
            Some(add),
            (&mut output as *mut Vec<Display>) as LPARAM,
        );
    }
    output.sort_by_key(|display| !display.primary);
    output
}

struct Window {
    hwnd: HWND,
    view: RefCell<Option<View>>,
    ready: Cell<bool>,
}

impl Window {
    fn resize(&self) {
        let mut bounds: RECT = unsafe { std::mem::zeroed() };
        if unsafe { GetClientRect(self.hwnd, &mut bounds) } != 0 {
            if let Ok(view) = self.view.try_borrow() {
                if let Some(view) = view.as_ref() {
                    view.resize(bounds);
                }
            }
        }
    }

    fn post(&self, value: &Value) {
        if let Some(view) = self.view.borrow().as_ref() {
            if let Err(error) = view.post(&value.to_string()) {
                eprintln!("{error}");
            }
        }
    }
}

struct App {
    companion: Window,
    overlay: Window,
    assets: PathBuf,
    data: PathBuf,
    settings: RefCell<Value>,
    editing: Cell<bool>,
    registered: Vec<i32>,
    worldstate: RefCell<Value>,
    worldstate_request: Cell<Option<u64>>,
    worldstate_sender: Sender<WorldstateResult>,
    worldstate_results: Receiver<WorldstateResult>,
    smoke: bool,
}

impl App {
    fn window(&self, kind: Kind) -> &Window {
        match kind {
            Kind::Companion => &self.companion,
            Kind::Overlay => &self.overlay,
        }
    }

    fn snapshot(&self) -> Value {
        let mut snapshot = self.settings.borrow().clone();
        snapshot["layoutEditMode"] = json!(self.editing.get());
        snapshot
    }

    fn selected_display(&self, monitors: &[Display]) -> Option<Display> {
        let selection = self.settings.borrow()["ocrDisplayId"].as_u64();
        monitors
            .iter()
            .find(|display| Some(u64::from(display.id)) == selection)
            .or_else(|| monitors.first())
            .cloned()
    }

    fn show_overlay(&self) {
        let Some(display) = self.selected_display(&displays()) else {
            return;
        };
        let visible = self.overlay.ready.get()
            && !self.smoke
            && self.settings.borrow()["overlayVisible"].as_bool() == Some(true);
        let hwnd = self.overlay.hwnd;
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let next = if self.editing.get() {
                style & !OVERLAY_PASSIVE
            } else {
                style | OVERLAY_PASSIVE
            };
            if next != style {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next as isize);
                if !self.editing.get() {
                    SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
                }
            }
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                display.bounds.left,
                display.bounds.top,
                display.width(),
                display.height(),
                SWP_NOACTIVATE
                    | SWP_FRAMECHANGED
                    | if visible {
                        SWP_SHOWWINDOW
                    } else {
                        SWP_HIDEWINDOW
                    },
            );
        }
        if let Some(view) = self.overlay.view.borrow().as_ref() {
            view.show(visible);
        }
    }

    fn broadcast(&self, event: &str, value: Value) {
        let message = json!({"event": event, "value": value});
        self.companion.post(&message);
        self.overlay.post(&message);
    }

    fn save(&self, mut patch: Map<String, Value>) -> Result<Value> {
        let previous = self.settings.borrow()["overlayVisible"]
            .as_bool()
            .unwrap_or(false);
        let mut next = self.settings.borrow().clone();
        let edit = patch.remove("layoutEditMode");
        if edit.as_ref().is_some_and(|v| !v.is_boolean()) {
            return Err("Layout edit mode must be true or false".into());
        }
        if edit == Some(json!(true)) {
            patch.insert("overlayVisible".into(), json!(true));
        }
        apply_patch(&mut next, &patch)?;
        if next != *self.settings.borrow() {
            let path = self.data.join(SETTINGS_FILE);
            let temp = path.with_extension(format!("{}.tmp", std::process::id()));
            let bytes = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
            fs::write(&temp, bytes).map_err(|e| format!("Write desktop settings: {e}"))?;
            fs::rename(&temp, &path).map_err(|e| format!("Save desktop settings: {e}"))?;
            self.settings.replace(next);
        }
        let visible = self.settings.borrow()["overlayVisible"]
            .as_bool()
            .unwrap_or(false);
        self.editing
            .set(visible && edit.and_then(|v| v.as_bool()).unwrap_or(self.editing.get()));
        self.show_overlay();
        let snapshot = self.snapshot();
        self.broadcast("settings:changed", snapshot.clone());
        if visible != previous {
            self.broadcast("overlay:visibility", json!(visible));
        }
        Ok(snapshot)
    }

    fn prepare_ocr(&self, value: &Value) -> Result<Value> {
        let list = displays();
        let display = self
            .selected_display(&list)
            .ok_or("No display is available")?;
        let (x, y, w, h) = scan_region(value, &self.settings.borrow());
        let width = ((f64::from(display.width()) * w) as i32).clamp(8, display.width());
        let height = ((f64::from(display.height()) * h) as i32).clamp(8, display.height());
        let left = display.bounds.left + (f64::from(display.width()) * x) as i32;
        let top = display.bounds.top + (f64::from(display.height()) * y) as i32;
        if (width as usize) * (height as usize) > MAX_PIXELS {
            return Err("Scan region is too large".into());
        }
        unsafe {
            ShowWindow(self.overlay.hwnd, SW_HIDE);
            ShowWindow(self.companion.hwnd, SW_SHOWMINNOACTIVE);
        }
        let captured = capture::capture_bgra(RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        });
        self.show_overlay();
        let (_, _, pixels) = captured?;
        let filter = match value.get("filter").and_then(Value::as_str).unwrap_or("adaptive") {
            "contrast" => Filter::Contrast,
            "riven" => Filter::Riven,
            "relic" => Filter::RelicEquinox,
            _ => Filter::Adaptive,
        };
        let crop = Crop {
            pixels: &pixels,
            width: width as usize,
            height: height as usize,
            bgra: true,
        };
        let pgm = prepare(crop, filter, 0).ok_or("OCR preparation rejected this crop")?;
        let text = recognize_with_tesseract(&pgm);
        Ok(json!({
            "width": width,
            "height": height,
            "bytes": pgm.len(),
            "text": text,
            "backend": "rust",
        }))
    }

    fn hotkey(&self, id: i32) {
        let result = match id {
            HOTKEY_OVERLAY => self.invoke(Kind::Companion, "overlay:toggle", &Value::Null),
            HOTKEY_EDIT => self.save(object(json!({"layoutEditMode": !self.editing.get()}))),
            HOTKEY_COMPANION => {
                unsafe {
                    ShowWindow(self.companion.hwnd, SW_RESTORE);
                    SetForegroundWindow(self.companion.hwnd);
                }
                Ok(Value::Null)
            }
            _ => Ok(Value::Null),
        };
        if let Err(error) = result {
            eprintln!("Desktop shortcut: {error}");
        }
    }

    fn receive(&self, kind: Kind, message: String) {
        let Ok(request) = serde_json::from_str::<Value>(&message) else {
            return;
        };
        let Some(id) = request.get("id").and_then(Value::as_u64) else {
            return;
        };
        let Some(method) = request.get("method").and_then(Value::as_str) else {
            return;
        };
        if method == "worldstate:fetch" && kind == Kind::Companion {
            if let Err(error) = self.fetch_worldstate(id) {
                self.reply(kind, id, Err(error));
            }
            return;
        }
        if method == "desktop:ready" {
            self.window(kind).ready.set(true);
            self.show_overlay();
        }
        self.reply(kind, id, self.invoke(kind, method, &request["value"]));
        if method == "desktop:ready" && self.companion.ready.get() && self.overlay.ready.get() {
            if self.smoke {
                self.companion
                    .post(&json!({"event": "desktop:smokeReady", "value": true}));
            } else {
                unsafe {
                    KillTimer(self.companion.hwnd, SMOKE_TIMER);
                }
            }
        }
    }

    fn reply(&self, kind: Kind, id: u64, result: Result<Value>) {
        let response = match result {
            Ok(value) => json!({"id": id, "value": value}),
            Err(error) => json!({"id": id, "error": error}),
        };
        self.window(kind).post(&response);
    }

    fn fetch_worldstate(&self, id: u64) -> Result<()> {
        if self.worldstate_request.get().is_some() {
            return Err("A worldstate refresh is already in progress.".into());
        }
        let hwnd = self.companion.hwnd as usize;
        let sender = self.worldstate_sender.clone();
        let smoke = self.smoke;
        thread::Builder::new()
            .name("worldstate".into())
            .spawn(move || {
                let result = if smoke {
                    Ok(json!({"/cetusCycle": {"state": "night", "expiry": "2099-01-01T00:00:00.000Z"}}))
                } else {
                    crate::worldstate::fetch()
                };
                if sender.send((id, result)).is_ok() {
                    // The window message only wakes the UI thread. The channel owns the result.
                    unsafe { PostMessageW(hwnd as HWND, WORLDSTATE_RESULT, 0, 0); }
                }
            })
            .map_err(|error| format!("Could not start the worldstate refresh: {error}"))?;
        self.worldstate_request.set(Some(id));
        Ok(())
    }

    fn complete_worldstate(&self) {
        while let Ok((id, result)) = self.worldstate_results.try_recv() {
            if self.worldstate_request.get() == Some(id) {
                self.worldstate_request.set(None);
                self.reply(Kind::Companion, id, result);
            }
        }
    }

    fn invoke(&self, kind: Kind, method: &str, value: &Value) -> Result<Value> {
        match method {
            "desktop:ready" => Ok(json!({"smoke": self.smoke})),
            "desktop:smokeOverlayAck" if self.smoke && kind == Kind::Overlay => {
                let style = unsafe { GetWindowLongPtrW(self.overlay.hwnd, GWL_EXSTYLE) as u32 };
                if !self.editing.get() || style & OVERLAY_PASSIVE != 0 {
                    return Err("The native overlay did not enter interactive mode".into());
                }
                self.companion
                    .post(&json!({"event": "desktop:smokeOverlayConfirmed", "value": true}));
                Ok(Value::Null)
            }
            "desktop:smokeAck" if self.smoke && kind == Kind::Companion => {
                let style = unsafe { GetWindowLongPtrW(self.overlay.hwnd, GWL_EXSTYLE) as u32 };
                let matches =
                    value.as_bool() == Some(true) && style & OVERLAY_PASSIVE == OVERLAY_PASSIVE;
                if matches {
                    println!("Rust desktop smoke test passed: both webviews loaded, settings synchronized, the overlay returned to click-through, and worldstate crossed the Rust bridge.");
                } else {
                    eprintln!("The desktop smoke test failed its overlay or worldstate checks.");
                }
                unsafe {
                    PostQuitMessage(i32::from(!matches));
                }
                Ok(Value::Null)
            }
            "settings:get" => Ok(self.snapshot()),
            "settings:update" => self.save(
                value
                    .as_object()
                    .cloned()
                    .ok_or("Expected a settings object")?,
            ),
            "settings:setModule" => {
                let key = value["id"].as_str().ok_or("Expected a module ID")?;
                let enabled = value["enabled"]
                    .as_bool()
                    .ok_or("Expected a module toggle")?;
                if !self.settings.borrow()["modules"]
                    .get(key)
                    .is_some_and(Value::is_boolean)
                {
                    return Err("Unknown desktop module".into());
                }
                self.save(object(json!({"modules": {key: enabled}})))
            }
            "overlay:toggle" => {
                let current = self.settings.borrow()["overlayVisible"]
                    .as_bool()
                    .unwrap_or(false);
                self.save(object(json!({"overlayVisible": !current})))
            }
            "overlay:edit" => self.save(object(json!({"layoutEditMode": value}))),
            "display:list" => Ok(Value::Array(displays().iter().map(Display::json).collect())),
            "display:selected" => self
                .selected_display(&displays())
                .map(|d| d.json())
                .ok_or_else(|| "No display is available".into()),
            "hotkeys:status" => Ok(Value::Array(
                hotkeys()
                    .iter()
                    .map(|(id, name, label, _, _)| {
                        json!({"id": name, "requested": label, "ok": self.registered.contains(id),
                    "registered": self.registered.contains(id).then_some(label)})
                    })
                    .collect(),
            )),
            "worldstate:get" => Ok(self.worldstate.borrow().clone()),
            "worldstate:publish" if kind == Kind::Companion && value.is_object() => {
                self.worldstate.replace(value.clone());
                self.broadcast("worldstate:updated", value.clone());
                Ok(value.clone())
            }
            "app:version" => Ok(json!("0.9.96")),
            "ocr:warmupStatus" => Ok(json!({
                "phase": "ready",
                "detail": "Rust capture",
                "updatedAt": "",
            })),
            "ocr:prepare" => self.prepare_ocr(value),
            _ => Err(format!("Desktop command is unavailable: {method}")),
        }
    }
}

fn scan_region(value: &Value, settings: &Value) -> (f64, f64, f64, f64) {
    if let (Some(x), Some(y), Some(w), Some(h)) = (
        value.get("x").and_then(Value::as_f64),
        value.get("y").and_then(Value::as_f64),
        value.get("width").and_then(Value::as_f64),
        value.get("height").and_then(Value::as_f64),
    ) {
        return (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0), w.clamp(0.02, 1.0), h.clamp(0.02, 1.0));
    }
    let target = value.get("target").and_then(Value::as_str).unwrap_or("relic");
    let key = match target {
        "rivenCurrent" => "rivenCurrent",
        "rivenReroll" => "rivenReroll",
        _ => "relicStrip",
    };
    if let Some(region) = settings
        .get("ocrScanRegions")
        .and_then(|regions| regions.get(key))
        .filter(|region| region.is_object())
    {
        if let (Some(x), Some(y), Some(w), Some(h)) = (
            region.get("x").and_then(Value::as_f64),
            region.get("y").and_then(Value::as_f64),
            region.get("width").and_then(Value::as_f64),
            region.get("height").and_then(Value::as_f64),
        ) {
            return (x, y, w, h);
        }
    }
    match target {
        "rivenCurrent" => (0.18, 0.2, 0.28, 0.45),
        "rivenReroll" => (0.54, 0.2, 0.28, 0.45),
        _ => (0.12, 0.58, 0.76, 0.16),
    }
}

fn recognize_with_tesseract(pgm: &[u8]) -> Option<String> {
    let mut path = std::env::temp_dir();
    path.push("everything-warframe-ocr.pgm");
    std::fs::write(&path, pgm).ok()?;
    let output = std::process::Command::new("tesseract")
        .args([
            path.to_str()?,
            "stdout",
            "--psm",
            "6",
            "-c",
            "tessedit_char_whitelist=ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789%+-. ",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn hotkeys() -> [(i32, &'static str, &'static str, u32, u32); 3] {
    [
        (
            HOTKEY_OVERLAY,
            "toggleOverlay",
            "Alt+Shift+V",
            MOD_ALT | MOD_SHIFT,
            u32::from(b'V'),
        ),
        (
            HOTKEY_EDIT,
            "editLayout",
            "Ctrl+Tab",
            MOD_CONTROL,
            u32::from(VK_TAB),
        ),
        (
            HOTKEY_COMPANION,
            "openCompanion",
            "Alt+Shift+C",
            MOD_ALT | MOD_SHIFT,
            u32::from(b'C'),
        ),
    ]
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn apply_patch(settings: &mut Value, patch: &Map<String, Value>) -> Result<()> {
    let next = settings.as_object_mut().ok_or("Invalid desktop settings")?;
    for (key, value) in patch {
        if !next.contains_key(key) {
            continue;
        }
        let current = next
            .get_mut(key)
            .ok_or_else(|| format!("Missing desktop setting: {key}"))?;
        match key.as_str() {
            "ocrDisplayId"
                if !(value.is_null()
                    || value.as_u64().is_some_and(|id| u32::try_from(id).is_ok())) =>
            {
                return Err("Invalid display ID".into())
            }
            "overlayVisible" | "overlayDragHintDismissed" if !value.is_boolean() => {
                return Err(format!("{key} must be true or false"))
            }
            "opacity" | "overlayScale"
                if !value.as_f64().is_some_and(|n| (0.4..=1.55).contains(&n)) =>
            {
                return Err(format!("Invalid value for {key}"))
            }
            "colorTheme" if !value.is_string() => return Err("Invalid color theme".into()),
            _ => {}
        }
        if OBJECT_PATCHES.contains(&key.as_str()) || (current.is_object() && value.is_object()) {
            let fields = value
                .as_object()
                .ok_or_else(|| format!("{key} must be an object"))?;
            current
                .as_object_mut()
                .ok_or("Invalid desktop setting defaults")?
                .extend(fields.clone());
        } else {
            *current = value.clone();
        }
    }
    Ok(())
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(app) = app() {
        match message {
            WM_SIZE => {
                if hwnd == app.companion.hwnd {
                    app.companion.resize();
                }
                if hwnd == app.overlay.hwnd {
                    app.overlay.resize();
                }
            }
            WM_DISPLAYCHANGE if hwnd == app.companion.hwnd => {
                app.show_overlay();
                app.broadcast(
                    "display:changed",
                    Value::Array(displays().iter().map(Display::json).collect()),
                );
            }
            WM_DPICHANGED if hwnd == app.companion.hwnd => {
                let suggestion = &*(lparam as *const RECT);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    suggestion.left,
                    suggestion.top,
                    suggestion.right - suggestion.left,
                    suggestion.bottom - suggestion.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                return 0;
            }
            WM_HOTKEY if hwnd == app.companion.hwnd => {
                app.hotkey(wparam as i32);
                return 0;
            }
            WORLDSTATE_RESULT if hwnd == app.companion.hwnd => {
                app.complete_worldstate();
                return 0;
            }
            WM_TIMER if hwnd == app.companion.hwnd && wparam == SMOKE_TIMER => {
                eprintln!("Rust desktop smoke test timed out before both webviews became ready.");
                PostQuitMessage(1);
                return 0;
            }
            WM_CLOSE if hwnd == app.companion.hwnd => {
                PostQuitMessage(0);
                return 0;
            }
            WM_CLOSE if hwnd == app.overlay.hwnd => {
                if let Err(error) = app.save(object(json!({"overlayVisible": false}))) {
                    eprintln!("Close overlay: {error}");
                    ShowWindow(hwnd, SW_HIDE);
                }
                return 0;
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, message, wparam, lparam)
}

fn make_window(kind: Kind, class: &[u16], instance: *mut std::ffi::c_void) -> Result<Window> {
    let title = format!(
        "Everything Warframe {} | Rust Preview\0",
        if kind == Kind::Companion {
            "Companion"
        } else {
            "Overlay"
        }
    )
    .encode_utf16()
    .collect::<Vec<_>>();
    let (style, extended, width, height) = if kind == Kind::Companion {
        (WS_OVERLAPPEDWINDOW, 0, 1180, 820)
    } else {
        (
            WS_POPUP,
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            100,
            100,
        )
    };
    let hwnd = unsafe {
        CreateWindowExW(
            extended,
            class.as_ptr(),
            title.as_ptr(),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            width,
            height,
            null_mut(),
            null_mut(),
            instance,
            null(),
        )
    };
    if hwnd.is_null() {
        return Err(format!(
            "Create preview window: {}",
            std::io::Error::last_os_error()
        ));
    }
    if kind == Kind::Overlay {
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        unsafe {
            DwmExtendFrameIntoClientArea(hwnd, &margins);
            SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        }
    }
    Ok(Window {
        hwnd,
        view: RefCell::new(None),
        ready: Cell::new(false),
    })
}

fn controller_ready(kind: Kind, controller: Result<Controller>) {
    let Some(app) = app() else {
        return;
    };
    let result = controller.and_then(|controller| {
        controller.configure(
            &app.assets,
            format!(
                "{}/index.html?desktop=rust&window={}",
                webview::ORIGIN,
                kind.name()
            ),
            kind == Kind::Overlay,
            move |message| {
                if let Some(app) = self::app() {
                    app.receive(kind, message);
                }
            },
        )
    });
    match result {
        Ok(view) => {
            let window = app.window(kind);
            window.view.replace(Some(view));
            window.resize();
            if kind == Kind::Overlay {
                app.show_overlay();
            }
        }
        Err(error) => fail(&error),
    }
}

fn environment_ready(result: Result<Environment>) {
    let Some(app) = app() else {
        return;
    };
    let start = result.and_then(|environment| {
        environment.create(app.companion.hwnd, |result| {
            controller_ready(Kind::Companion, result)
        })?;
        environment.create(app.overlay.hwnd, |result| {
            controller_ready(Kind::Overlay, result)
        })
    });
    if let Err(error) = start {
        fail(&error);
    }
}

fn fail(error: &str) {
    eprintln!("{error}");
    unsafe {
        PostQuitMessage(1);
    }
}

fn settings_from(assets: &Path, data: &Path, smoke: bool) -> Result<Value> {
    let from_file = fs::read(assets.join("desktop-settings.json"))
        .map_err(|e| format!("Read desktop defaults: {e}"))?;
    let mut settings: Value =
        serde_json::from_slice(&from_file).map_err(|e| format!("Read desktop defaults: {e}"))?;
    let mut patch = Map::new();
    if !smoke {
        match fs::read(data.join(SETTINGS_FILE)) {
            Ok(data) => {
                let persisted: Value = serde_json::from_slice(&data)
                    .map_err(|e| format!("Read saved desktop settings: {e}"))?;
                patch = object(persisted);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Read saved desktop settings: {error}")),
        }
    }
    apply_patch(&mut settings, &patch)?;
    settings["layoutEditMode"] = json!(false);
    Ok(settings)
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

pub fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let assets = args
        .next()
        .map(PathBuf::from)
        .ok_or("Pass the built renderer directory")?;
    let loader_path = args
        .next()
        .map(PathBuf::from)
        .ok_or("Pass the path to WebView2Loader.dll")?;
    let data = args
        .next()
        .map(PathBuf::from)
        .ok_or("Pass the desktop preview data directory")?;
    let smoke = args.next().is_some_and(|value| value == "--smoke");
    if !assets.is_absolute() || !assets.join("index.html").is_file() {
        return Err("The desktop renderer directory does not contain index.html".into());
    }
    fs::create_dir_all(&data).map_err(|e| format!("Create preview data directory: {e}"))?;
    let settings = settings_from(&assets, &data, smoke)?;
    let loader = Loader::open(&loader_path)?;
    let instance = unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        webview::check(
            CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32),
            "Initialize COM",
        )?;
        GetModuleHandleW(null())
    };
    let _apartment = Apartment;
    let class = "EverythingWarframeRustPreview\0"
        .encode_utf16()
        .collect::<Vec<_>>();
    let registration = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        lpszClassName: class.as_ptr(),
        hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
        ..unsafe { std::mem::zeroed() }
    };
    if unsafe { RegisterClassW(&registration) } == 0 {
        return Err(format!(
            "Register desktop windows: {}",
            std::io::Error::last_os_error()
        ));
    }
    let companion = make_window(Kind::Companion, &class, instance)?;
    let overlay = make_window(Kind::Overlay, &class, instance)?;
    let hwnd = companion.hwnd;
    let registered = if smoke {
        vec![]
    } else {
        hotkeys()
            .iter()
            .filter_map(|&(id, _, _, flags, key)| {
                (unsafe { RegisterHotKey(hwnd, id, flags | MOD_NOREPEAT, key) } != 0).then_some(id)
            })
            .collect()
    };
    let (worldstate_sender, worldstate_results) = mpsc::channel();
    let app = Rc::new(App {
        companion,
        overlay,
        assets,
        data,
        settings: RefCell::new(settings),
        editing: Cell::new(false),
        registered,
        worldstate: RefCell::new(Value::Null),
        worldstate_request: Cell::new(None),
        worldstate_sender,
        worldstate_results,
        smoke,
    });
    APP.with(|slot| slot.replace(Some(app.clone())));
    if !smoke {
        unsafe {
            ShowWindow(hwnd, SW_SHOW);
        }
    }
    // WebView2 reports its startup failure asynchronously through the dispatcher.
    let result = loader.start(&app.data.join("WebView2"), environment_ready);
    let result = result.and_then(|()| unsafe {
        SetTimer(hwnd, SMOKE_TIMER, if smoke { 25_000 } else { 35_000 }, None);
        let mut message: MSG = std::mem::zeroed();
        loop {
            let status = GetMessageW(&mut message, null_mut(), 0, 0);
            if status == -1 {
                break Err("The desktop message loop failed".into());
            }
            if status == 0 {
                break if message.wParam == 0 {
                    Ok(())
                } else {
                    Err("The desktop preview did not start".into())
                };
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    });
    APP.with(|slot| slot.replace(None));
    app.overlay.view.replace(None);
    app.companion.view.replace(None);
    unsafe {
        for &id in &app.registered {
            UnregisterHotKey(hwnd, id);
        }
        DestroyWindow(app.overlay.hwnd);
        DestroyWindow(hwnd);
    }
    result
}
