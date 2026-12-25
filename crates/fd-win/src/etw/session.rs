//! Starts and stops one Windows event trace and delivers its events, in time order, on one thread.
//!
//! This is the same mechanism Intel's PresentMon and Microsoft's own performance tools use. It
//! never touches the game: Windows itself reports what happened.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::thread::JoinHandle;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Diagnostics::Etw::*;
use windows_sys::core::GUID;

use super::schema::Ev;
use crate::util::{Urgent, set_privilege, wide, win_error};

pub trait Sink: Send + 'static {
    fn event(&mut self, ev: &Ev);
    /// Called after each block of events, a few times per second.
    fn tick(&mut self) {}
}

#[derive(Clone)]
pub struct Provider {
    pub guid: GUID,
    pub level: u8,
    pub any: u64,
    pub all: u64,
    /// Only these event numbers. Empty means everything the keywords let through.
    pub ids: Vec<u16>,
    /// Ask the provider to describe what already exists (graphics contexts and so on).
    pub rundown: u64,
}

#[derive(Clone)]
pub struct Config {
    pub name: String,
    pub guid: GUID,
    pub kernel_flags: u32,
    pub providers: Vec<Provider>,
    pub buffer_kb: u32,
    pub min_buffers: u32,
    pub max_buffers: u32,
}

/// Room for the fixed structure plus the session name Windows writes behind it.
#[repr(C)]
struct Props {
    p: EVENT_TRACE_PROPERTIES,
    name: [u16; 260],
}

impl Props {
    fn new(guid: GUID) -> Box<Props> {
        // SAFETY: plain data, all zero is valid.
        let mut b: Box<Props> = Box::new(unsafe { std::mem::zeroed() });
        b.p.Wnode.BufferSize = size_of::<Props>() as u32;
        b.p.Wnode.Guid = guid;
        b.p.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        b.p.Wnode.ClientContext = 1; // performance counter time stamps
        b.p.LoggerNameOffset = std::mem::offset_of!(Props, name) as u32;
        b
    }
}

struct Shared<S> {
    sink: S,
    panicked: Option<String>,
    events: Arc<AtomicU64>,
    stop_at: Arc<AtomicU32>,
}

pub struct Trace<S: Sink> {
    handle: CONTROLTRACE_HANDLE,
    guid: GUID,
    name: String,
    join: Option<JoinHandle<Result<S, String>>>,
    events: Arc<AtomicU64>,
    stop_flag: Arc<AtomicU32>,
}

impl<S: Sink> Trace<S> {
    pub fn start(cfg: &Config, sink: S) -> Result<Trace<S>, String> {
        let _hurry = Urgent::now();
        stop_by_name(&cfg.name, cfg.guid);
        if cfg.kernel_flags & EVENT_TRACE_FLAG_PROFILE != 0 {
            set_privilege("SeSystemProfilePrivilege", true);
        }
        let name = wide(&cfg.name);
        let mut props = Props::new(cfg.guid);
        props.p.BufferSize = cfg.buffer_kb;
        props.p.MinimumBuffers = cfg.min_buffers;
        props.p.MaximumBuffers = cfg.max_buffers;
        props.p.FlushTimer = 1;
        props.p.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        if cfg.kernel_flags != 0 {
            props.p.LogFileMode |= EVENT_TRACE_SYSTEM_LOGGER_MODE;
            props.p.EnableFlags = cfg.kernel_flags;
        }
        let mut handle = CONTROLTRACE_HANDLE::default();
        // SAFETY: the properties block carries its own size and has room for the name.
        let st = unsafe { StartTraceW(&mut handle, name.as_ptr(), &mut props.p) };
        if st != ERROR_SUCCESS {
            return Err(match st {
                ERROR_ACCESS_DENIED => "Windows only allows this measurement with administrator rights.".into(),
                ERROR_NO_SYSTEM_RESOURCES => "Too many other measuring tools are running. Close some of them (or restart the PC) and try again.".into(),
                _ => format!("Windows could not start the measurement: {}", win_error(st)),
            });
        }
        let events = Arc::new(AtomicU64::new(0));
        let stop_flag = Arc::new(AtomicU32::new(0));
        let mut trace = Trace { handle, guid: cfg.guid, name: cfg.name.clone(), join: None, events: events.clone(), stop_flag: stop_flag.clone() };

        for p in &cfg.providers {
            let st = enable(handle, cfg.guid, p);
            // A missing provider only costs detail; the frame times need the first ones.
            if st != ERROR_SUCCESS && st != ERROR_NOT_SUPPORTED && st != ERROR_FILE_NOT_FOUND {
                eprintln!("provider {:08x} not enabled: {}", p.guid.data1, win_error(st));
            }
        }

        let (tx, rx) = std::sync::mpsc::channel();
        let join = std::thread::Builder::new()
            .name("trace".into())
            .spawn(move || {
                let _hurry = Urgent::now();
                consume(name, sink, events, stop_flag, tx)
            })
            .map_err(|e| e.to_string())?;
        trace.join = Some(join);
        match rx.recv() {
            Ok(Ok(())) => Ok(trace),
            Ok(Err(e)) => Err(e),
            Err(_) => Err("the measurement ended unexpectedly".into()),
        }
    }

