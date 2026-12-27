//! One public release endpoint, one download, at most one GitHub asset redirect.
//! The temporary CDN query string must never be exposed in logs or error messages.
use anyhow::{bail, ensure, Context, Result};
use std::io::Write;

const MAX_URL: usize = 8192;
const UNTRUSTED: &str = "更新地址不符合要求";
const INVALID: &str = "更新服务器返回的数据不完整或格式不正确";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Metadata,
    Download,
    Asset,
}

fn release_path(path: &str) -> bool {
    let Some((v, file)) = path
        .strip_prefix("/Pretic/Perch/releases/download/v")
        .and_then(|rest| rest.split_once('/'))
    else {
        return false;
    };
    v.split('.').count() == 3
        && v.split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        && (file == format!("Perch-{v}-Setup-x64.exe")
            || file == format!("Perch-{v}-Portable-x64.zip"))
}

// WinHTTP receives the host and object name separately. No arbitrary authority,
// credentials, port, protocol-relative path or unescaped control character can pass.
fn target(url: &str, redirected: bool) -> Result<(Source, &str, &str)> {
    ensure!(
        url.len() <= MAX_URL
            && url
                .bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b'\\' | b'#')),
        UNTRUSTED
    );
    let rest = url.strip_prefix("https://").context(UNTRUSTED)?;
    let (host, path) = rest.split_at(rest.find('/').context(UNTRUSTED)?);
    let source =
        match (redirected, host) {
            (false, "api.github.com") if path == "/repos/Pretic/Perch/releases/latest" => {
                Source::Metadata
            }
            (false, "github.com") if release_path(path) => Source::Download,
            (true, "release-assets.githubusercontent.com" | "objects.githubusercontent.com") => {
                let name = path.split_once('?').map_or(path, |(p, _)| p);
                ensure!(
                    name.starts_with("/github-production-release-asset/")
                        || name.starts_with("/github-production-release-asset-"),
                    UNTRUSTED
                );
                ensure!(
                    name[1..].split('/').all(|p| !p.is_empty()
                        && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')),
                    UNTRUSTED
                );
                for part in path.split('%').skip(1) {
                    let encoded = part.get(..2).context(UNTRUSTED)?;
                    ensure!(encoded.bytes().all(|b| b.is_ascii_hexdigit()), UNTRUSTED);
                    let byte =
                        u8::from_str_radix(encoded, 16).map_err(|_| anyhow::anyhow!(UNTRUSTED))?;
                    ensure!(!byte.is_ascii_control() && byte != b'\\', UNTRUSTED);
                }
                Source::Asset
            }
            _ => bail!(UNTRUSTED),
        };
    Ok((source, host, path))
}

fn redirect(source: Source, status: u16) -> Result<bool> {
    match status {
        200 => Ok(false),
        301 | 302 | 303 | 307 | 308 if source == Source::Download => Ok(true),
        403 | 429 => bail!("GitHub 暂时拒绝请求或已达到访问上限，请稍后再试"),
        _ => bail!("GitHub 更新请求失败（HTTP {status}）"),
    }
}

// A length is optional for streamed JSON and HTTP/2. Reject partial responses
// and content coding before writing anything to the caller's output.
fn body_length(
    length: Option<&str>,
    coding: Option<&str>,
    range: Option<&str>,
) -> Result<Option<usize>> {
    ensure!(
        range.is_none() && coding.is_none_or(|s| s.eq_ignore_ascii_case("identity")),
        INVALID
    );
    length
        .map(|s| {
            ensure!(
                !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()),
                INVALID
            );
            s.parse::<usize>().context(INVALID)
        })
        .transpose()
}

