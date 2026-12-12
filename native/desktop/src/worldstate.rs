use serde_json::{Map, Value};
use std::ffi::c_void;
use std::ptr::{null, null_mut, NonNull};
use std::thread;
use windows_sys::Win32::Networking::WinHttp::*;

const HOST: &str = "api.warframestat.us";
const MAX_RESPONSE: usize = 1024 * 1024;
const ENDPOINTS: &[&str] = &[
    "/cetusCycle",
    "/vallisCycle",
    "/cambionCycle",
    "/duviriCycle",
    "/zarimanCycle",
    "/entratiLabCycle",
    "/albrechtCycle",
    "/fissures",
    "/voidTrader",
    "/nightwave",
    "/arbitration",
    "/invasions",
    "/archonHunt",
    "/archimedeas",
    "/sortie",
    "/alerts",
    "/steelPath",
];

struct Handle(NonNull<c_void>);

impl Handle {
    fn open(raw: *mut c_void) -> Option<Self> {
        NonNull::new(raw).map(Self)
    }

    fn raw(&self) -> *mut c_void {
        self.0.as_ptr()
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.raw());
        }
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

/// Public, fixed HTTPS endpoints only. The renderer supplies no URL or headers.
fn fetch_endpoint(endpoint: &str) -> Option<Value> {
    let address = wide(&format!("/pc{endpoint}"));
    let headers = wide("Accept: application/json\r\nAccept-Language: en\r\n");
    let mut bytes = Vec::new();
    unsafe {
        let session = Handle::open(WinHttpOpen(
            wide("EverythingWarframe/worldstate").as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ))?;
        if WinHttpSetTimeouts(session.raw(), 4500, 4500, 4500, 6000) == 0 {
            return None;
        }
        let connection = Handle::open(WinHttpConnect(session.raw(), wide(HOST).as_ptr(), 443, 0))?;
        let request = Handle::open(WinHttpOpenRequest(
            connection.raw(),
            wide("GET").as_ptr(),
            address.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        let disabled =
            WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_AUTHENTICATION;
        if WinHttpSetOption(
            request.raw(),
            WINHTTP_OPTION_DISABLE_FEATURE,
            (&disabled as *const u32).cast(),
            size_of::<u32>() as u32,
        ) == 0
        {
            return None;
        }
        if WinHttpSendRequest(request.raw(), headers.as_ptr(), u32::MAX, null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(request.raw(), null_mut()) == 0
        {
            return None;
        }
        let mut status = 0u32;
        let mut length = size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            request.raw(),
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&mut status as *mut u32).cast(),
            &mut length,
            null_mut(),
        ) == 0
            || status != 200
        {
            return None;
        }
        let mut chunk = [0u8; 8192];
        loop {
            let mut count = 0;
            if WinHttpReadData(
                request.raw(),
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut count,
            ) == 0
            {
                return None;
            }
            if count == 0 {
                break;
            }
            if bytes.len() + count as usize > MAX_RESPONSE {
                return None;
            }
            bytes.extend_from_slice(&chunk[..count as usize]);
        }
    }
    serde_json::from_slice(&bytes).ok()
}

pub fn fetch() -> Result<Value, String> {
    let responses = thread::scope(|scope| {
        let fetches = ENDPOINTS
            .iter()
            .map(|&endpoint| {
                scope.spawn(move || {
                    fetch_endpoint(endpoint).map(|value| (endpoint.to_owned(), value))
                })
            })
            .collect::<Vec<_>>();
        fetches
            .into_iter()
            .filter_map(|fetch| fetch.join().ok().flatten())
            .collect::<Map<String, Value>>()
    });
    if responses.is_empty() {
        Err("Could not reach the Warframe worldstate service.".into())
    } else {
        Ok(Value::Object(responses))
    }
}
