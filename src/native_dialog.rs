//! The Windows shell picker runs in a short-lived invocation of our own EXE.
//! A private pipe gates startup until the child belongs to a kill-on-close job.
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawWindowHandle,
    Win32WindowHandle, WindowHandle,
};
use std::{
    io::{Read, Write},
    num::NonZeroIsize,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::AsRawHandle,
        process::CommandExt,
    },
    path::PathBuf,
    process::{Command, Stdio},
    thread::{self, JoinHandle},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        Threading::CREATE_NO_WINDOW,
    },
    UI::{
        Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled},
        WindowsAndMessaging::GetWindowThreadProcessId,
    },
};

const MODE: &str = "--renamexar-native-dialog";
const MAX_PATH_BYTES: usize = 65534;
const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
pub type Selection = Result<Vec<PathBuf>, String>;

fn hwnd(owner: NonZeroIsize) -> HWND {
    owner.get() as HWND
}

fn belongs_to(owner: NonZeroIsize, pid: u32) -> bool {
    let mut actual = 0;
    unsafe { GetWindowThreadProcessId(hwnd(owner), &mut actual) != 0 && actual == pid }
}

struct Owner(NonZeroIsize);
impl HasWindowHandle for Owner {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // The parent process keeps its native window alive until the request ends.
        Ok(unsafe {
            WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(self.0)))
        })
    }
}
impl HasDisplayHandle for Owner {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::windows())
    }
}

fn encode(paths: &[PathBuf]) -> Result<Vec<u8>, String> {
    let mut result = Vec::new();
    for path in paths {
        let bytes: Vec<u8> = path
            .as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect();
        if bytes.is_empty()
            || bytes.len() > MAX_PATH_BYTES
            || result.len() + 4 + bytes.len() > MAX_RESPONSE_BYTES
        {
            return Err("Invalid dialog selection size".into());
        }
        result.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        result.extend_from_slice(&bytes);
    }
    Ok(result)
}

fn decode(mut bytes: &[u8]) -> Selection {
    if bytes.len() > MAX_RESPONSE_BYTES {
        return Err("Invalid dialog response size".into());
    }
    let mut paths = Vec::new();
    while !bytes.is_empty() {
        let (length, rest) = bytes.split_at_checked(4).ok_or("Invalid dialog response")?;
        let length = u32::from_le_bytes(length.try_into().map_err(|_| "Invalid length")?) as usize;
        if length == 0 || length > MAX_PATH_BYTES || !length.is_multiple_of(2) {
            return Err("Invalid dialog path length".into());
        }
        let (path, rest) = rest.split_at_checked(length).ok_or("Invalid dialog path")?;
        let (pairs, _) = path.as_chunks::<2>();
        let wide: Vec<u16> = pairs.iter().copied().map(u16::from_le_bytes).collect();
        if wide.contains(&0) {
            return Err("Invalid dialog path".into());
        }
        let path = PathBuf::from(std::ffi::OsString::from_wide(&wide));
        if !path.is_absolute() {
            return Err("Dialog returned a relative path".into());
        }
        paths.push(path);
        bytes = rest;
    }
    Ok(paths)
}

/// Called before settings, updater acknowledgement or graphics initialization.
pub fn helper_mode() {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(MODE)) {
        return;
    }
    let result = (|| -> Result<(), String> {
        let owner = args
            .next()
            .and_then(|v| v.to_str()?.parse::<isize>().ok())
            .and_then(NonZeroIsize::new)
            .ok_or("Missing dialog owner")?;
        let pid = args
            .next()
            .and_then(|v| v.to_str()?.parse::<u32>().ok())
            .ok_or("Missing dialog owner process")?;
        let kind = match args.next().and_then(|v| v.into_string().ok()).as_deref() {
            Some("files") => "files",
            Some("folder") => "folder",
            Some("profile-import") => "profile-import",
            Some("profile-export") => "profile-export",
            _ => return Err("Invalid dialog kind".into()),
        };
        let _english = match args.next().and_then(|v| v.into_string().ok()).as_deref() {
            Some("en") => true,
            Some("de") => false,
            _ => return Err("Invalid dialog language".into()),
        };
        if args.next().is_some() {
            return Err("Unexpected dialog arguments".into());
        }
        let mut gate = [0u8];
        std::io::stdin()
            .read_exact(&mut gate)
            .map_err(|e| e.to_string())?;
        if gate != [1] || !belongs_to(owner, pid) {
            return Err("Invalid dialog owner".into());
        }
        let owner = Owner(owner);
        let picker = rfd::FileDialog::new().set_parent(&owner);
        let paths = match kind {
            "files" => picker.pick_files().unwrap_or_default(),
            "folder" => picker.pick_folder().into_iter().collect(),
            "profile-import" => picker
                .add_filter("RenameXar JSON", &["json"])
                .pick_file()
                .into_iter()
                .collect(),
            "profile-export" => picker
                .add_filter("RenameXar JSON", &["json"])
                .set_file_name("RenameXar-profile.json")
                .save_file()
                .into_iter()
                .collect(),
            _ => return Err("Invalid dialog kind".into()),
        };
        let bytes = encode(&paths)?;
        let mut out = std::io::stdout().lock();
        out.write_all(&bytes)
            .and_then(|_| out.flush())
            .map_err(|e| e.to_string())?;
        Ok(())
    })();
    std::process::exit(if result.is_ok() { 0 } else { 1 });
}

