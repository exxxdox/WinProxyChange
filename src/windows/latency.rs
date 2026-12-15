use std::{ffi::c_void, io, mem::size_of, ptr};

use win_proxy_change::{Backend, Scope, Settings, latency::Route};
use windows_sys::Win32::Networking::WinInet::{
    ERROR_INTERNET_TIMEOUT, HTTP_QUERY_CONTENT_TYPE, HTTP_QUERY_CUSTOM, HTTP_QUERY_FLAG_NUMBER,
    HTTP_QUERY_STATUS_CODE, HttpQueryInfoA, HttpQueryInfoW, INTERNET_FLAG_NO_AUTH,
    INTERNET_FLAG_NO_AUTO_REDIRECT, INTERNET_FLAG_NO_CACHE_WRITE, INTERNET_FLAG_NO_COOKIES,
    INTERNET_FLAG_NO_UI, INTERNET_FLAG_PRAGMA_NOCACHE, INTERNET_FLAG_RELOAD,
    INTERNET_OPEN_TYPE_DIRECT, INTERNET_OPEN_TYPE_PRECONFIG, INTERNET_OPEN_TYPE_PROXY,
    INTERNET_OPTION_CONNECT_TIMEOUT, INTERNET_OPTION_RECEIVE_TIMEOUT, INTERNET_OPTION_SEND_TIMEOUT,
    InternetCloseHandle, InternetOpenUrlW, InternetOpenW, InternetSetOptionW,
};

use super::{LatencyResponse, Windows, open_environment_for_read, read_env_value, wide};

// Both handles belong to the worker and must be closed even on a query or setup error.
struct InternetHandle(*mut c_void);

impl InternetHandle {
    fn new(handle: *mut c_void) -> io::Result<Self> {
        if handle.is_null() {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_INTERNET_TIMEOUT as i32) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            return Err(error);
        }
        Ok(Self(handle))
    }

    fn header<'a>(&self, query: u32, buffer: &'a mut [u8]) -> Option<&'a [u8]> {
        let mut size = buffer.len() as u32;
        let found = unsafe {
            HttpQueryInfoA(
                self.0,
                query,
                buffer.as_mut_ptr().cast(),
                &mut size,
                ptr::null_mut(),
            )
        };
        // Missing or oversized headers cannot establish a special response type.
        (found != 0).then(|| buffer[..size as usize].trim_ascii())
    }

    fn is_challenge(&self) -> bool {
        // For custom headers WinINet overwrites the NUL-terminated name with the value.
        let mut name = *b"cf-mitigated\0";
        self.header(HTTP_QUERY_CUSTOM, &mut name)
            .is_some_and(|value| value.eq_ignore_ascii_case(b"challenge"))
    }

    fn is_octet_stream(&self) -> bool {
        // A captive portal can also return 200. Match the complete media type, ignoring parameters.
        self.header(HTTP_QUERY_CONTENT_TYPE, &mut [0; 256])
            .and_then(|value| value.split(|&b| b == b';').next())
            .is_some_and(|mime| {
                mime.trim_ascii()
                    .eq_ignore_ascii_case(b"application/octet-stream")
            })
    }
}

impl Drop for InternetHandle {
    fn drop(&mut self) {
        unsafe { InternetCloseHandle(self.0) };
    }
}

impl Windows {
    pub fn latency_settings() -> [Option<Settings>; 2] {
        // Ignore unrelated HTTP_PROXY errors, and never substitute direct access
        // when the user's HTTPS settings cannot be read.
        let environment = || -> io::Result<Settings> {
            let mut settings = Settings::default();
            if let Some(key) = open_environment_for_read()? {
                settings.env[1] = read_env_value(&key, "HTTPS_PROXY")?;
                if settings.env[1].is_some() {
                    settings.env[2] = read_env_value(&key, "NO_PROXY")?;
                }
            }
            Ok(settings)
        };
        [Windows.read(Scope::System).ok(), environment().ok()]
    }

    pub fn latency_status(
        url: &str,
        route: &Route,
        timeout_ms: u32,
    ) -> io::Result<LatencyResponse> {
        // Use a separate session per request, without changing the process-wide
        // proxy. The environment route has already applied NO_PROXY for this site.
        let (access, proxy) = match route {
            Route::Windows => (INTERNET_OPEN_TYPE_PRECONFIG, None),
            Route::Direct => (INTERNET_OPEN_TYPE_DIRECT, None),
            Route::Http(endpoint) => (INTERNET_OPEN_TYPE_PROXY, Some(wide(endpoint))),
        };
        let url = wide(url);
        let agent = wide("WinProxyChange");
        let session = InternetHandle::new(unsafe {
            InternetOpenW(
                agent.as_ptr(),
                access,
                proxy.as_ref().map_or(ptr::null(), |value| value.as_ptr()),
                ptr::null(),
                0,
            )
        })?;
        let mut size = size_of::<u32>() as u32;
        for option in [
            INTERNET_OPTION_CONNECT_TIMEOUT,
            INTERNET_OPTION_SEND_TIMEOUT,
            INTERNET_OPTION_RECEIVE_TIMEOUT,
        ] {
            if unsafe {
                InternetSetOptionW(session.0, option, (&raw const timeout_ms).cast(), size)
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        // Measure the endpoint itself. Cached responses and captive portal redirects
        // would otherwise look like successful checks, and probes must never prompt.
        let flags = INTERNET_FLAG_RELOAD
            | INTERNET_FLAG_NO_CACHE_WRITE
            | INTERNET_FLAG_PRAGMA_NOCACHE
            | INTERNET_FLAG_NO_AUTO_REDIRECT
            | INTERNET_FLAG_NO_COOKIES
            | INTERNET_FLAG_NO_AUTH
            | INTERNET_FLAG_NO_UI;
        let request = InternetHandle::new(unsafe {
            InternetOpenUrlW(session.0, url.as_ptr(), ptr::null(), 0, flags, 0)
        })?;
        let mut status = 0u32;
        if unsafe {
            HttpQueryInfoW(
                request.0,
                HTTP_QUERY_STATUS_CODE | HTTP_QUERY_FLAG_NUMBER,
                (&raw mut status).cast(),
                &mut size,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if request.is_challenge() {
            Ok(LatencyResponse::Challenge)
        } else if status == 200 && request.is_octet_stream() {
            Ok(LatencyResponse::OctetStreamOk)
        } else {
            Ok(LatencyResponse::Status(status))
        }
    }
}
