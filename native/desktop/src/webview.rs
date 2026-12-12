use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut, NonNull};
use std::sync::atomic::{AtomicU32, Ordering};
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE, HWND, RECT};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

type Raw = *mut c_void;
type HResult = i32;
type Result<T> = std::result::Result<T, String>;

const IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);
const ENVIRONMENT_READY: GUID = GUID::from_u128(0x4e8a3389_c9d8_4bd2_b6b5_124fee6cc14d);
const CONTROLLER_READY: GUID = GUID::from_u128(0x6c4819f3_c9b7_4260_8127_c9f5bde7f68c);
const CONTROLLER2: GUID = GUID::from_u128(0xc979903e_d4ca_4228_92eb_47ee3fa96eab);
const WEBVIEW3: GUID = GUID::from_u128(0xa0d6df20_3b92_416d_aa0c_437a9c727857);
const NAVIGATION_STARTING: GUID = GUID::from_u128(0x9adbe429_f36d_432b_9ddc_f8881fbd76e3);
const WEB_MESSAGE_RECEIVED: GUID = GUID::from_u128(0x57213f19_00e6_49fa_8e07_898ea01ecbd2);
const NEW_WINDOW_REQUESTED: GUID = GUID::from_u128(0xd4c185fe_c81c_4989_97af_2d3fa7ab5651);
const HOST_NAME: &str = "everything-warframe.local";
pub const ORIGIN: &str = "https://everything-warframe.local";

