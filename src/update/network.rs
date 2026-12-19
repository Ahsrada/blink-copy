use super::{CURRENT, sha256, version};
use crate::shell::registration::wide;
use std::{
    ffi::c_void,
    io,
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    time::{Duration, Instant},
};
use windows_sys::{Win32::Networking::WinHttp::*, core::w};

const LATEST: &str = "/repos/Ahsrada/blink-copy/releases/latest";
const RELEASES: &str = "/Ahsrada/blink-copy/releases/download";

pub(super) fn latest() -> io::Result<Option<String>> {
    Ok(Client::open(&AtomicBool::new(false))?
        .latest(CURRENT)?
        .map(|release| release.version))
}

pub(super) fn download(
    version: &str,
    cancel: &AtomicBool,
    progress: &dyn Fn(u8),
) -> io::Result<Vec<u8>> {
    let client = Client::open(cancel)?;
    let release = client
        .latest(CURRENT)?
        .filter(|r| r.version == version)
        .ok_or_else(|| io::Error::other("최신 버전이 바뀌었습니다. 버전을 다시 확인하세요."))?;
    client.download(&release, progress)
}

struct Release {
    version: String,
    size: usize,
    digest: [u8; 32],
}

fn filename(tag: &str) -> String {
    format!("blink-copy-{tag}-windows-x64.zip")
}

impl Release {
    fn verify(&self, zip: &[u8]) -> io::Result<()> {
        if zip.len() == self.size && sha256(zip)? == self.digest {
            return Ok(());
        }
        Err(io::Error::other(
            "GitHub 릴리스의 파일 크기 또는 SHA-256이 일치하지 않습니다.",
        ))
    }
}

fn available(data: &[u8], current: &str) -> io::Result<Option<Release>> {
    let invalid = || io::Error::other("GitHub 릴리스 정보를 확인할 수 없습니다.");
    let info: serde_json::Value = serde_json::from_slice(data).map_err(|_| invalid())?;
    if info["draft"].as_bool().ok_or_else(invalid)?
        || info["prerelease"].as_bool().ok_or_else(invalid)?
    {
        return Ok(None);
    }
    let tag = info["tag_name"].as_str().ok_or_else(invalid)?;
    if version(tag).ok_or_else(invalid)? <= version(current).ok_or_else(invalid)? {
        return Ok(None);
    }
    let expected = filename(tag);
    let mut matches = info["assets"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .filter(|asset| asset["name"].as_str() == Some(&expected));
    let asset = matches.next().ok_or_else(invalid)?;
    if matches.next().is_some() || asset["state"] != "uploaded" {
        return Err(invalid());
    }
    let size = asset["size"]
        .as_u64()
        .filter(|n| (1..=32 * 1024 * 1024).contains(n))
        .ok_or_else(invalid)? as usize;
    let hex = asset["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(invalid)?;
    let mut digest = [0; 32];
    for (i, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(|_| invalid())?;
    }
    Ok(Some(Release {
        version: tag.into(),
        size,
        digest,
    }))
}

struct Handle(*mut c_void);

impl Handle {
    fn new(handle: *mut c_void) -> io::Result<Self> {
        if handle.is_null() {
            Err(network_error())
        } else {
            Ok(Self(handle))
        }
    }

    fn query<T>(&self, header: u32, buffer: &mut [T]) -> io::Result<usize> {
        let mut bytes = size_of_val(buffer) as u32;
        success(unsafe {
            WinHttpQueryHeaders(
                self.0,
                header,
                null(),
                buffer.as_mut_ptr().cast(),
                &mut bytes,
                null_mut(),
            )
        })?;
        Ok(bytes as usize / size_of::<T>())
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn network_error() -> io::Error {
    io::Error::other(format!(
        "GitHub 연결에 실패했습니다. {}",
        io::Error::last_os_error()
    ))
}

fn success(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(network_error())
    } else {
        Ok(())
    }
}

struct Client<'a> {
    session: Handle,
    cancel: &'a AtomicBool,
    start: Instant,
}

impl<'a> Client<'a> {
    fn open(cancel: &'a AtomicBool) -> io::Result<Self> {
        let session = unsafe {
            let handle = Handle::new(WinHttpOpen(
                w!("Blink-Copy"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                null(),
                null(),
                0,
            ))?;
            success(WinHttpSetTimeouts(handle.0, 5000, 8000, 10000, 15000))?;
            handle
        };
        Ok(Self {
            session,
            cancel,
            start: Instant::now(),
        })
    }

    fn check(&self) -> io::Result<()> {
        if self.cancel.load(Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "업데이트를 취소했습니다.",
            ));
        }
        if self.start.elapsed() > Duration::from_secs(180) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "업데이트 요청 시간이 초과되었습니다.",
            ));
        }
        Ok(())
    }

    fn latest(&self, current: &str) -> io::Result<Option<Release>> {
        let data = self.get("api.github.com", LATEST, 512 * 1024, |_| {})?;
        available(&data, current)
    }

    fn download(&self, release: &Release, progress: &dyn Fn(u8)) -> io::Result<Vec<u8>> {
        let path = format!(
            "{RELEASES}/{}/{}",
            release.version,
            filename(&release.version)
        );
        let mut previous = 0;
        let zip = self.get("github.com", &path, release.size, |bytes| {
            let percent = (bytes * 100 / release.size).min(99) as u8;
            if percent != previous {
                progress(percent);
                previous = percent;
            }
        })?;
        release.verify(&zip)?;
        self.check()?;
        progress(100);
        Ok(zip)
    }

    fn get(
        &self,
        host: &str,
        path: &str,
        limit: usize,
        mut progress: impl FnMut(usize),
    ) -> io::Result<Vec<u8>> {
        let mut redirect: Option<String> = None;
        loop {
            self.check()?;
            let (server, object) = match &redirect {
                Some(url) => asset_url(url)?,
                None => (host, path),
            };
            let conn = Handle::new(unsafe {
                WinHttpConnect(self.session.0, wide(server).as_ptr(), 443, 0)
            })?;
            let request = Handle::new(unsafe {
                WinHttpOpenRequest(
                    conn.0,
                    w!("GET"),
                    wide(object).as_ptr(),
                    null(),
                    null(),
                    null(),
                    WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH,
                )
            })?;
            let disable = WINHTTP_DISABLE_AUTHENTICATION
                | WINHTTP_DISABLE_COOKIES
                | WINHTTP_DISABLE_REDIRECTS;
            unsafe {
                success(WinHttpSetOption(
                    request.0,
                    WINHTTP_OPTION_DISABLE_FEATURE,
                    (&raw const disable).cast(),
                    size_of_val(&disable) as u32,
                ))?;
                success(WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0))?;
                self.check()?;
                success(WinHttpReceiveResponse(request.0, null_mut()))?;
            }
            self.check()?;
            let mut status = 0u32;
            request.query(
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                std::slice::from_mut(&mut status),
            )?;
            match status {
                200 => return self.read(&request, limit, &mut progress),
                301 | 302 | 303 | 307 | 308 if host == "github.com" && redirect.is_none() => {
                    let mut location = [0u16; 8192];
                    let n = request.query(WINHTTP_QUERY_LOCATION, &mut location)?;
                    redirect = Some(
                        String::from_utf16(&location[..n])
                            .map_err(|_| io::Error::other("잘못된 다운로드 주소입니다."))?,
                    );
                }
                403 | 429 => {
                    return Err(io::Error::other(
                        "GitHub 요청이 제한되었습니다. 잠시 후 다시 시도하세요.",
                    ));
                }
                404 => {
                    return Err(io::Error::other(
                        "GitHub에서 업데이트 파일을 찾을 수 없습니다.",
                    ));
                }
                _ => {
                    return Err(io::Error::other(format!(
                        "GitHub 요청 실패 (HTTP {status})"
                    )));
                }
            }
        }
    }

    fn read(
        &self,
        request: &Handle,
        limit: usize,
        progress: &mut dyn FnMut(usize),
    ) -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        let mut buffer = [0u8; 32768];
        loop {
            let mut n = 0;
            success(unsafe {
                WinHttpReadData(
                    request.0,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    &mut n,
                )
            })?;
            self.check()?;
            if n == 0 {
                return Ok(data);
            }
            if data.len() + n as usize > limit {
                return Err(io::Error::other(
                    "업데이트 파일이 허용 크기를 초과했습니다.",
                ));
            }
            data.extend_from_slice(&buffer[..n as usize]);
            progress(data.len());
        }
    }
}

