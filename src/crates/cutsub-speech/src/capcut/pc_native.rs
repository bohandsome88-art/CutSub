//! C ABI bindings derived from CapCap pc_worker.py. Only loaded inside --worker.
#![allow(non_snake_case)]
use super::super::api::{HttpRequest, HttpResponse};
use std::{
    collections::BTreeMap,
    ffi::{CString, c_char, c_void},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
type P = *mut c_void;
type S = *const c_char;
type Exec = unsafe extern "C" fn(P, P);
type Redirect = unsafe extern "C" fn(P, P, P, S);
type Response = unsafe extern "C" fn(P, P, P);
type Read = unsafe extern "C" fn(P, P, P, P, u64);
type Failed = unsafe extern "C" fn(P, P, P, P);
type Length = unsafe extern "C" fn(P) -> i64;
type UploadRead = unsafe extern "C" fn(P, P, P);
type Rewind = unsafe extern "C" fn(P, P);
type Close = unsafe extern "C" fn(P);
macro_rules! bindings {
    ($($name:ident($($arg:ty),*) -> $result:ty;)*) => {
        struct Api {$( $name:unsafe extern "C" fn($($arg),*)->$result, )*}
        impl Api {unsafe fn load(lib:&libloading::Library)->Result<Self,String> {Ok(Self {$( $name:unsafe {*lib.get::<unsafe extern "C" fn($($arg),*)->$result>(concat!("Cronet_",stringify!($name),"\0").as_bytes()).map_err(|_|format!("CapCut DLL is incompatible: missing {}",stringify!($name)))?}, )*})}}
    }
}
bindings! {
    Executor_CreateWith(Exec)->P; Executor_Destroy(P)->();
    Runnable_Run(P)->();Runnable_Destroy(P)->();
    Engine_Create()->P;Engine_Destroy(P)->();Engine_Shutdown(P)->i32;Engine_StartWithParams(P,P)->i32;
    EngineParams_Create()->P;EngineParams_Destroy(P)->();EngineParams_storage_path_set(P,S)->();
    EngineParams_enable_check_result_set(P,bool)->();EngineParams_enable_quic_set(P,bool)->();EngineParams_enable_http2_set(P,bool)->();EngineParams_ttnet_params_set(P,P)->();
    TTNetParams_Create()->P;TTNetParams_Destroy(P)->();
    TTNetParams_app_id_set(P,S)->();TTNetParams_app_name_set(P,S)->();TTNetParams_device_id_set(P,S)->();TTNetParams_uuid_set(P,S)->();TTNetParams_device_platform_set(P,S)->();TTNetParams_device_type_set(P,S)->();TTNetParams_channel_set(P,S)->();TTNetParams_version_code_set(P,S)->();TTNetParams_update_version_code_set(P,S)->();TTNetParams_domain_httpdns_set(P,S)->();TTNetParams_tnc_host_first_set(P,S)->();TTNetParams_tnc_host_second_set(P,S)->();TTNetParams_tnc_host_third_set(P,S)->();TTNetParams_domain_boe_set(P,S)->();TTNetParams_domain_netlog_set(P,S)->();TTNetParams_is_main_process_set(P,S)->();
    UrlRequestCallback_CreateWith(Redirect,Response,Read,Response,Failed,Response)->P;UrlRequestCallback_Destroy(P)->();UrlRequestCallback_SetClientContext(P,P)->();UrlRequestCallback_GetClientContext(P)->P;
    UploadDataProvider_CreateWith(Length,UploadRead,Rewind,Close)->P;UploadDataProvider_Destroy(P)->();UploadDataProvider_SetClientContext(P,P)->();UploadDataProvider_GetClientContext(P)->P;
    UrlRequestParams_Create()->P;UrlRequestParams_Destroy(P)->();UrlRequestParams_http_method_set(P,S)->();UrlRequestParams_request_headers_add(P,P)->();UrlRequestParams_upload_data_provider_set(P,P)->();UrlRequestParams_upload_data_provider_executor_set(P,P)->();
    HttpHeader_Create()->P;HttpHeader_Destroy(P)->();HttpHeader_name_set(P,S)->();HttpHeader_value_set(P,S)->();
    UrlRequest_Create()->P;UrlRequest_Destroy(P)->();UrlRequest_InitWithParams(P,P,S,P,P,P)->i32;UrlRequest_Start(P)->i32;UrlRequest_Cancel(P)->();UrlRequest_FollowRedirect(P)->i32;UrlRequest_Read(P,P)->i32;
    Buffer_Create()->P;Buffer_Destroy(P)->();Buffer_InitWithAlloc(P,u64)->();Buffer_GetData(P)->P;Buffer_GetSize(P)->u64;
    UrlResponseInfo_http_status_code_get(P)->i32;
    UploadDataSink_OnReadSucceeded(P,u64,bool)->();UploadDataSink_OnRewindSucceeded(P)->();
}
static API: OnceLock<Api> = OnceLock::new();
enum Task {
    Run(usize),
    Barrier(mpsc::Sender<()>),
}
static TASKS: OnceLock<mpsc::Sender<Task>> = OnceLock::new();
fn api() -> &'static Api {
    API.get().expect("Cronet API initialized before callbacks")
}
unsafe extern "C" fn execute(_: P, runnable: P) {
    if let Some(tx) = TASKS.get() {
        let _ = tx.send(Task::Run(runnable as usize));
    }
}
struct State {
    data: Mutex<Data>,
    done: mpsc::Sender<()>,
}
struct Data {
    body: Vec<u8>,
    offset: usize,
    output: Vec<u8>,
    status: u16,
    error: bool,
    buffer: usize,
    pending: bool,
}
unsafe fn callback_state(cb: P) -> &'static State {
    unsafe { &*((api().UrlRequestCallback_GetClientContext)(cb) as *const State) }
}
unsafe fn upload_state(provider: P) -> &'static State {
    unsafe { &*((api().UploadDataProvider_GetClientContext)(provider) as *const State) }
}
unsafe extern "C" fn redirected(_: P, request: P, _: P, _: S) {
    unsafe {
        (api().UrlRequest_FollowRedirect)(request);
    }
}
unsafe extern "C" fn response(cb: P, request: P, info: P) {
    let state = unsafe { callback_state(cb) };
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    data.status = unsafe { (api().UrlResponseInfo_http_status_code_get)(info) } as u16;
    data.pending = unsafe { (api().UrlRequest_Read)(request, data.buffer as P) } == 0;
    if !data.pending {
        data.error = true;
        unsafe { (api().UrlRequest_Cancel)(request) };
    }
}
unsafe extern "C" fn read(cb: P, request: P, _: P, buffer: P, size: u64) {
    let state = unsafe { callback_state(cb) };
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    data.pending = false;
    if data.output.len().saturating_add(size as usize) > 128 * 1024 * 1024 {
        data.error = true;
        unsafe { (api().UrlRequest_Cancel)(request) };
        return;
    }
    if size > 0 {
        let bytes = unsafe {
            std::slice::from_raw_parts((api().Buffer_GetData)(buffer) as *const u8, size as usize)
        };
        data.output.extend_from_slice(bytes);
    }
    data.pending = unsafe { (api().UrlRequest_Read)(request, buffer) } == 0;
    if !data.pending {
        data.error = true;
        unsafe { (api().UrlRequest_Cancel)(request) };
    }
}
unsafe extern "C" fn terminal(cb: P, _: P, _: P) {
    let _ = unsafe { callback_state(cb) }.done.send(());
}
unsafe extern "C" fn failed(cb: P, _: P, _: P, _: P) {
    let state = unsafe { callback_state(cb) };
    state.data.lock().unwrap_or_else(|e| e.into_inner()).error = true;
    let _ = state.done.send(());
}
unsafe extern "C" fn length(provider: P) -> i64 {
    unsafe { upload_state(provider) }
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .body
        .len() as i64
}
unsafe extern "C" fn upload_read(provider: P, sink: P, buffer: P) {
    let state = unsafe { upload_state(provider) };
    let mut data = state.data.lock().unwrap_or_else(|e| e.into_inner());
    let size =
        (data.body.len() - data.offset).min(unsafe { (api().Buffer_GetSize)(buffer) } as usize);
    if size > 0 {
        unsafe {
            std::ptr::copy_nonoverlapping(
                data.body.as_ptr().add(data.offset),
                (api().Buffer_GetData)(buffer) as *mut u8,
                size,
            )
        };
    }
    data.offset += size;
    unsafe { (api().UploadDataSink_OnReadSucceeded)(sink, size as u64, false) };
}
unsafe extern "C" fn rewind(provider: P, sink: P) {
    unsafe { upload_state(provider) }
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .offset = 0;
    unsafe { (api().UploadDataSink_OnRewindSucceeded)(sink) };
}
unsafe extern "C" fn close(_: P) {}
fn cstring(value: &str) -> Result<CString, String> {
    CString::new(value).map_err(|_| "Invalid NUL character in CapCut request".into())
}

