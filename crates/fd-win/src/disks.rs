//! Drives and the health of the disks behind them.

use fd_core::checkup::{DiskFact, DriveFact};
use windows_sys::Win32::Storage::FileSystem::{BusTypeAta, BusTypeNvme, BusTypeSata, GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives};
use windows_sys::Win32::Storage::IscsiDisc::{IOCTL_SCSI_GET_ADDRESS, SCSI_ADDRESS};
use windows_sys::Win32::System::Ioctl::*;

use crate::system::{ask_device, is_hdd};
use crate::util::wide;

const FIXED: u32 = 3;

pub fn drives() -> Vec<DriveFact> {
    let home = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    // SAFETY: no arguments.
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in (0..26).filter(|i| mask & (1 << i) != 0) {
        let letter = format!("{}:", (b'A' + i as u8) as char);
        let root = wide(format!(r"{letter}\"));
        let (mut free, mut total) = (0u64, 0u64);
        // SAFETY: writes two numbers.
        unsafe {
            if GetDriveTypeW(root.as_ptr()) != FIXED || GetDiskFreeSpaceExW(root.as_ptr(), std::ptr::null_mut(), &mut total, &mut free) == 0 {
                continue;
            }
        }
        const GB: f32 = (1u64 << 30) as f32;
        out.push(DriveFact {
            hdd: is_hdd(&letter).unwrap_or(false),
            system: letter.eq_ignore_ascii_case(&home),
            total_gb: total as f32 / GB,
            free_gb: free as f32 / GB,
            letter,
        });
    }
    out
}

/// Which physical disk a drive letter sits on.
fn number(letter: &str) -> Option<u32> {
    ask_device::<_, STORAGE_DEVICE_NUMBER>(&format!(r"\\.\{letter}"), IOCTL_STORAGE_GET_DEVICE_NUMBER, &()).map(|n| n.DeviceNumber)
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Bytes<const N: usize>([u32; N]);
impl<const N: usize> Default for Bytes<N> {
    fn default() -> Self {
        Bytes([0; N])
    }
}
impl<const N: usize> Bytes<N> {
    fn get(&self) -> &[u8] {
        // SAFETY: any memory can be read as bytes.
        unsafe { std::slice::from_raw_parts(self.0.as_ptr() as *const u8, N * 4) }
    }
}

/// A disk, and what the Windows log may call it.
#[derive(Clone, Debug, Default)]
pub struct Known {
    pub fact: DiskFact,
    pub number: u32,
    pub serial: String,
    pub nvme: bool,
    /// Number of its controller, and which connector there.
    pub port: u8,
    pub path: u8,
}

pub fn disks(drives: &[DriveFact]) -> Vec<Known> {
    let mut found: Vec<Known> = Vec::new();
    for d in drives {
        let Some(n) = number(&d.letter) else { continue };
        if let Some(k) = found.iter_mut().find(|k| k.number == n) {
            k.fact.letters.push(d.letter.clone());
            continue;
        }
        let path = format!(r"\\.\PhysicalDrive{n}");
        let query = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceProperty, QueryType: PropertyStandardQuery, ..Default::default() };
        let mut k = Known { number: n, ..Default::default() };
        let mut f = DiskFact { letters: vec![d.letter.clone()], ..Default::default() };
        if let Some(b) = ask_device::<_, Bytes<256>>(&path, IOCTL_STORAGE_QUERY_PROPERTY, &query) {
            let b = b.get();
            let number = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
            // The descriptor holds the offsets of its texts.
            let text = |at: usize| match number(at) as usize {
                o if o > 0 && o < b.len() => String::from_utf8_lossy(&b[o..]).split('\0').next().unwrap_or("").trim().to_string(),
                _ => String::new(),
            };
            (f.name, k.serial) = (text(16), text(24));
            let bus = number(28) as i32;
            f.cable = bus == BusTypeSata || bus == BusTypeAta;
            k.nvme = bus == BusTypeNvme;
        }
        if let Some(a) = ask_device::<_, SCSI_ADDRESS>(&path, IOCTL_SCSI_GET_ADDRESS, &()) {
            (k.port, k.path) = (a.PortNumber, a.PathId);
        }
        if let Some(s) = ask_device::<_, STORAGE_PREDICT_FAILURE>(&path, IOCTL_STORAGE_PREDICT_FAILURE, &()) {
            f.failing = s.PredictFailure != 0;
        }
        nvme_health(&path, &mut f);
        k.fact = f;
        found.push(k);
    }
    found
}

/// NVMe disks keep a health page of 512 bytes.
fn nvme_health(path: &str, f: &mut DiskFact) {
    #[repr(C)]
    struct Q {
        id: i32,
        kind: i32,
        data: STORAGE_PROTOCOL_SPECIFIC_DATA,
        room: [u32; 128],
    }
    let q = Q {
        id: StorageDeviceProtocolSpecificProperty,
        kind: PropertyStandardQuery,
        data: STORAGE_PROTOCOL_SPECIFIC_DATA {
            ProtocolType: ProtocolTypeNvme,
            DataType: NVMeDataTypeLogPage as u32,
            ProtocolDataRequestValue: 2,
            ProtocolDataOffset: size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>() as u32,
            ProtocolDataLength: 512,
            ..Default::default()
        },
        room: [0; 128],
    };
    let Some(b) = ask_device::<_, Bytes<{ (48 + 512) / 4 }>>(path, IOCTL_STORAGE_QUERY_PROPERTY, &q) else { return };
    let h = &b.get()[48..];
    let kelvin = u16::from_le_bytes([h[1], h[2]]);
    if kelvin == 0 {
        return;
    }
    f.temp_c = Some(kelvin as f32 - 273.0);
    f.worn = Some(h[5] as f32);
    // Spare room used up, broken, or read-only. Bit 1 is only about temperature.
    f.failing |= h[0] & 0b1101 != 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_drive_is_found() {
        let d = drives();
        assert!(d.iter().any(|d| d.system && d.total_gb > 10.0 && d.free_gb <= d.total_gb), "{d:?}");
        let k = disks(&d);
        let home = d.iter().find(|d| d.system).unwrap();
        let k = k.iter().find(|k| k.fact.letters.contains(&home.letter)).expect("the system disk");
        assert!(!k.fact.name.is_empty() && k.fact.label().contains(&home.letter), "{k:?}");
    }
}
