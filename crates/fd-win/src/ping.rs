//! Measures the way to the router and to the internet, to tell network lag from slow frames.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::NetworkManagement::IpHelper::*;

/// A well-known public address that answers quickly everywhere.
const INTERNET: [u8; 4] = [1, 1, 1, 1];

/// Results in microseconds. -1 = no answer, -2 = not measured.
#[derive(Clone)]
pub struct Pinger {
    router: Arc<AtomicI32>,
    net: Arc<AtomicI32>,
    stop: Arc<AtomicBool>,
}

impl Pinger {
    pub fn start() -> Pinger {
        let p = Pinger { router: Arc::new(AtomicI32::new(-2)), net: Arc::new(AtomicI32::new(-2)), stop: Arc::new(AtomicBool::new(false)) };
        let net = u32::from_ne_bytes(INTERNET);
        if let Some(gw) = gateway(net) {
            spawn("ping-router", gw, p.router.clone(), p.stop.clone());
        }
        spawn("ping-net", net, p.net.clone(), p.stop.clone());
        p
    }

    /// (router, internet) in milliseconds; negative = no answer or unknown.
    pub fn latest(&self) -> (f32, f32) {
        let f = |a: &AtomicI32| match a.load(Ordering::Relaxed) {
            v if v < 0 => v as f32,
            v => v as f32 / 1000.0,
        };
        (f(&self.router), f(&self.net))
    }
}

impl Drop for Pinger {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn gateway(dest: u32) -> Option<u32> {
    let mut r = MIB_IPFORWARDROW::default();
    // SAFETY: fills one row.
    let ok = unsafe { GetBestRoute(dest, 0, &mut r) } == 0;
    (ok && r.dwForwardNextHop != 0).then_some(r.dwForwardNextHop)
}

fn spawn(name: &str, addr: u32, out: Arc<AtomicI32>, stop: Arc<AtomicBool>) {
    let _ = std::thread::Builder::new().name(name.into()).spawn(move || {
        // SAFETY: plain ICMP helper calls with buffers of the documented size.
        unsafe {
            let h = IcmpCreateFile();
            if h == INVALID_HANDLE_VALUE {
                return;
            }
            let data = [0u8; 16];
            let mut reply = vec![0u64; (size_of::<ICMP_ECHO_REPLY>() + data.len() + 64) / 8 + 1];
            while !stop.load(Ordering::Relaxed) {
                let t = Instant::now();
                let n = IcmpSendEcho(
                    h,
                    addr,
                    data.as_ptr() as *const _,
                    data.len() as u16,
                    std::ptr::null(),
                    reply.as_mut_ptr() as *mut _,
                    (reply.len() * 8) as u32,
                    1000,
                );
                let took = t.elapsed();
                let ok = n > 0 && (*(reply.as_ptr() as *const ICMP_ECHO_REPLY)).Status == 0;
                out.store(if ok { took.as_micros() as i32 } else { -1 }, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(1000).saturating_sub(took));
            }
            IcmpCloseHandle(h);
        }
    });
}