struct Job(HANDLE);
impl Job {
    fn new() -> Result<Self, String> {
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let job = Self(handle);
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&info) as u32,
            ) == 0
            {
                return Err(std::io::Error::last_os_error().to_string());
            }
            Ok(job)
        }
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Owned by the UI controller only while the dialog is pending.
pub struct Request {
    job: Option<Job>,
    waiter: Option<JoinHandle<()>>,
    owner: NonZeroIsize,
}
impl Request {
    pub fn start(
        owner: NonZeroIsize,
        english: bool,
        kind: &'static str,
        complete: impl FnOnce(Selection) + Send + 'static,
    ) -> Result<Self, String> {
        let pid = std::process::id();
        if !belongs_to(owner, pid) || unsafe { IsWindowEnabled(hwnd(owner)) == 0 } {
            return Err("Native dialog owner unavailable".into());
        }
        let job = Job::new()?;
        let mut child = Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
            .arg(MODE)
            .arg(owner.get().to_string())
            .arg(pid.to_string())
            .arg(kind)
            .arg(if english { "en" } else { "de" })
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| e.to_string())?;
        if unsafe { AssignProcessToJobObject(job.0, child.as_raw_handle()) } == 0 {
            let error = std::io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(error.to_string());
        }
        let mut gate = child
            .stdin
            .take()
            .ok_or("Missing native dialog startup pipe")?;
        let waiter = thread::Builder::new()
            .name("xar-dialog-wait".into())
            .spawn(move || {
                // wait_with_output drains stdout while waiting, including long UTF-16 paths.
                let result = child
                    .wait_with_output()
                    .map_err(|e| e.to_string())
                    .and_then(|out| {
                        if !out.status.success() {
                            let message = if english {
                                "Native dialog ended unexpectedly"
                            } else {
                                "Dateiauswahl unerwartet beendet"
                            };
                            return Err(match out.status.code() {
                                Some(code) => format!("{message} (0x{:08x})", code as u32),
                                None => message.to_owned(),
                            });
                        }
                        decode(&out.stdout)
                    });
                complete(result);
            })
            .map_err(|e| e.to_string())?;
        let request = Self {
            job: Some(job),
            waiter: Some(waiter),
            owner,
        };
        // If this fails, Request::drop kills the child and joins the waiter.
        gate.write_all(&[1]).map_err(|e| e.to_string())?;
        drop(gate);
        Ok(request)
    }
}
impl Drop for Request {
    fn drop(&mut self) {
        // Closing the job also handles exit/update while the dialog is open.
        // On normal completion the child has already exited.
        drop(self.job.take());
        if let Some(waiter) = self.waiter.take() {
            let _ = waiter.join();
        }
        // A killed/crashed native picker may not have restored its modal owner.
        if belongs_to(self.owner, std::process::id())
            && unsafe { IsWindowEnabled(hwnd(self.owner)) == 0 }
        {
            unsafe {
                let _ = EnableWindow(hwnd(self.owner), 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn job_fixture() {
        // This fixture is inert in the ordinary test run.
        if std::env::var_os("RENAMEXAR_TEST_NATIVE_DIALOG_JOB").is_some() {
            let mut gate = [0u8];
            if std::io::stdin().read_exact(&mut gate).is_ok() {
                let marker = std::env::var_os("RENAMEXAR_TEST_DIALOG_MARKER").unwrap();
                std::fs::write(marker, b"fixture-started").unwrap();
                thread::sleep(std::time::Duration::from_secs(30));
            }
        }
    }

    #[test]
    fn closing_job_terminates_only_its_child() {
        use std::time::{Duration, Instant};
        for _ in 0..5 {
            let root = std::env::temp_dir().join(format!(
                "renamexar-dialog-test-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&root).unwrap();
            let marker = root.join("started");
            let job = Job::new().unwrap();
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "native_dialog::tests::job_fixture",
                    "--nocapture",
                ])
                .env("RENAMEXAR_TEST_NATIVE_DIALOG_JOB", "1")
                .env("RENAMEXAR_TEST_DIALOG_MARKER", &marker)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .unwrap();
            if unsafe { AssignProcessToJobObject(job.0, child.as_raw_handle()) } == 0 {
                let error = std::io::Error::last_os_error();
                let _ = child.kill();
                let _ = child.wait();
                panic!("Could not assign test child to job: {error}");
            }
            let mut gate = child.stdin.take().unwrap();
            gate.write_all(&[1]).unwrap();
            drop(gate);
            // Prove the intended fixture actually started before testing job closure.
            let started = Instant::now() + Duration::from_secs(10);
            loop {
                if std::fs::read(&marker).is_ok_and(|bytes| bytes == b"fixture-started") {
                    break;
                }
                if child.try_wait().unwrap().is_some() || Instant::now() >= started {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("Expected native-dialog fixture did not start");
                }
                thread::sleep(Duration::from_millis(20));
            }
            // The child has a 30s lifetime; job closure must stop it promptly.
            drop(job);
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if child.try_wait().unwrap().is_some() {
                    break;
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("Job child survived closure");
                }
                thread::sleep(Duration::from_millis(20));
            }
            std::fs::remove_file(marker).unwrap();
            std::fs::remove_dir(root).unwrap();
        }
    }

    #[test]
    fn response_preserves_multiple_unicode_paths_and_cancel() {
        let paths = vec![
            PathBuf::from(r"C:\Bilder\Grüße 🌅.png"),
            PathBuf::from(r"C:\Bilder\zweites Bild.jpg"),
        ];
        assert_eq!(decode(&encode(&paths).unwrap()).unwrap(), paths);
        assert!(decode(&[]).unwrap().is_empty());
    }

    #[test]
    fn response_rejects_malformed_or_relative_paths() {
        assert!(decode(&[1]).is_err());
        assert!(decode(&[2, 0, 0, 0, 0, 0]).is_err());
        assert!(decode(&[2, 0, 0, 0, 1]).is_err());
        assert!(decode(&encode(&[PathBuf::from("relative")]).unwrap()).is_err());
    }
}