fn copy_limited(
    limit: usize,
    length: Option<usize>,
    out: &mut dyn Write,
    mut read: impl FnMut(&mut [u8]) -> Result<usize>,
) -> Result<usize> {
    const TOO_BIG: &str = "更新数据超过大小限制";
    ensure!(length.is_none_or(|n| n <= limit), TOO_BIG);
    let mut buf = vec![0; 64 * 1024];
    let mut total = 0;
    loop {
        let n = read(&mut buf)?;
        if n == 0 {
            ensure!(total > 0 && length.is_none_or(|len| total == len), INVALID);
            return Ok(total);
        }
        ensure!(n <= limit - total, TOO_BIG);
        total += n;
        ensure!(length.is_none_or(|len| total <= len), INVALID);
        out.write_all(buf.get(..n).context(INVALID)?)
            .map_err(|_| anyhow::anyhow!("无法写入更新文件，请检查可用空间和权限"))?;
    }
}

#[cfg(windows)]
pub(super) fn get(url: &str, limit: usize, output: &mut dyn Write) -> Result<usize> {
    win::get(url, limit, output)
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::{
        ffi::c_void,
        ptr::{null, null_mut},
        time::{Duration, Instant},
    };
    use windows::{
        core::{w, HRESULT, HSTRING, PCWSTR},
        Win32::Networking::WinHttp::*,
    };

    const NETWORK: &str = "无法连接 GitHub 更新服务，请检查网络后重试";

    struct Handle(*mut c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }

    impl Handle {
        fn new(raw: *mut c_void) -> Result<Self> {
            ensure!(!raw.is_null(), NETWORK);
            Ok(Self(raw))
        }
        fn option(&self, option: u32, value: u32) -> Result<()> {
            unsafe {
                WinHttpSetOption(Some(self.0), option, Some(&value.to_ne_bytes())).context(NETWORK)
            }
        }

        fn header(&self, kind: u32) -> Result<Option<String>> {
            let mut buf = vec![0u16; MAX_URL + 1];
            let mut bytes = (buf.len() * 2) as u32;
            let result = unsafe {
                WinHttpQueryHeaders(
                    self.0,
                    kind,
                    PCWSTR::null(),
                    Some(buf.as_mut_ptr().cast()),
                    &mut bytes,
                    null_mut(),
                )
            };
            match result {
                Ok(()) => {
                    ensure!(bytes % 2 == 0 && bytes as usize / 2 <= MAX_URL, INVALID);
                    Ok(Some(
                        String::from_utf16(&buf[..bytes as usize / 2]).context(INVALID)?,
                    ))
                }
                Err(e) if e.code() == HRESULT::from_win32(ERROR_WINHTTP_HEADER_NOT_FOUND) => {
                    Ok(None)
                }
                Err(_) => bail!(INVALID),
            }
        }
    }

    fn session() -> Result<Handle> {
        // Synchronous WinHTTP handles run on the updater worker only. Buffers and
        // parent handles remain live until the corresponding call returns.
        let session = unsafe {
            Handle::new(WinHttpOpen(
                w!("Perch-Updater"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?
        };
        unsafe {
            WinHttpSetTimeouts(session.0, 5000, 8000, 10000, 15000).context(NETWORK)?;
        }
        session.option(
            WINHTTP_OPTION_SECURE_PROTOCOLS,
            WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3,
        )?;
        session.option(WINHTTP_OPTION_CONNECT_RETRIES, 2)?;
        session.option(WINHTTP_OPTION_RECEIVE_RESPONSE_TIMEOUT, 20000)?;
        session.option(WINHTTP_OPTION_MAX_RESPONSE_HEADER_SIZE, 64 * 1024)?;
        Ok(session)
    }

    fn prepare(session: &Handle, host: &str, path: &str) -> Result<(Handle, Handle)> {
        let host = HSTRING::from(host);
        let path = HSTRING::from(path);
        // Connect anew for the redirect, so SNI and certificate validation
        // use the CDN's own DNS name. Never copy a Host or Referer header.
        let connection = unsafe { Handle::new(WinHttpConnect(session.0, &host, 443, 0))? };
        let request = unsafe {
            Handle::new(WinHttpOpenRequest(
                connection.0,
                w!("GET"),
                &path,
                PCWSTR::null(),
                PCWSTR::null(),
                null(),
                WINHTTP_FLAG_SECURE | WINHTTP_FLAG_ESCAPE_DISABLE_QUERY,
            ))?
        };
        request.option(
            WINHTTP_OPTION_AUTOLOGON_POLICY,
            WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH,
        )?;
        request.option(
            WINHTTP_OPTION_DISABLE_FEATURE,
            WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION,
        )?;
        Ok((connection, request))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn windows_accepts_https_session_and_request_options() -> Result<()> {
            let session = session()?;
            // Deliberately stop before WinHttpSendRequest.
            let (_connection, _request) = prepare(
                &session,
                "api.github.com",
                "/repos/Pretic/Perch/releases/latest",
            )?;
            Ok(())
        }
    }

    pub(super) fn get(url: &str, limit: usize, output: &mut dyn Write) -> Result<usize> {
        let (initial, _, _) = target(url, false)?;
        let deadline = Instant::now()
            + Duration::from_secs(if initial == Source::Metadata { 30 } else { 600 });
        let check_time = || -> Result<()> {
            ensure!(Instant::now() < deadline, "更新请求超时，请稍后重试");
            Ok(())
        };
        let session = session()?;
        let mut location = None::<String>;
        loop {
            check_time()?;
            let (source, host, path) =
                target(location.as_deref().unwrap_or(url), location.is_some())?;
            let (_connection, request) = prepare(&session, host, path)?;
            let accept = if source == Source::Metadata {
                "application/vnd.github+json"
            } else {
                "application/octet-stream"
            };
            let headers: Vec<u16> = format!("Accept: {accept}\r\nAccept-Encoding: identity\r\n")
                .encode_utf16()
                .collect();
            unsafe {
                WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0).context(NETWORK)?;
                WinHttpReceiveResponse(request.0, null_mut()).context(NETWORK)?;
            }
            check_time()?;
            let status = request
                .header(WINHTTP_QUERY_STATUS_CODE)?
                .context(INVALID)?
                .parse::<u16>()
                .context(INVALID)?;
            if redirect(source, status)? {
                location = Some(request.header(WINHTTP_QUERY_LOCATION)?.context(UNTRUSTED)?);
                continue;
            }
            let length = body_length(
                request.header(WINHTTP_QUERY_CONTENT_LENGTH)?.as_deref(),
                request.header(WINHTTP_QUERY_CONTENT_ENCODING)?.as_deref(),
                request.header(WINHTTP_QUERY_CONTENT_RANGE)?.as_deref(),
            )?;
            return copy_limited(limit, length, output, |buf| {
                check_time()?;
                let mut bytes = 0;
                unsafe {
                    WinHttpReadData(
                        request.0,
                        buf.as_mut_ptr().cast(),
                        buf.len() as u32,
                        &mut bytes,
                    )
                    .context(NETWORK)?;
                }
                check_time()?;
                Ok(bytes as usize)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const API: &str = "https://api.github.com/repos/Pretic/Perch/releases/latest";
    const ASSET: &str =
        "https://github.com/Pretic/Perch/releases/download/v1.2.3/Perch-1.2.3-Setup-x64.exe";
    const CDN: &str = "https://release-assets.githubusercontent.com/github-production-release-asset/123/abc-123?file=a%20b&sig=a%2Fb%3D";

    #[test]
    fn only_metadata_or_project_assets_then_one_cdn_redirect() {
        assert!(target(API, false).is_ok());
        assert!(target(ASSET, false).is_ok());
        assert!(target(&ASSET.replace("Setup-x64.exe", "Portable-x64.zip"), false).is_ok());
        assert!(target(CDN, true).is_ok());
        assert!(target(
            &CDN.replace("release-assets.", "objects.")
                .replace("asset/", "asset-2e65be/"),
            true
        )
        .is_ok());
        assert!(target(CDN, false).is_err());
        assert!(target(API, true).is_err());
        assert!(target(ASSET, true).is_err());
        assert!(redirect(Source::Download, 302).unwrap());
        assert!(redirect(Source::Asset, 302).is_err());
        assert!(redirect(Source::Metadata, 302).is_err());
        for status in [204, 206, 304, 403, 404, 429, 500] {
            assert!(redirect(Source::Download, status).is_err());
        }
        assert!(!redirect(Source::Download, 200).unwrap());
    }

    #[test]
    fn reject_ambiguous_destinations_and_controls() {
        for bad in [
            "http://github.com",
            "https://user@github.com",
            "https://github.com@other.invalid",
            "https://github.com:443",
            "https://github.com.evil.invalid",
            "https://github.com\\@evil.invalid",
            "https://github.com%00",
            "https://github.com\r\n",
            "https://github.com\0",
            "https://github。com",
        ] {
            assert!(target(&ASSET.replace("https://github.com", bad), false).is_err());
        }
        for suffix in [
            "#bad", "\n", "%0A", "%0d", "%00", "%5C", "%", "%ZZ", " a", "\\a",
        ] {
            assert!(target(&format!("{CDN}{suffix}"), true).is_err());
        }
        assert!(target(&ASSET.replace("v1.2.3", "v1.2.4"), false).is_err());
        assert!(target(&ASSET.replace("Pretic", "Another"), false).is_err());
        assert!(target(&CDN.replace("/123/", "/../"), true).is_err());
        assert!(target(&format!("{CDN}{}", "x".repeat(MAX_URL)), true).is_err());
    }

    #[test]
    fn accept_streamed_metadata_and_identity_assets_only() {
        assert_eq!(body_length(None, None, None).unwrap(), None);
        assert_eq!(
            body_length(Some("1782487"), Some("identity"), None).unwrap(),
            Some(1782487)
        );
        for bad in ["", "4,4", "4 4", "+4", "-1", "9999999999999999999999999"] {
            assert!(body_length(Some(bad), None, None).is_err());
        }
        assert!(body_length(None, Some("gzip"), None).is_err());
        assert!(body_length(Some("4"), None, Some("bytes 0-3/9")).is_err());
    }

    #[test]
    fn many_chunks_keep_the_exact_size_and_contents() -> Result<()> {
        let n = 14 * 1024 * 1024 + 19;
        let mut writer = Vec::new();
        let mut left = n;
        let copied = copy_limited(n, Some(n), &mut writer, |buf| {
            let count = left.min(buf.len()).min(32759);
            for (i, byte) in buf[..count].iter_mut().enumerate() {
                *byte = (n - left + i) as u8;
            }
            left -= count;
            Ok(count)
        })?;
        assert_eq!(copied, n);
        assert_eq!(writer.len(), n);
        assert!(writer.iter().enumerate().all(|(i, &b)| b == i as u8));
        Ok(())
    }

    #[test]
    fn enforce_limit_with_or_without_content_length() {
        fn copy(len: Option<usize>, parts: &[&[u8]]) -> Result<Vec<u8>> {
            let mut iter = parts.iter();
            let mut out = vec![];
            copy_limited(4, len, &mut out, |buf| {
                let piece = iter.next().copied().unwrap_or_default();
                buf[..piece.len()].copy_from_slice(piece);
                Ok(piece.len())
            })?;
            Ok(out)
        }
        assert_eq!(copy(None, &[b"1", b"234"]).unwrap(), b"1234");
        assert_eq!(copy(Some(4), &[b"12", b"34"]).unwrap(), b"1234");
        assert!(copy(Some(4), &[b"123"]).is_err());
        assert!(copy(Some(3), &[b"1234"]).is_err());
        assert!(copy(Some(5), &[]).is_err());
        assert!(copy(None, &[b"1234", b"5"]).is_err());
        assert!(copy(None, &[]).is_err());
        assert!(copy_limited(4, None, &mut vec![], |_| bail!("interrupted")).is_err());
    }
}
