//! Windows' performance counters.

use windows_sys::Win32::System::Performance::*;

use crate::util::{from_wide_ptr, wide};

/// Values above 100 % are real (turbo clocks), so they must not be cut off. Missing from windows-sys.
const NOCAP100: PDH_FMT = 0x8000;

pub struct Query {
    q: PDH_HQUERY,
}

// SAFETY: a query handle may be used from any one thread at a time.
unsafe impl Send for Query {}

#[derive(Clone, Copy)]
pub struct Counter(PDH_HCOUNTER);
// SAFETY: as above.
unsafe impl Send for Counter {}

impl Query {
    pub fn new() -> Option<Query> {
        let mut q: PDH_HQUERY = Default::default();
        // SAFETY: writes one handle.
        (unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut q) } == 0).then_some(Query { q })
    }

    /// Adds a counter by its English name, which works on every language of Windows.
    pub fn add(&self, path: &str) -> Option<Counter> {
        let mut c: PDH_HCOUNTER = Default::default();
        // SAFETY: valid query, terminated path.
        (unsafe { PdhAddEnglishCounterW(self.q, wide(path).as_ptr(), 0, &mut c) } == 0).then_some(Counter(c))
    }

    pub fn remove(&self, c: Counter) {
        // SAFETY: the counter belongs to this query.
        unsafe { PdhRemoveCounter(c.0) };
    }

    pub fn collect(&self) -> bool {
        // SAFETY: valid query.
        unsafe { PdhCollectQueryData(self.q) == 0 }
    }

    pub fn value(&self, c: Option<Counter>) -> Option<f64> {
        let c = c?;
        let mut v = PDH_FMT_COUNTERVALUE::default();
        // SAFETY: writes one value; the union holds a double because we ask for one.
        unsafe {
            let st = PdhGetFormattedCounterValue(c.0, PDH_FMT_DOUBLE | NOCAP100, std::ptr::null_mut(), &mut v);
            (st == 0 && v.CStatus <= 1).then_some(v.Anonymous.doubleValue)
        }
    }

    /// Every instance of a wildcard counter with its value.
    pub fn values(&self, c: Option<Counter>) -> Vec<(String, f64)> {
        let Some(c) = c else { return Vec::new() };
        let (mut size, mut n) = (0u32, 0u32);
        // SAFETY: the first call asks for the size, the second fills a buffer of that size.
        unsafe {
            PdhGetFormattedCounterArrayW(c.0, PDH_FMT_DOUBLE | NOCAP100, &mut size, &mut n, std::ptr::null_mut());
            if size == 0 {
                return Vec::new();
            }
            let mut buf = vec![0u64; size as usize / 8 + 1];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(c.0, PDH_FMT_DOUBLE | NOCAP100, &mut size, &mut n, items) != 0 {
                return Vec::new();
            }
            std::slice::from_raw_parts(items, n as usize)
                .iter()
                .filter(|i| i.FmtValue.CStatus <= 1)
                .map(|i| (from_wide_ptr(i.szName), i.FmtValue.Anonymous.doubleValue))
                .collect()
        }
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        // SAFETY: closes our own query and its counters.
        unsafe { PdhCloseQuery(self.q) };
    }
}