fn asset_url(url: &str) -> io::Result<(&str, &str)> {
    let invalid = || io::Error::other("허용되지 않은 업데이트 주소입니다.");
    let target = url.strip_prefix("https://").ok_or_else(invalid)?;
    let (host, path) = target.split_at(target.find('/').ok_or_else(invalid)?);
    if !matches!(
        host,
        "release-assets.githubusercontent.com" | "objects.githubusercontent.com"
    ) || path.contains(['\\', '#'])
        || !path.bytes().all(|c| c.is_ascii_graphic())
    {
        return Err(invalid());
    }
    Ok((host, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_stable_release_only() {
        let data = br#"{"draft":false,"prerelease":false,"tag_name":"0.1.10","assets":[{"name":"blink-copy-0.1.10-windows-x64.zip","state":"uploaded","size":3,"digest":"sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"}]}"#;
        let release = available(data, "0.1.9").unwrap().unwrap();
        assert_eq!(release.version, "0.1.10");
        release.verify(b"abc").unwrap();
        assert!(release.verify(b"abd").is_err());
        assert!(release.verify(b"ab").is_err());
        assert!(available(data, "0.1.10").unwrap().is_none());
        assert!(
            available(br#"{"draft":false,"prerelease":true}"#, "0.1.9")
                .unwrap()
                .is_none()
        );
        assert!(
            available(
                br#"{"draft":false,"prerelease":false,"tag_name":"0.1.10/x"}"#,
                "0.1.9"
            )
            .is_err()
        );
    }

    #[test]
    #[ignore]
    fn github_latest() -> io::Result<()> {
        let cancel = AtomicBool::new(false);
        let client = Client::open(&cancel)?;
        let release = client.latest("0.0.0")?.unwrap();
        let zip = client.download(&release, &|_| {})?;
        println!(
            "{}  {} bytes  {:02x?}",
            release.version,
            zip.len(),
            release.digest
        );
        if release.version == CURRENT {
            super::super::archive::unpack(&zip)?;
        }
        Ok(())
    }
}