    /// Events Windows had to drop because the PC was too busy.
    pub fn lost(&self) -> u64 {
        let mut props = Props::new(self.guid);
        // SAFETY: see `Props::new`.
        let st = unsafe { ControlTraceW(self.handle, std::ptr::null(), &mut props.p, EVENT_TRACE_CONTROL_QUERY) };
        if st != ERROR_SUCCESS {
            return 0;
        }
        props.p.EventsLost as u64 + props.p.RealTimeBuffersLost as u64 * 1000
    }

    pub fn events(&self) -> u64 {
        self.events.load(Ordering::Relaxed)
    }

    /// Asks Windows to hand over what it has collected so far.
    pub fn flush(&self) {
        let mut props = Props::new(self.guid);
        // SAFETY: see `Props::new`.
        unsafe { ControlTraceW(self.handle, std::ptr::null(), &mut props.p, EVENT_TRACE_CONTROL_FLUSH) };
    }

    pub fn is_running(&self) -> bool {
        self.join.as_ref().is_some_and(|j| !j.is_finished())
    }

    /// Ends the trace and gives the sink back.
    pub fn stop(mut self) -> Result<S, String> {
        let _hurry = Urgent::now();
        self.stop_session();
        match self.join.take() {
            Some(j) => j.join().map_err(|_| "the measuring thread crashed".to_string())?,
            None => Err("not running".into()),
        }
    }

    fn stop_session(&mut self) {
        let mut props = Props::new(self.guid);
        // SAFETY: see `Props::new`.
        unsafe { ControlTraceW(self.handle, std::ptr::null(), &mut props.p, EVENT_TRACE_CONTROL_STOP) };
        self.stop_flag.store(1, Ordering::Relaxed);
    }
}

impl<S: Sink> Drop for Trace<S> {
    fn drop(&mut self) {
        if let Some(j) = self.join.take() {
            self.stop_session();
            let _ = j.join();
        } else {
            // Started but never consumed, or already stopped (then this does nothing).
            stop_by_name(&self.name, self.guid);
        }
    }
}

/// Ends a session with this name, for example one left behind by a crash.
pub fn stop_by_name(name: &str, guid: GUID) -> bool {
    let mut props = Props::new(guid);
    let n = wide(name);
    // SAFETY: see `Props::new`.
    unsafe { ControlTraceW(CONTROLTRACE_HANDLE { Value: 0 }, n.as_ptr(), &mut props.p, EVENT_TRACE_CONTROL_STOP) == ERROR_SUCCESS }
}

