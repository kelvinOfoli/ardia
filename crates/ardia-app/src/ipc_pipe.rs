use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::Value;
use windows_sys::Win32::Foundation::{
    ERROR_PIPE_CONNECTED, GetLastError, HLOCAL, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};

use super::ControlError;
pub use super::wire::{
    ANSWER_TIMEOUT, APPLY_TIMEOUT, MAX_LINE, answer_line, answer_line_from, answer_wire_line,
};
use super::wire::{REQUESTS, read_line, reply};
use crate::coordinator::AppCoordinator;

pub const MAX_CONNECTIONS: usize = 8;
const PIPE_BUFFER: u32 = 64 * 1024;
const RETRY_PAUSE: Duration = Duration::from_millis(50);

type Open = Arc<parking_lot::Mutex<HashMap<u64, File>>>;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub mod identity {
    use std::os::windows::io::AsRawHandle;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{
        GetLengthSid, GetTokenInformation, IsValidSid, PSID, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };
    use windows_sys::Win32::System::Pipes::{
        GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };

    struct Owned(HANDLE);

    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    fn token_user(process: HANDLE) -> Option<Vec<u8>> {
        let mut token: HANDLE = null_mut();
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
            return None;
        }
        let token = Owned(token);
        let mut needed = 0u32;
        unsafe { GetTokenInformation(token.0, TokenUser, null_mut(), 0, &mut needed) };
        if needed == 0 || needed > 64 * 1024 {
            return None;
        }
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
        if unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        } == 0
        {
            return None;
        }
        let user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
        let sid: PSID = user.User.Sid;
        if sid.is_null() || unsafe { IsValidSid(sid) } == 0 {
            return None;
        }
        let length = unsafe { GetLengthSid(sid) } as usize;
        Some(unsafe { std::slice::from_raw_parts(sid as *const u8, length) }.to_vec())
    }

    pub fn current_user() -> Option<Vec<u8>> {
        token_user(unsafe { GetCurrentProcess() })
    }

    pub fn process_user(pid: u32) -> Option<Vec<u8>> {
        if pid == 0 {
            return None;
        }
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return None;
        }
        let process = Owned(process);
        token_user(process.0)
    }

    pub fn sid_string(sid: &[u8]) -> Option<String> {
        if sid.is_empty() || unsafe { IsValidSid(sid.as_ptr() as PSID) } == 0 {
            return None;
        }
        let mut text: *mut u16 = null_mut();
        if unsafe { ConvertSidToStringSidW(sid.as_ptr() as PSID, &mut text) } == 0 || text.is_null()
        {
            return None;
        }
        let mut length = 0usize;
        while unsafe { *text.add(length) } != 0 {
            length += 1;
        }
        let out = String::from_utf16(unsafe { std::slice::from_raw_parts(text, length) }).ok();
        unsafe { LocalFree(text as HLOCAL) };
        out
    }

    pub fn process_image(pid: u32) -> Option<std::path::PathBuf> {
        if pid == 0 {
            return None;
        }
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return None;
        }
        let process = Owned(process);
        let mut buffer = vec![0u16; 32 * 1024];
        let mut length = buffer.len() as u32;
        let named = unsafe {
            QueryFullProcessImageNameW(
                process.0,
                PROCESS_NAME_WIN32,
                buffer.as_mut_ptr(),
                &mut length,
            )
        };
        if named == 0 || length == 0 || length as usize > buffer.len() {
            return None;
        }
        String::from_utf16(&buffer[..length as usize])
            .ok()
            .map(std::path::PathBuf::from)
    }

    fn file_id(file: &std::fs::File) -> Option<(u64, [u8; 16])> {
        let mut info = FILE_ID_INFO::default();
        let read = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                (&mut info as *mut FILE_ID_INFO).cast(),
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            )
        };
        (read != 0).then_some((info.VolumeSerialNumber, info.FileId.Identifier))
    }

    pub fn same_image(left: &std::path::Path, right: &std::path::Path) -> bool {
        let (Ok(left), Ok(right)) = (std::fs::File::open(left), std::fs::File::open(right)) else {
            return false;
        };
        matches!((file_id(&left), file_id(&right)), (Some(a), Some(b)) if a == b)
    }

    pub fn client_is_ardia(pipe: &impl AsRawHandle) -> bool {
        let mut pid = 0u32;
        if (unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid) }) == 0 {
            return false;
        }
        match (process_image(pid), std::env::current_exe()) {
            (Some(client), Ok(own)) => same_image(&client, &own),
            _ => false,
        }
    }

    pub fn client_is(pipe: &impl AsRawHandle, user: &[u8]) -> bool {
        let mut pid = 0u32;
        (unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid) }) != 0
            && process_user(pid).is_some_and(|peer| peer == user)
    }

    pub fn server_is(pipe: &impl AsRawHandle, user: &[u8]) -> bool {
        let mut pid = 0u32;
        (unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) }) != 0
            && process_user(pid).is_some_and(|peer| peer == user)
    }
}

