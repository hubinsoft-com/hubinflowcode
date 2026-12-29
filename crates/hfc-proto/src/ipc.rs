// 앱·CLI·훅과 데몬 사이의 로컬 연결: macOS·Linux는 Unix 소켓, Windows는 명명된 파이프
pub use imp::{Listener, connect, endpoint, exists, remove};

#[cfg(unix)]
mod imp {
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
    use tokio::net::{UnixListener, UnixStream};

    /// 데몬 홈 아래의 소켓 파일
    pub fn endpoint(home: &Path) -> PathBuf {
        home.join("hfc.sock")
    }

    pub fn exists(path: &Path) -> bool {
        path.exists()
    }

    pub fn remove(path: &Path) {
        let _ = std::fs::remove_file(path);
    }

    pub struct Listener(UnixListener);

    impl Listener {
        /// 남아 있는 소켓 파일은 죽은 데몬의 것이다 (부르는 쪽이 잠금을 잡고 있다). 본인만 쓸 수 있게 연다.
        pub fn bind(path: &Path) -> io::Result<Self> {
            if path.exists() {
                std::fs::remove_file(path)?;
            }
            let listener = UnixListener::bind(path)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Listener(listener))
        }

        pub async fn accept(&mut self) -> io::Result<(OwnedReadHalf, OwnedWriteHalf)> {
            Ok(self.0.accept().await?.0.into_split())
        }
    }

    pub async fn connect(path: &Path) -> io::Result<(OwnedReadHalf, OwnedWriteHalf)> {
        Ok(UnixStream::connect(path).await?.into_split())
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use tokio::io::{ReadHalf, WriteHalf};
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions};
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows_sys::Win32::Security::{GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// 데몬 홈마다 다른 파이프 이름 (파이프는 폴더 안에 둘 수 없어 홈 경로의 해시를 쓴다)
    pub fn endpoint(home: &Path) -> PathBuf {
        let key = home.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
        // FNV-1a 64
        let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3));
        PathBuf::from(format!(r"\\.\pipe\hfc-{hash:016x}"))
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    /// 파이프를 열어 보지 않고 있는지만 본다 (열면 데몬 쪽에 빈 연결이 하나 생긴다)
    pub fn exists(path: &Path) -> bool {
        // SAFETY: 0으로 끝나는 UTF-16 문자열을 넘긴다
        let ok = unsafe { WaitNamedPipeW(wide(path).as_ptr(), 1) } != 0;
        ok || io::Error::last_os_error().raw_os_error() != Some(ERROR_FILE_NOT_FOUND as i32)
    }

    /// 파이프는 데몬이 끝나면 사라진다
    pub fn remove(_path: &Path) {}

    /// 이 프로세스를 실행한 사용자의 SID ("S-1-5-21-…")
    fn my_sid() -> io::Result<String> {
        // SAFETY: 버퍼는 TOKEN_USER 정렬(포인터)에 맞는 u64 배열이고, 받은 포인터는 버퍼 안을 가리킨다.
        // ConvertSidToStringSidW가 준 문자열은 LocalFree로 돌려준다.
        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut buf = [0u64; 64];
            let mut len = 0u32;
            let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), std::mem::size_of_val(&buf) as u32, &mut len);
            let err = io::Error::last_os_error();
            CloseHandle(token);
            if ok == 0 {
                return Err(err);
            }
            let user = &*(buf.as_ptr() as *const TOKEN_USER);
            let mut text: *mut u16 = std::ptr::null_mut();
            if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
                return Err(io::Error::last_os_error());
            }
            let n = (0..).take_while(|&i| *text.add(i) != 0).count();
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
            LocalFree(text.cast());
            Ok(sid)
        }
    }

    /// 본인 계정만 쓸 수 있는 파이프 인스턴스. 기본 권한은 다른 사용자에게도 읽기를 주므로 직접 지정한다.
    fn create(path: &Path, sid: &str, first: bool) -> io::Result<NamedPipeServer> {
        let sddl: Vec<u16> = format!("D:P(A;;GA;;;{sid})").encode_utf16().chain([0]).collect();
        // SAFETY: sddl은 0으로 끝나고, 만들어진 보안 설명자는 파이프를 만든 뒤 LocalFree로 돌려준다 (커널이 복사해 간다)
        unsafe {
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut attrs = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 };
            let server = ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(path, &mut attrs as *mut SECURITY_ATTRIBUTES as *mut c_void);
            LocalFree(sd.cast());
            server
        }
    }

    pub struct Listener {
        path: PathBuf,
        sid: String,
        /// 다음 클라이언트를 기다리는 인스턴스
        next: NamedPipeServer,
    }

    impl Listener {
        /// 같은 이름의 파이프가 이미 있으면 실패한다 (다른 프로세스가 이름을 가로채지 못하게)
        pub fn bind(path: &Path) -> io::Result<Self> {
            let sid = my_sid()?;
            let next = create(path, &sid, true)?;
            Ok(Listener { path: path.to_path_buf(), sid, next })
        }

        pub async fn accept(&mut self) -> io::Result<(ReadHalf<NamedPipeServer>, WriteHalf<NamedPipeServer>)> {
            self.next.connect().await?;
            let fresh = create(&self.path, &self.sid, false)?;
            Ok(tokio::io::split(std::mem::replace(&mut self.next, fresh)))
        }
    }

    pub async fn connect(path: &Path) -> io::Result<(ReadHalf<NamedPipeClient>, WriteHalf<NamedPipeClient>)> {
        // 데몬이 다음 인스턴스를 만드는 사이에는 "사용 중"이 온다 → 잠깐 뒤 다시
        for _ in 0..40 {
            match ClientOptions::new().open(path) {
                Ok(c) => return Ok(tokio::io::split(c)),
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => tokio::time::sleep(Duration::from_millis(25)).await,
                Err(e) => return Err(e),
            }
        }
        Ok(tokio::io::split(ClientOptions::new().open(path)?))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        #[test]
        fn endpoint_is_stable_per_home() {
            let a = endpoint(Path::new(r"C:\Users\me\.hfc"));
            assert_eq!(a, endpoint(Path::new("c:/users/ME/.hfc/")));
            assert_ne!(a, endpoint(Path::new(r"C:\Users\you\.hfc")));
            assert!(a.to_string_lossy().starts_with(r"\\.\pipe\hfc-"));
        }

        #[tokio::test]
        async fn pipe_serves_clients_one_after_another() {
            let path = endpoint(&std::env::temp_dir().join(format!("hfc-ipc-test-{}", std::process::id())));
            assert!(!exists(&path));
            let mut listener = Listener::bind(&path).unwrap();
            assert!(exists(&path));
            // 같은 이름을 두 번 열 수 없다
            assert!(Listener::bind(&path).is_err());
            assert!(my_sid().unwrap().starts_with("S-1-"));
            let server = tokio::spawn(async move {
                for _ in 0..3 {
                    let (mut rd, mut wr) = listener.accept().await.unwrap();
                    let mut buf = [0u8; 4];
                    rd.read_exact(&mut buf).await.unwrap();
                    wr.write_all(&buf).await.unwrap();
                }
            });
            for i in 0..3u8 {
                let (mut rd, mut wr) = connect(&path).await.unwrap();
                wr.write_all(&[i, 1, 2, 3]).await.unwrap();
                let mut buf = [0u8; 4];
                rd.read_exact(&mut buf).await.unwrap();
                assert_eq!(buf, [i, 1, 2, 3]);
            }
            server.await.unwrap();
        }
    }
}
