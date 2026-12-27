//! Private media origin, intercepted inside this WebView. No listener or
//! virtual directory. Each read is constrained to a window of one open file.
use super::{byte_range, Session, Source, HOST};
use std::{
    ffi::c_void,
    ops::Range,
    sync::{atomic::Ordering::SeqCst, Arc, Mutex, Weak},
};
use webview2_com::{
    take_pwstr, Microsoft::Web::WebView2::Win32::*, WebResourceRequestedEventHandler,
};
use windows::Win32::{Foundation::*, System::Com::*};
use windows_core::{implement, w, Interface, Ref, Result, HRESULT, HSTRING, PWSTR};

#[implement(IStream)]
struct MediaStream {
    source: Weak<Source>,
    window: Range<u64>,
    cursor: Mutex<u64>,
}
impl ISequentialStream_Impl for MediaStream_Impl {
    fn Read(&self, pv: *mut c_void, count: u32, read: *mut u32) -> HRESULT {
        // ISequentialStream makes the count out-parameter optional.
        if !read.is_null() {
            unsafe {
                *read = 0;
            }
        }
        if count == 0 {
            return S_OK;
        }
        if pv.is_null() {
            return E_POINTER;
        }
        let Some(file) = self.source.upgrade() else {
            return STG_E_REVERTED;
        };
        let Ok(mut cursor) = self.cursor.lock() else {
            return STG_E_READFAULT;
        };
        let len = (self.window.end - self.window.start)
            .saturating_sub(*cursor)
            .min(count as u64);
        if len == 0 {
            return S_FALSE;
        }
        // SAFETY: COM supplies writable storage for count bytes. Read into
        // initialized, bounded scratch space since pv may be uninitialized.
        let mut chunk = [0u8; 32 * 1024];
        let mut n = 0;
        while n < len {
            let take = (len - n).min(chunk.len() as u64) as usize;
            if file
                .read_at(self.window.start + *cursor, &mut chunk[..take])
                .is_err()
            {
                return STG_E_READFAULT;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(
                    chunk.as_ptr(),
                    pv.cast::<u8>().add(n as usize),
                    take,
                );
            }
            *cursor += take as u64;
            n += take as u64;
            if !read.is_null() {
                unsafe {
                    *read = n as u32;
                }
            }
        }
        if len == count as u64 {
            S_OK
        } else {
            S_FALSE
        }
    }
    fn Write(&self, _: *const c_void, _: u32, written: *mut u32) -> HRESULT {
        if !written.is_null() {
            unsafe {
                *written = 0;
            }
        }
        STG_E_ACCESSDENIED
    }
}
impl IStream_Impl for MediaStream_Impl {
    fn Seek(&self, delta: i64, origin: STREAM_SEEK, out: *mut u64) -> Result<()> {
        let mut pos = self.cursor.lock().map_err(|_| STG_E_SEEKERROR)?;
        let base = match origin {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => *pos,
            STREAM_SEEK_END => self.window.end - self.window.start,
            _ => return Err(STG_E_INVALIDFUNCTION.into()),
        };
        *pos = base.checked_add_signed(delta).ok_or(STG_E_SEEKERROR)?;
        if !out.is_null() {
            unsafe {
                *out = *pos;
            }
        }
        Ok(())
    }
    fn Stat(&self, out: *mut STATSTG, _: &STATFLAG) -> Result<()> {
        if out.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            out.write(STATSTG {
                r#type: STGTY_STREAM.0 as u32,
                cbSize: self.window.end - self.window.start,
                ..Default::default()
            });
        }
        Ok(())
    }
    fn Clone(&self) -> Result<IStream> {
        Ok(MediaStream {
            source: self.source.clone(),
            window: self.window.clone(),
            cursor: Mutex::new(*self.cursor.lock().map_err(|_| STG_E_SEEKERROR)?),
        }
        .into())
    }
    fn SetSize(&self, _: u64) -> Result<()> {
        Err(STG_E_ACCESSDENIED.into())
    }
    fn CopyTo(&self, _: Ref<IStream>, _: u64, _: *mut u64, _: *mut u64) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Commit(&self, _: &STGC) -> Result<()> {
        Ok(())
    }
    fn Revert(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

unsafe fn deliver(
    env: &ICoreWebView2Environment,
    event: &ICoreWebView2WebResourceRequestedEventArgs,
    session: &Session,
) -> Result<ICoreWebView2WebResourceResponse> {
    let request = event.Request()?;
    let mut raw = PWSTR::null();
    request.Uri(&mut raw)?;
    let uri = take_pwstr(raw);
    let Some(file) = session
        .current
        .lock()
        .ok()
        .and_then(|s| s.1.clone())
        .filter(|src| src.url == uri && src.in_scope())
    else {
        return Err(E_ACCESSDENIED.into());
    };
    let mut method = PWSTR::null();
    request.Method(&mut method)?;
    let method = take_pwstr(method);
    if !matches!(method.as_str(), "GET" | "HEAD") {
        return Err(E_ACCESSDENIED.into());
    }
    let headers = request.Headers()?;
    let mut range = PWSTR::null();
    let range = if headers.GetHeader(w!("Range"), &mut range).is_ok() && !range.is_null() {
        take_pwstr(range)
    } else {
        String::new()
    };
    let Some(window) = byte_range(&range, file.size) else {
        let h = HSTRING::from(format!(
            "Content-Range: bytes */{}\r\nContent-Length: 0\r\nCache-Control: no-store",
            file.size
        ));
        return env.CreateWebResourceResponse(None, 416, w!("Range Not Satisfiable"), &h);
    };
    let mut h=format!("Content-Type: {}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff",
        file.mime,window.end-window.start);
    let (status, reason) = if range.is_empty() {
        (200, w!("OK"))
    } else {
        h.push_str(&format!(
            "\r\nContent-Range: bytes {}-{}/{}",
            window.start,
            window.end - 1,
            file.size
        ));
        (206, w!("Partial Content"))
    };
    let stream: Option<IStream> = (method == "GET").then(|| {
        MediaStream {
            source: Arc::downgrade(&file),
            window,
            cursor: Mutex::new(0),
        }
        .into()
    });
    env.CreateWebResourceResponse(stream.as_ref(), status, reason, &HSTRING::from(h))
}

pub(crate) unsafe fn attach(web: &ICoreWebView2, session: &Arc<Session>) {
    session.ready.store(false, SeqCst);
    session.reset();
    // Keep unsupported runtimes usable for search and regular file opening.
    let Ok(env) = web
        .cast::<ICoreWebView2_2>()
        .and_then(|web| web.Environment())
    else {
        return;
    };
    let filter = HSTRING::from(format!("{HOST}*"));
    if web
        .AddWebResourceRequestedFilter(&filter, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)
        .is_err()
    {
        return;
    }
    let owner = session.clone();
    let mut token = 0;
    let handler = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
        if let Some(event) = args {
            // Fail closed, including stale range requests after changing items.
            let response = match deliver(&env, &event, &owner) {
                Ok(r) => r,
                Err(_) => env.CreateWebResourceResponse(
                    None,
                    404,
                    w!("Not Found"),
                    w!("Cache-Control: no-store\r\nContent-Length: 0"),
                )?,
            };
            event.SetResponse(&response)?;
        }
        Ok(())
    }));
    if web.add_WebResourceRequested(&handler, &mut token).is_ok() {
        session.ready.store(true, SeqCst);
    }
}