pub fn pipe_name(socket: &Path, user_sid: &str) -> Option<String> {
    let sid_ok = user_sid.len() <= 184
        && user_sid.starts_with("S-")
        && user_sid
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'-' || b == b'S');
    if !sid_ok {
        return None;
    }
    let key = crate::adopt::data_dir_key(socket.parent().unwrap_or(socket));
    Some(format!(r"\\.\pipe\ardia-control-{user_sid}-{key}"))
}

pub fn own_pipe_name(socket: &Path) -> Option<String> {
    let user = identity::current_user()?;
    pipe_name(socket, &identity::sid_string(&user)?)
}

pub fn owner_only_sddl(user_sid: &str) -> String {
    format!("D:P(A;;GA;;;{user_sid})")
}

struct Descriptor(PSECURITY_DESCRIPTOR);

unsafe impl Send for Descriptor {}

impl Drop for Descriptor {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { LocalFree(self.0 as HLOCAL) };
        }
    }
}

fn owner_only(user_sid: &str) -> io::Result<Descriptor> {
    let sddl = wide(&owner_only_sddl(user_sid));
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let made = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if made == 0 || descriptor.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(Descriptor(descriptor))
}

fn create_instance(name: &str, first: bool, descriptor: &Descriptor) -> io::Result<OwnedHandle> {
    let name = wide(name);
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    let open_mode = PIPE_ACCESS_DUPLEX
        | if first {
            FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            0
        };
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            PIPE_BUFFER,
            PIPE_BUFFER,
            0,
            &attributes,
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn wait_for_client(pipe: &OwnedHandle) -> bool {
    let connected = unsafe { ConnectNamedPipe(pipe.as_raw_handle(), std::ptr::null_mut()) };
    connected != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED
}

pub(crate) fn hang_up(pipe: &File) {
    unsafe { DisconnectNamedPipe(pipe.as_raw_handle()) };
}

pub struct ControlServer {
    path: PathBuf,
    name: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    open: Open,
}

impl std::fmt::Debug for ControlServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ControlServer")
            .field("path", &self.path)
            .field("pipe", &self.name)
            .finish()
    }
}