pub fn check(code: HResult, operation: &str) -> Result<()> {
    if code < 0 {
        Err(format!("{operation} failed (0x{:08x})", code as u32))
    } else {
        Ok(())
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn path_wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

// WebView2 exposes a versioned Win32 COM ABI. Only calls used by the
// desktop host are bound here. Slots include the three IUnknown methods.
unsafe fn method<T: Copy>(object: Raw, slot: usize) -> T {
    let vtable = *(object.cast::<*const Raw>());
    std::mem::transmute_copy(&*vtable.add(slot))
}

struct Com(NonNull<c_void>);

impl Com {
    fn owned(raw: Raw) -> Result<Self> {
        NonNull::new(raw)
            .map(Self)
            .ok_or_else(|| "WebView2 returned no interface".into())
    }

    unsafe fn retain(raw: Raw) -> Result<Self> {
        let this = Self::owned(raw)?;
        let add_ref: unsafe extern "system" fn(Raw) -> u32 = method(raw, 1);
        add_ref(raw);
        Ok(this)
    }

    fn raw(&self) -> Raw {
        self.0.as_ptr()
    }

    fn query(&self, iid: &GUID) -> Result<Self> {
        unsafe {
            let query: unsafe extern "system" fn(Raw, *const GUID, *mut Raw) -> HResult =
                method(self.raw(), 0);
            let mut output = null_mut();
            check(query(self.raw(), iid, &mut output), "QueryInterface")?;
            Self::owned(output)
        }
    }

    fn get(&self, slot: usize, operation: &str) -> Result<Self> {
        unsafe {
            let get: unsafe extern "system" fn(Raw, *mut Raw) -> HResult = method(self.raw(), slot);
            let mut output = null_mut();
            check(get(self.raw(), &mut output), operation)?;
            Self::owned(output)
        }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        unsafe {
            let release: unsafe extern "system" fn(Raw) -> u32 = method(self.raw(), 2);
            release(self.raw());
        }
    }
}

type Completion = Box<dyn Fn(HResult, Raw)>;
type Event = Box<dyn Fn(Raw) -> Result<()>>;
type QueryInterface = unsafe extern "system" fn(Raw, *const GUID, *mut Raw) -> HResult;
type RefCount = unsafe extern "system" fn(Raw) -> u32;

enum Action {
    Completion(Completion),
    Event(Event),
}

#[repr(C)]
struct Callback {
    vtable: *const c_void,
    refs: AtomicU32,
    iid: GUID,
    action: Action,
}

#[repr(C)]
struct CallbackVtable<F> {
    query: QueryInterface,
    add_ref: RefCount,
    release: RefCount,
    invoke: F,
}

unsafe extern "system" fn query_callback(this: Raw, iid: *const GUID, output: *mut Raw) -> HResult {
    if output.is_null() || iid.is_null() {
        return 0x80004003_u32 as i32;
    }
    let callback = &*this.cast::<Callback>();
    let target = &*iid;
    let matches = |known: &GUID| {
        target.data1 == known.data1
            && target.data2 == known.data2
            && target.data3 == known.data3
            && target.data4 == known.data4
    };
    *output = null_mut();
    if !matches(&IUNKNOWN) && !matches(&callback.iid) {
        return 0x80004002_u32 as i32;
    }
    add_ref(this);
    *output = this;
    0
}

unsafe extern "system" fn add_ref(this: Raw) -> u32 {
    (*this.cast::<Callback>())
        .refs
        .fetch_add(1, Ordering::Relaxed)
        + 1
}

unsafe extern "system" fn release(this: Raw) -> u32 {
    let callback = this.cast::<Callback>();
    let remaining = (*callback).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if remaining == 0 {
        drop(Box::from_raw(callback));
    }
    remaining
}

unsafe extern "system" fn complete(this: Raw, result: HResult, value: Raw) -> HResult {
    if let Action::Completion(invoke) = &(*this.cast::<Callback>()).action {
        invoke(result, value);
    }
    0
}

unsafe extern "system" fn handle_event(this: Raw, _sender: Raw, args: Raw) -> HResult {
    if let Action::Event(invoke) = &(*this.cast::<Callback>()).action {
        if let Err(error) = invoke(args) {
            eprintln!("Desktop webview: {error}");
            return 0x80004005_u32 as i32;
        }
    }
    0
}

static COMPLETION_VTABLE: CallbackVtable<unsafe extern "system" fn(Raw, HResult, Raw) -> HResult> =
    CallbackVtable {
        query: query_callback,
        add_ref,
        release,
        invoke: complete,
    };
static EVENT_VTABLE: CallbackVtable<unsafe extern "system" fn(Raw, Raw, Raw) -> HResult> =
    CallbackVtable {
        query: query_callback,
        add_ref,
        release,
        invoke: handle_event,
    };

fn callback(iid: GUID, action: Action) -> Com {
    let vtable = match &action {
        Action::Completion(_) => (&COMPLETION_VTABLE as *const CallbackVtable<_>).cast(),
        Action::Event(_) => (&EVENT_VTABLE as *const CallbackVtable<_>).cast(),
    };
    let raw = Box::into_raw(Box::new(Callback {
        vtable,
        refs: AtomicU32::new(1),
        iid,
        action,
    }));
    Com(unsafe { NonNull::new_unchecked(raw.cast()) })
}

unsafe fn set_bool(object: Raw, slot: usize, value: bool) -> HResult {
    let set: unsafe extern "system" fn(Raw, i32) -> HResult = method(object, slot);
    set(object, i32::from(value))
}

unsafe fn get_string(object: Raw, slot: usize) -> Result<String> {
    let get: unsafe extern "system" fn(Raw, *mut *mut u16) -> HResult = method(object, slot);
    let mut buffer = null_mut();
    check(get(object, &mut buffer), "Read webview event value")?;
    if buffer.is_null() {
        return Ok(String::new());
    }
    let max_units = 256 * 1024;
    let length = (0..max_units).find(|&index| *buffer.add(index) == 0);
    let result =
        length.map(|length| String::from_utf16_lossy(std::slice::from_raw_parts(buffer, length)));
    CoTaskMemFree(buffer.cast());
    result.ok_or_else(|| "Webview event value exceeds the size limit".into())
}

fn add_handler(object: &Com, slot: usize, iid: GUID, handler: Event) -> Result<()> {
    let handler = callback(iid, Action::Event(handler));
    let mut token = 0i64;
    unsafe {
        let add: unsafe extern "system" fn(Raw, Raw, *mut i64) -> HResult =
            method(object.raw(), slot);
        check(
            add(object.raw(), handler.raw(), &mut token),
            "Subscribe to webview event",
        )
    }
}

pub struct Loader(HMODULE);

impl Loader {
    pub fn open(path: &Path) -> Result<Self> {
        let path = path
            .canonicalize()
            .map_err(|e| format!("Find WebView2Loader.dll: {e}"))?;
        let handle = unsafe {
            LoadLibraryExW(
                path_wide(&path).as_ptr(),
                null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if handle.is_null() {
            return Err(format!(
                "Load WebView2Loader.dll: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(Self(handle))
    }

    pub fn start(
        &self,
        profile: &Path,
        ready: impl Fn(Result<Environment>) + 'static,
    ) -> Result<()> {
        let profile = path_wide(profile);
        let ready = callback(
            ENVIRONMENT_READY,
            Action::Completion(Box::new(move |code, raw| {
                ready(
                    check(code, "Initialize WebView2")
                        .and_then(|_| unsafe { Com::retain(raw).map(Environment) }),
                );
            })),
        );
        unsafe {
            type Create = unsafe extern "system" fn(*const u16, *const u16, Raw, Raw) -> HResult;
            let factory = GetProcAddress(
                self.0,
                c"CreateCoreWebView2EnvironmentWithOptions".as_ptr().cast(),
            )
            .ok_or_else(|| {
                "The WebView2 loader does not expose its environment factory".to_owned()
            })?;
            let create: Create = std::mem::transmute(factory);
            check(
                create(null(), profile.as_ptr(), null_mut(), ready.raw()),
                "Start WebView2",
            )
        }
    }
}

impl Drop for Loader {
    fn drop(&mut self) {
        unsafe {
            FreeLibrary(self.0);
        }
    }
}

pub struct Environment(Com);
pub struct Controller(Com);

impl Environment {
    pub fn create(&self, hwnd: HWND, ready: impl Fn(Result<Controller>) + 'static) -> Result<()> {
        let ready = callback(
            CONTROLLER_READY,
            Action::Completion(Box::new(move |code, raw| {
                ready(
                    check(code, "Create a WebView2 controller")
                        .and_then(|_| unsafe { Com::retain(raw).map(Controller) }),
                );
            })),
        );
        unsafe {
            let create: unsafe extern "system" fn(Raw, HWND, Raw) -> HResult =
                method(self.0.raw(), 3);
            check(
                create(self.0.raw(), hwnd, ready.raw()),
                "Create webview for window",
            )
        }
    }
}

pub struct View {
    controller: Controller,
    webview: Com,
}

impl Controller {
    pub fn configure(
        self,
        assets: &Path,
        address: String,
        transparent: bool,
        on_message: impl Fn(String) + 'static,
    ) -> Result<View> {
        let webview = self.0.get(25, "Get core webview")?;
        let settings = webview.get(3, "Get webview settings")?;
        unsafe {
            check(
                set_bool(settings.raw(), 12, false),
                "Disable webview dev tools",
            )?;
            check(
                set_bool(settings.raw(), 14, false),
                "Disable webview context menus",
            )?;
            check(
                set_bool(settings.raw(), 16, false),
                "Disable webview host objects",
            )?;
            if transparent {
                let controller2 = self.0.query(&CONTROLLER2)?;
                let set_color: unsafe extern "system" fn(Raw, u32) -> HResult =
                    method(controller2.raw(), 27);
                check(
                    set_color(controller2.raw(), 0),
                    "Set transparent webview background",
                )?;
            }
            let webview3 = webview.query(&WEBVIEW3)?;
            let map: unsafe extern "system" fn(Raw, *const u16, *const u16, i32) -> HResult =
                method(webview3.raw(), 71);
            // DENY blocks cross-origin access to the packaged app's files.
            check(
                map(
                    webview3.raw(),
                    wide(HOST_NAME).as_ptr(),
                    path_wide(assets).as_ptr(),
                    0,
                ),
                "Map app assets",
            )?;
        }
        let navigation = address.clone();
        add_handler(
            &webview,
            7,
            NAVIGATION_STARTING,
            Box::new(move |args| unsafe {
                match get_string(args, 3) {
                    Ok(uri) if uri == navigation => Ok(()),
                    _ => check(set_bool(args, 8, true), "Block external webview navigation"),
                }
            }),
        )?;
        add_handler(
            &webview,
            44,
            NEW_WINDOW_REQUESTED,
            Box::new(|args| unsafe { check(set_bool(args, 6, true), "Block webview popups") }),
        )?;
        let source = address.clone();
        add_handler(
            &webview,
            34,
            WEB_MESSAGE_RECEIVED,
            Box::new(move |args| unsafe {
                if get_string(args, 3)? == source {
                    on_message(get_string(args, 4)?);
                }
                Ok(())
            }),
        )?;
        let view = View {
            controller: self,
            webview,
        };
        unsafe {
            let navigate: unsafe extern "system" fn(Raw, *const u16) -> HResult =
                method(view.webview.raw(), 5);
            check(
                navigate(view.webview.raw(), wide(&address).as_ptr()),
                "Navigate to desktop UI",
            )?;
        }
        Ok(view)
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        unsafe {
            let close: unsafe extern "system" fn(Raw) -> HResult = method(self.0.raw(), 24);
            close(self.0.raw());
        }
    }
}

impl View {
    pub fn resize(&self, bounds: RECT) {
        unsafe {
            let set: unsafe extern "system" fn(Raw, RECT) -> HResult =
                method(self.controller.0.raw(), 6);
            set(self.controller.0.raw(), bounds);
        }
    }

    pub fn show(&self, visible: bool) {
        unsafe {
            set_bool(self.controller.0.raw(), 4, visible);
        }
    }

    pub fn post(&self, json: &str) -> Result<()> {
        unsafe {
            let post: unsafe extern "system" fn(Raw, *const u16) -> HResult =
                method(self.webview.raw(), 32);
            check(
                post(self.webview.raw(), wide(json).as_ptr()),
                "Send desktop response",
            )
        }
    }
}