pub fn registry_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for hive in [
        winreg::enums::HKEY_CURRENT_USER,
        winreg::enums::HKEY_LOCAL_MACHINE,
    ] {
        for key in [
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\CapCut",
            r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\CapCut",
        ] {
            if let Ok(key) = winreg::RegKey::predef(hive).open_subkey(key) {
                if let Ok(path) = key.get_value::<String, _>("InstallLocation") {
                    roots.push(PathBuf::from(path));
                }
            }
        }
    }
    roots
}
pub struct Engine {
    engine: usize,
    executor: usize,
    lock: Mutex<()>,
    _cache: tempfile::TempDir,
}
impl Engine {
    pub fn new(path: &Path, device: &BTreeMap<String, String>) -> Result<Self, String> {
        if !std::env::args().any(|arg| arg == "--worker") {
            return Err("CapCut native library may only run in a CutSub worker".into());
        }
        if API.get().is_none() {
            // The library and its function table live until worker process exit; native callbacks
            // never outlive their code. Dependencies are resolved beside the installed DLL.
            let lib = unsafe {
                libloading::os::windows::Library::load_with_flags(path, 0x00000100 | 0x00001000)
            }
            .map_err(
                |_| "Cannot load installed CapCut DLL (check its architecture and dependencies)",
            )?;
            let lib: libloading::Library = lib.into();
            let loaded = unsafe { Api::load(&lib) }?;
            let _ = API.set(loaded);
            let _ = Box::leak(Box::new(lib));
        }
        TASKS.get_or_init(|| {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                for task in rx {
                    match task {
                        Task::Run(pointer) => unsafe {
                            (api().Runnable_Run)(pointer as P);
                            (api().Runnable_Destroy)(pointer as P);
                        },
                        Task::Barrier(tx) => {
                            let _ = tx.send(());
                        }
                    }
                }
            });
            tx
        });
        let cache = crate::capcut::temp::directory()?;
        let a = api();
        let executor = unsafe { (a.Executor_CreateWith)(execute) };
        let params = unsafe { (a.EngineParams_Create)() };
        let tt = unsafe { (a.TTNetParams_Create)() };
        let engine = unsafe { (a.Engine_Create)() };
        let d = |key: &str| device.get(key).map(String::as_str).unwrap_or("");
        let setters: [(unsafe extern "C" fn(P, S), &str); 17] = [
            (a.TTNetParams_app_id_set, d("aid")),
            (a.TTNetParams_app_name_set, d("app_name")),
            (a.TTNetParams_device_id_set, d("device_id")),
            (a.TTNetParams_uuid_set, d("device_id")),
            (a.TTNetParams_device_platform_set, "windows"),
            (a.TTNetParams_device_type_set, "pc"),
            (a.TTNetParams_channel_set, d("channel")),
            (a.TTNetParams_version_code_set, d("appvr")),
            (a.TTNetParams_update_version_code_set, d("appvr")),
            (a.TTNetParams_domain_httpdns_set, "dig.bdurl.net"),
            (a.TTNetParams_tnc_host_first_set, "tnc-sg.capcut.com"),
            (a.TTNetParams_tnc_host_second_set, "tnc-sg.capcut.com"),
            (a.TTNetParams_tnc_host_third_set, "tnc-sg.capcut.com"),
            (a.TTNetParams_domain_boe_set, "boe.bytedance.net"),
            (a.TTNetParams_domain_netlog_set, "log-sg.capcut.com"),
            (a.TTNetParams_is_main_process_set, "true"),
            (a.TTNetParams_device_type_set, "pc"),
        ];
        for (set, value) in setters {
            let text = cstring(value)?;
            unsafe { set(tt, text.as_ptr()) };
        }
        let storage = cstring(&cache.path().to_string_lossy())?;
        let result = unsafe {
            (a.EngineParams_storage_path_set)(params, storage.as_ptr());
            (a.EngineParams_enable_check_result_set)(params, false);
            (a.EngineParams_enable_quic_set)(params, false);
            (a.EngineParams_enable_http2_set)(params, true);
            (a.EngineParams_ttnet_params_set)(params, tt);
            (a.Engine_StartWithParams)(engine, params)
        };
        unsafe {
            (a.EngineParams_Destroy)(params);
            (a.TTNetParams_Destroy)(tt);
        }
        if result != 0 {
            unsafe {
                (a.Engine_Destroy)(engine);
                (a.Executor_Destroy)(executor);
            }
            return Err(format!(
                "CapCut native initialization failed (code {result})"
            ));
        }
        log::info!(
            "capcut: native worker pid={} library={}",
            std::process::id(),
            path.display()
        );
        Ok(Self {
            engine: engine as usize,
            executor: executor as usize,
            lock: Mutex::new(()),
            _cache: cache,
        })
    }
    pub fn send(
        &self,
        message: HttpRequest,
        cancel: Arc<AtomicBool>,
    ) -> Result<HttpResponse, String> {
        let _lock = self
            .lock
            .lock()
            .map_err(|_| "CapCut native state poisoned")?;
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let a = api();
        let (tx, rx) = mpsc::channel();
        let buffer = unsafe { (a.Buffer_Create)() };
        unsafe { (a.Buffer_InitWithAlloc)(buffer, 65536) };
        let state = Box::new(State {
            data: Mutex::new(Data {
                body: message.body,
                offset: 0,
                output: Vec::new(),
                status: 0,
                error: false,
                buffer: buffer as usize,
                pending: false,
            }),
            done: tx,
        });
        let context = (&*state as *const State) as P;
        let callback = unsafe {
            (a.UrlRequestCallback_CreateWith)(
                redirected, response, read, terminal, failed, terminal,
            )
        };
        unsafe { (a.UrlRequestCallback_SetClientContext)(callback, context) };
        let params = unsafe { (a.UrlRequestParams_Create)() };
        let request = unsafe { (a.UrlRequest_Create)() };
        let method = cstring(&message.method)?;
        let url = cstring(&message.url)?;
        unsafe { (a.UrlRequestParams_http_method_set)(params, method.as_ptr()) };
        for (name, value) in message.headers {
            let name = cstring(&name)?;
            let value = cstring(&value)?;
            let header = unsafe { (a.HttpHeader_Create)() };
            unsafe {
                (a.HttpHeader_name_set)(header, name.as_ptr());
                (a.HttpHeader_value_set)(header, value.as_ptr());
                (a.UrlRequestParams_request_headers_add)(params, header);
                (a.HttpHeader_Destroy)(header);
            }
        }
        let has_body = !state
            .data
            .lock()
            .map_err(|_| "CapCut state poisoned")?
            .body
            .is_empty();
        let upload = if has_body {
            let provider =
                unsafe { (a.UploadDataProvider_CreateWith)(length, upload_read, rewind, close) };
            unsafe {
                (a.UploadDataProvider_SetClientContext)(provider, context);
                (a.UrlRequestParams_upload_data_provider_set)(params, provider);
                (a.UrlRequestParams_upload_data_provider_executor_set)(params, self.executor as P);
            }
            Some(provider)
        } else {
            None
        };
        let init = unsafe {
            (a.UrlRequest_InitWithParams)(
                request,
                self.engine as P,
                url.as_ptr(),
                params,
                callback,
                self.executor as P,
            )
        };
        let result = if init == 0 {
            unsafe { (a.UrlRequest_Start)(request) }
        } else {
            init
        };
        let mut timed_out = false;
        let mut cancelled = false;
        if result == 0 {
            let started = Instant::now();
            loop {
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(()) => break,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return Err("CapCut native callback stopped".into());
                    }
                    Err(_) => {}
                }
                cancelled = cancel.load(Ordering::Relaxed);
                timed_out = started.elapsed().as_secs_f64() >= message.timeout;
                if cancelled || timed_out {
                    unsafe { (a.UrlRequest_Cancel)(request) };
                    if rx.recv_timeout(Duration::from_secs(5)).is_err() {
                        std::process::exit(70);
                    }
                    break;
                }
            }
        }
        // A barrier on the callback executor proves the terminal native callback returned
        // before its state, buffer or function pointers can be released.
        let (tx, barrier) = mpsc::channel();
        TASKS
            .get()
            .ok_or("CapCut executor missing")?
            .send(Task::Barrier(tx))
            .map_err(|_| "CapCut executor stopped")?;
        if barrier.recv_timeout(Duration::from_secs(5)).is_err() {
            std::process::exit(70);
        }
        let data = state
            .data
            .lock()
            .map_err(|_| "CapCut native state poisoned")?;
        let response = if cancelled {
            Err("cancelled".into())
        } else if timed_out {
            Err("CapCut native request timed out".into())
        } else if result != 0 || data.error {
            Err("CapCut native network request failed".into())
        } else {
            Ok(HttpResponse {
                status: data.status,
                body: data.output.clone(),
            })
        };
        unsafe {
            (a.UrlRequest_Destroy)(request);
            (a.UrlRequestParams_Destroy)(params);
            if let Some(upload) = upload {
                (a.UploadDataProvider_Destroy)(upload);
            }
            (a.UrlRequestCallback_Destroy)(callback);
            if !data.pending {
                (a.Buffer_Destroy)(buffer);
            }
        }
        response
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        unsafe {
            (api().Engine_Shutdown)(self.engine as P);
            (api().Engine_Destroy)(self.engine as P);
            (api().Executor_Destroy)(self.executor as P);
        }
    }
}