impl ControlServer {
    pub fn start(path: PathBuf, coordinator: &Arc<AppCoordinator>) -> io::Result<Self> {
        let user = identity::current_user()
            .ok_or_else(|| io::Error::other("this Windows user's identity can't be read"))?;
        let sid = identity::sid_string(&user)
            .ok_or_else(|| io::Error::other("this Windows user's identity can't be read"))?;
        let name = pipe_name(&path, &sid)
            .ok_or_else(|| io::Error::other("this Windows user's identity isn't usable"))?;
        let descriptor = owner_only(&sid)?;
        let first = create_instance(&name, true, &descriptor).map_err(|problem| {
            io::Error::new(
                problem.kind(),
                format!("another process already holds Ardia's control pipe ({problem})"),
            )
        })?;
        crate::control_events::record_launch(&coordinator.store().snapshot());
        let stop = Arc::new(AtomicBool::new(false));
        let weak = Arc::downgrade(coordinator);
        let open: Open = Arc::default();
        let thread = std::thread::Builder::new()
            .name("ardia-control".into())
            .spawn({
                let stop = stop.clone();
                let open = open.clone();
                let name = name.clone();
                let scope = crate::control_scope::ControlScope::current();
                move || scope.run(|| accept_loop(first, &name, descriptor, &user, weak, stop, open))
            })?;
        log::info!("control pipe at {name}");
        Ok(Self {
            path,
            name,
            stop,
            thread: Some(thread),
            open,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn pipe(&self) -> &str {
        &self.name
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        crate::control_events::stop_all();
        crate::control_decide::stop_responders();
        crate::control_tabs::release_all_holds();
        let served: Vec<u64> = self.open.lock().keys().copied().collect();
        crate::control_ops::devtools::close_served(&served);
        for (_, pipe) in self.open.lock().drain() {
            hang_up(&pipe);
        }
        let _ = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.name);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn accept_loop(
    first: OwnedHandle,
    name: &str,
    descriptor: Descriptor,
    user: &[u8],
    coordinator: Weak<AppCoordinator>,
    stop: Arc<AtomicBool>,
    streams: Open,
) {
    let open = Arc::new(AtomicUsize::new(0));
    let mut pending = Some(first);
    while !stop.load(Ordering::Acquire) {
        let pipe = match pending.take() {
            Some(pipe) => pipe,
            None => match create_instance(name, false, &descriptor) {
                Ok(pipe) => pipe,
                Err(problem) => {
                    log::warn!("the control pipe can't take another client: {problem}");
                    std::thread::sleep(RETRY_PAUSE);
                    continue;
                }
            },
        };
        if stop.load(Ordering::Acquire) {
            break;
        }
        if !wait_for_client(&pipe) || stop.load(Ordering::Acquire) {
            continue;
        }
        if !identity::client_is(&pipe, user) {
            ardia_telemetry::counts::count("cli_socket_other_users_refused");
            continue;
        }
        admit(File::from(pipe), &open, &coordinator, &stop, &streams);
    }
}

fn admit(
    pipe: File,
    open: &Arc<AtomicUsize>,
    coordinator: &Weak<AppCoordinator>,
    stop: &Arc<AtomicBool>,
    streams: &Open,
) {
    if open.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
        open.fetch_sub(1, Ordering::AcqRel);
        let mut pipe = pipe;
        let _ = writeln!(
            pipe,
            "{}",
            crate::control_doorbell::refusal_line(crate::control_doorbell::Outcome::Full)
        );
        hang_up(&pipe);
        return;
    }
    let coordinator = coordinator.clone();
    let stop = stop.clone();
    let counted = open.clone();
    let streams = streams.clone();
    let scope = crate::control_scope::ControlScope::current();
    let spawned = std::thread::Builder::new()
        .name("ardia-control-client".into())
        .spawn(move || {
            let _scope = scope.enter();
            serve(pipe, &coordinator, &stop, &streams);
            counted.fetch_sub(1, Ordering::AcqRel);
        });
    if spawned.is_err() {
        open.fetch_sub(1, Ordering::AcqRel);
    }
}

fn serve(pipe: File, coordinator: &Weak<AppCoordinator>, stop: &AtomicBool, streams: &Open) {
    static CONNECTIONS: AtomicU64 = AtomicU64::new(1);
    let connection = CONNECTIONS.fetch_add(1, Ordering::Relaxed);
    let Ok(closer) = pipe.try_clone() else {
        return;
    };
    if let Ok(copy) = pipe.try_clone() {
        streams.lock().insert(connection, copy);
    }
    let ardia = identity::client_is_ardia(&pipe);
    let admitted = match (
        stop.load(Ordering::Acquire),
        coordinator.upgrade(),
        pipe.try_clone(),
    ) {
        (false, Some(coordinator), Ok(copy)) => coordinator
            .admit_same_user_peer(connection, ardia, copy)
            .map_err(Some),
        _ => Err(None),
    };
    if let Err(outcome) = admitted {
        if let Some(outcome) = outcome {
            let mut writer = &closer;
            let _ = writeln!(writer, "{}", crate::control_doorbell::refusal_line(outcome));
        }
        streams.lock().remove(&connection);
        hang_up(&closer);
        return;
    }
    serve_connection(connection, pipe, coordinator, stop);
    crate::control_events::closed(connection);
    hang_up(&closer);
    streams.lock().remove(&connection);
    super::wire::connection_ended(connection, coordinator);
}

fn serve_connection(
    connection: u64,
    pipe: File,
    coordinator: &Weak<AppCoordinator>,
    stop: &AtomicBool,
) {
    let Ok(writer) = pipe.try_clone() else {
        return;
    };
    let Ok(closer) = pipe.try_clone() else {
        return;
    };
    let writer: crate::control_events::Writer = Arc::new(parking_lot::Mutex::new(Box::new(writer)));
    let permit: crate::control_events::Permit = {
        let coordinator = coordinator.clone();
        Arc::new(move || {
            let live = coordinator
                .upgrade()
                .is_some_and(|c| c.control_connection_live(connection));
            if !live {
                hang_up(&closer);
            }
            live
        })
    };
    crate::control_events::connected_with(connection, writer.clone(), permit.clone());
    let mut reader = BufReader::new(pipe);
    let mut line = Vec::new();
    loop {
        if stop.load(Ordering::Acquire) {
            return;
        }
        match read_line(&mut reader, &mut line) {
            Ok(true) => {}
            Ok(false) => return,
            Err(problem) => {
                if problem.kind() == io::ErrorKind::InvalidData {
                    let answer = reply(
                        Value::Null,
                        Err(ControlError::new("bad_request", problem.to_string())),
                    );
                    let _ = crate::control_events::write_permitted(
                        &writer,
                        &*permit,
                        &answer.to_string(),
                    );
                }
                return;
            }
        }
        let request = std::mem::take(&mut line);
        let trimmed = request.trim_ascii();
        if trimmed.is_empty() {
            continue;
        }
        let _counting = crate::counted::carried().enter();
        let request = REQUESTS.fetch_add(1, Ordering::Relaxed);
        let answer = answer_wire_line(connection, request, trimmed, coordinator);
        let live = coordinator
            .upgrade()
            .is_some_and(|c| c.control_connection_live(connection));
        if !live || !crate::control_events::write_permitted(&writer, &*permit, &answer) {
            return;
        }
        crate::control_events::after_reply(connection, request);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pipe_is_named_for_this_user_and_data_folder_and_refuses_odd_identities() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join(crate::control_protocol::SOCKET_NAME);
        let name = pipe_name(&socket, "S-1-5-21-1-2-3-1001").unwrap();
        assert!(name.starts_with(r"\\.\pipe\ardia-control-S-1-5-21-1-2-3-1001-"));
        assert_eq!(name, pipe_name(&socket, "S-1-5-21-1-2-3-1001").unwrap());
        let other = tempfile::tempdir().unwrap();
        assert_ne!(
            name,
            pipe_name(
                &other.path().join(crate::control_protocol::SOCKET_NAME),
                "S-1-5-21-1-2-3-1001"
            )
            .unwrap()
        );
        assert_ne!(name, pipe_name(&socket, "S-1-5-21-1-2-3-1002").unwrap());
        for odd in ["", "x", r"S-1\..\evil", "S-1-5 21", &"S-1".repeat(100)] {
            assert_eq!(pipe_name(&socket, odd), None, "{odd:?}");
        }
        assert_eq!(owner_only_sddl("S-1-5-21-9"), "D:P(A;;GA;;;S-1-5-21-9)");
    }

    #[test]
    fn this_process_knows_its_own_user() {
        let user = identity::current_user().expect("a token user");
        let sid = identity::sid_string(&user).expect("a string SID");
        assert!(sid.starts_with("S-1-"));
        assert_eq!(identity::process_user(std::process::id()), Some(user));
        assert_eq!(identity::process_user(0), None);
        let own = std::env::current_exe().unwrap();
        let image = identity::process_image(std::process::id()).expect("this process's image");
        assert!(identity::same_image(&image, &own));
        assert!(!identity::same_image(
            &image,
            std::path::Path::new(r"C:\Windows\notepad.exe")
        ));
        assert_eq!(identity::process_image(0), None);
        assert_eq!(identity::sid_string(&[]), None);
        assert_eq!(identity::sid_string(&[9, 9, 9]), None);
    }

    #[test]
    fn image_identity_follows_the_file_across_names() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.exe");
        let alias = dir.path().join("alias.exe");
        let copy = dir.path().join("copy.exe");
        std::fs::write(&first, b"image").unwrap();
        std::fs::hard_link(&first, &alias).unwrap();
        std::fs::copy(&first, &copy).unwrap();
        assert!(identity::same_image(&first, &alias));
        assert!(!identity::same_image(&first, &copy));
    }

    #[test]
    fn a_second_launch_hands_its_links_to_the_running_pipe() {
        use std::io::BufRead;

        let user = identity::current_user().unwrap();
        let sid = identity::sid_string(&user).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join(crate::control_protocol::SOCKET_NAME);
        let name = own_pipe_name(&socket).unwrap();
        let descriptor = owner_only(&sid).unwrap();
        let first = create_instance(&name, true, &descriptor).unwrap();
        let server = std::thread::spawn(move || {
            assert!(wait_for_client(&first));
            let pipe = File::from(first);
            let mut reader = BufReader::new(pipe.try_clone().unwrap());
            let mut writer = pipe;
            let mut asked = Vec::new();
            for _ in 0..2 {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let request: Value = serde_json::from_str(&line).unwrap();
                asked.push(request["params"]["url"].as_str().unwrap().to_owned());
                writeln!(
                    writer,
                    "{}",
                    serde_json::json!({ "id": request["id"], "result": {} })
                )
                .unwrap();
            }
            asked
        });
        let urls = vec![
            "https://a.example/".to_owned(),
            "https://b.example/".to_owned(),
        ];
        let opened = crate::instance::forward(&socket, &urls, Duration::from_secs(5)).unwrap();
        assert_eq!(opened, 2);
        assert_eq!(server.join().unwrap(), urls);
        let elsewhere = tempfile::tempdir().unwrap();
        assert!(
            crate::instance::forward(
                &elsewhere.path().join(crate::control_protocol::SOCKET_NAME),
                &urls,
                Duration::from_millis(300)
            )
            .is_err()
        );
    }

    #[test]
    fn a_pipe_name_can_be_taken_only_once_and_only_by_this_user() {
        let user = identity::current_user().unwrap();
        let sid = identity::sid_string(&user).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let name = pipe_name(&dir.path().join("ArdiaControl.sock"), &sid).unwrap();
        let descriptor = owner_only(&sid).unwrap();
        let first = create_instance(&name, true, &descriptor).unwrap();
        assert!(create_instance(&name, true, &descriptor).is_err());
        let second = create_instance(&name, false, &descriptor).unwrap();
        let client = std::thread::spawn({
            move || {
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&name)
                    .unwrap()
            }
        });
        assert!(wait_for_client(&first));
        let client = client.join().unwrap();
        assert!(identity::client_is(&first, &user));
        assert!(identity::server_is(&client, &user));
        assert!(!identity::client_is(&first, &[1, 2, 3]));
        assert!(identity::client_is_ardia(&first));
        drop(second);
    }
}