fn enable(handle: CONTROLTRACE_HANDLE, source: GUID, p: &Provider) -> u32 {
    // EVENT_FILTER_EVENT_ID: { FilterIn: u8, Reserved: u8, Count: u16, Events: [u16; Count] }
    let mut filter: Vec<u16> = Vec::with_capacity(p.ids.len() + 2);
    filter.push(1);
    filter.push(p.ids.len() as u16);
    filter.extend_from_slice(&p.ids);
    let mut desc = EVENT_FILTER_DESCRIPTOR {
        Ptr: filter.as_ptr() as u64,
        Size: (filter.len() * 2) as u32,
        Type: EVENT_FILTER_TYPE_EVENT_ID,
    };
    let mut params = ENABLE_TRACE_PARAMETERS { Version: 2, EnableProperty: EVENT_ENABLE_PROPERTY_IGNORE_KEYWORD_0, SourceId: source, ..Default::default() };
    if !p.ids.is_empty() {
        params.EnableFilterDesc = &mut desc;
        params.FilterDescCount = 1;
    }
    // SAFETY: the filter and parameters outlive the calls.
    unsafe {
        let st = EnableTraceEx2(handle, &p.guid, EVENT_CONTROL_CODE_ENABLE_PROVIDER, p.level, p.any, p.all, 0, &params);
        if st == ERROR_SUCCESS && p.rundown != 0 {
            EnableTraceEx2(handle, &p.guid, EVENT_CONTROL_CODE_CAPTURE_STATE, 0, p.rundown, 0, 0, std::ptr::null());
        }
        st
    }
}

fn consume<S: Sink>(
    mut name: Vec<u16>,
    sink: S,
    events: Arc<AtomicU64>,
    stop_at: Arc<AtomicU32>,
    ready: std::sync::mpsc::Sender<Result<(), String>>,
) -> Result<S, String> {
    let mut shared = Box::new(Shared { sink, panicked: None, events, stop_at });
    // SAFETY: zeroed is a valid start for this plain structure; the pointers set below outlive
    // ProcessTrace, which only returns when the session has ended.
    let handle = unsafe {
        let mut log: EVENT_TRACE_LOGFILEW = std::mem::zeroed();
        log.LoggerName = name.as_mut_ptr();
        log.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD | PROCESS_TRACE_MODE_RAW_TIMESTAMP;
        log.Anonymous2.EventRecordCallback = Some(on_event::<S>);
        log.BufferCallback = Some(on_buffer::<S>);
        log.Context = &mut *shared as *mut Shared<S> as *mut _;
        OpenTraceW(&mut log)
    };
    if handle.Value == u64::MAX {
        let e = format!("Windows could not open the measurement: {}", crate::util::last_error());
        let _ = ready.send(Err(e.clone()));
        return Err(e);
    }
    let _ = ready.send(Ok(()));
    // SAFETY: a valid handle; blocks until the session stops.
    unsafe {
        ProcessTrace(&handle, 1, std::ptr::null(), std::ptr::null());
        CloseTrace(handle);
    }
    match shared.panicked {
        Some(p) => Err(format!("the measurement stopped because of an internal error: {p}")),
        None => Ok(shared.sink),
    }
}

unsafe extern "system" fn on_event<S: Sink>(rec: *mut EVENT_RECORD) {
    // SAFETY: Windows passes a valid record, and the context we registered.
    unsafe {
        let shared = &mut *((*rec).UserContext as *mut Shared<S>);
        if shared.panicked.is_some() {
            return;
        }
        shared.events.fetch_add(1, Ordering::Relaxed);
        let ev = Ev::new(&*rec);
        let sink = &mut shared.sink;
        if let Err(p) = std::panic::catch_unwind(AssertUnwindSafe(|| sink.event(&ev))) {
            shared.panicked = Some(panic_text(p));
        }
    }
}

unsafe extern "system" fn on_buffer<S: Sink>(log: *mut EVENT_TRACE_LOGFILEW) -> u32 {
    // SAFETY: as above.
    unsafe {
        let shared = &mut *((*log).Context as *mut Shared<S>);
        if shared.panicked.is_some() {
            return 0;
        }
        let sink = &mut shared.sink;
        if let Err(p) = std::panic::catch_unwind(AssertUnwindSafe(|| sink.tick())) {
            shared.panicked = Some(panic_text(p));
            return 0;
        }
        let _ = shared.stop_at.load(Ordering::Relaxed);
        1
    }
}

fn panic_text(p: Box<dyn std::any::Any + Send>) -> String {
    p.downcast_ref::<String>()
        .cloned()
        .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "unknown".into())
}
