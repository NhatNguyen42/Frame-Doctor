//! Windows power plans: which one is active, what it allows, and switching between them.

use fd_core::checkup::{Plan, Power};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::System::Power::*;
use windows_sys::core::GUID;

use crate::util::{from_wide, win_error};

pub const BALANCED: GUID = GUID::from_u128(0x381b4222_f694_41f0_9685_ff5bb260df2e);
pub const HIGH: GUID = GUID::from_u128(0x8c5e7fda_e8bf_4a96_9a85_a6e23a8c635c);
const ULTIMATE: GUID = GUID::from_u128(0xe9a42b02_d5df_448d_aa00_03f14749eb61);
const PROCESSOR: GUID = GUID::from_u128(0x54533251_82be_4824_96c1_47b60b740d00);
const MAX_STATE: GUID = GUID::from_u128(0xbc5038f7_23e0_4960_96da_33abaf5935ec);
const NO_GROUP: GUID = GUID::from_u128(0xfea3413e_7e05_4911_9a71_700331f1c294);
const PERSONALITY: GUID = GUID::from_u128(0x245d8541_3943_4422_b025_13a784f679b7);
/// "Best power efficiency" in the Windows 11 settings.
const EFFICIENCY: GUID = GUID::from_u128(0x961cc777_2547_4f9d_8174_7d86181b8a7a);

#[link(name = "powrprof", kind = "raw-dylib")]
unsafe extern "system" {
    fn PowerGetEffectiveOverlayScheme(scheme: *mut GUID) -> u32;
}

fn same(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

pub fn to_text(g: &GUID) -> String {
    let d = g.data4;
    format!("{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}", g.data1, g.data2, g.data3, d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7])
}

pub fn from_text(s: &str) -> Option<GUID> {
    let hex: String = s.chars().filter(|c| *c != '-').collect();
    (hex.len() == 32).then(|| u128::from_str_radix(&hex, 16).ok()).flatten().map(GUID::from_u128)
}

pub fn active() -> Option<GUID> {
    let mut p: *mut GUID = std::ptr::null_mut();
    // SAFETY: Windows hands out one GUID that has to be given back with LocalFree.
    unsafe {
        if PowerGetActiveScheme(std::ptr::null_mut(), &mut p) != 0 || p.is_null() {
            return None;
        }
        let g = *p;
        LocalFree(p as *mut _);
        Some(g)
    }
}

pub fn set_active(g: &GUID) -> Result<(), String> {
    // SAFETY: passes one GUID.
    match unsafe { PowerSetActiveScheme(std::ptr::null_mut(), g) } {
        0 => Ok(()),
        e => Err(win_error(e)),
    }
}

pub fn name(g: &GUID) -> String {
    let mut buf = [0u16; 256];
    let mut len = size_of_val(&buf) as u32;
    // SAFETY: the buffer's size is given in bytes.
    let e = unsafe { PowerReadFriendlyName(std::ptr::null_mut(), g, std::ptr::null(), std::ptr::null(), buf.as_mut_ptr() as *mut u8, &mut len) };
    if e == 0 { from_wide(&buf) } else { String::new() }
}

/// All plans on this PC.
pub fn plans() -> Vec<GUID> {
    let mut out = Vec::new();
    for i in 0.. {
        let mut g = GUID::from_u128(0);
        let mut len = size_of::<GUID>() as u32;
        // SAFETY: the buffer holds one GUID and its size is given.
        let e = unsafe { PowerEnumerate(std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), ACCESS_SCHEME, i, &mut g as *mut GUID as *mut u8, &mut len) };
        if e != 0 {
            break;
        }
        out.push(g);
    }
    out
}

/// The fastest plan there is, or None if the active one already is.
pub fn fast_plan() -> Option<GUID> {
    let now = active()?;
    if same(&now, &HIGH) || same(&now, &ULTIMATE) || kind(&now) == Plan::High {
        return None;
    }
    plans().into_iter().find(|g| same(g, &HIGH))
}

fn setting(plan: &GUID, group: &GUID, what: &GUID) -> Option<u32> {
    let mut v = 0u32;
    // SAFETY: writes one number.
    let e = unsafe { PowerReadACValueIndex(std::ptr::null_mut(), plan, group, what, &mut v) };
    (e == 0).then_some(v)
}

fn kind(g: &GUID) -> Plan {
    match setting(g, &NO_GROUP, &PERSONALITY) {
        Some(0) => Plan::Saver,
        Some(1) => Plan::High,
        _ => Plan::Balanced,
    }
}

/// Highest processor state the plan allows while plugged in, in percent.
pub fn max_state(g: &GUID) -> u32 {
    setting(g, &PROCESSOR, &MAX_STATE).unwrap_or(100)
}

pub fn set_max_state(g: &GUID, percent: u32) -> Result<(), String> {
    // SAFETY: passes GUIDs and one number.
    match unsafe { PowerWriteACValueIndex(std::ptr::null_mut(), g, &PROCESSOR, &MAX_STATE, percent) } {
        0 => set_active(g),
        e => Err(win_error(e)),
    }
}

pub fn read() -> Power {
    let mut p = Power { max_state: 100, ..Default::default() };
    if let Some(g) = active() {
        p.name = name(&g);
        p.plan = kind(&g);
        p.max_state = max_state(&g);
        let mut o = GUID::from_u128(0);
        // SAFETY: writes one GUID.
        if unsafe { PowerGetEffectiveOverlayScheme(&mut o) } == 0 {
            p.efficiency_mode = same(&o, &EFFICIENCY);
        }
    }
    let mut s = SYSTEM_POWER_STATUS::default();
    // SAFETY: fills the structure.
    if unsafe { GetSystemPowerStatus(&mut s) } != 0 {
        // 128 = there is no battery at all.
        p.on_battery = s.ACLineStatus == 0 && s.BatteryFlag & 128 == 0;
        p.battery_saver = s.SystemStatusFlag == 1;
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_can_be_read() {
        let g = active().expect("an active plan");
        assert!(plans().iter().any(|p| same(p, &g)));
        assert!(!name(&g).is_empty());
        assert!(same(&from_text(&to_text(&g)).unwrap(), &g));
        assert_eq!(to_text(&HIGH), "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c");
        assert!((1..=100).contains(&max_state(&g)));
    }
}
