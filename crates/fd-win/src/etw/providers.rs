//! Which Windows components we listen to, and for what.
//!
//! The choice of present-related events follows Intel's PresentMon (MIT licence, see
//! THIRD_PARTY.md), which worked out what Windows reports for each way of showing a frame.

use windows_sys::Win32::System::Diagnostics::Etw::*;
use windows_sys::core::GUID;

use super::session::{Config, Provider};

pub const DXGKRNL: GUID = GUID::from_u128(0x802ec45a_1e99_4b83_9920_87c98277ba9d);
pub const DXGI: GUID = GUID::from_u128(0xca11c036_0102_4a2d_a6ad_f03cfed5d3c9);
pub const D3D9: GUID = GUID::from_u128(0x783aca0a_790e_4d7f_8451_aa850511c6b9);
pub const D3D12: GUID = GUID::from_u128(0x5d8087dd_3a9b_4f56_90df_49196cdc4f11);
pub const DWM: GUID = GUID::from_u128(0x9e9bba3c_2e38_40cb_99f4_9e8281425164);
pub const WIN32K: GUID = GUID::from_u128(0x8c416c79_d49b_4f01_a467_e56d3aa8234c);
pub const KERNEL_NET: GUID = GUID::from_u128(0x7dd42a49_5329_4832_8dfd_43d979153a88);

/// Kernel events are recognised by the first part of their class id.
pub mod kernel {
    pub const THREAD: u32 = 0x3d6fa8d1;
    pub const PROCESS: u32 = 0x3d6fa8d0;
    pub const PAGE_FAULT: u32 = 0x3d6fa8d3;
    pub const DISK: u32 = 0x3d6fa8d4;
    pub const FILE: u32 = 0x90cbdc39;
    pub const IMAGE: u32 = 0x2cb15d1d;
    pub const PERF: u32 = 0xce1dbfb4;
}

const CONTROL: u64 = 0x1;
const REFERENCES: u64 = 0x4;
const RESOURCE: u64 = 0x40;
const LONG_HAUL: u64 = 0x800;
const PRESENT: u64 = 0x800_0000;

fn provider(guid: GUID, level: u8, any: u64, ids: &[u16]) -> Provider {
    Provider { guid, level, any, all: 0, ids: ids.to_vec(), rundown: 0 }
}

/// What is needed for frame times, how frames reach the screen, and graphics card load.
fn graphics() -> Vec<Provider> {
    let mut dxgk = provider(
        DXGKRNL,
        TRACE_LEVEL_INFORMATION as u8,
        CONTROL | PRESENT | RESOURCE | LONG_HAUL | REFERENCES,
        &[
            17,  // VSyncDPC
            26,  // adapters that already exist
            27, 28, 29, // devices: start, stop, already there
            30, 31, 32, // contexts: start, stop, already there
            116, // MMIOFlip
            166, // Blit
            168, // Flip
            171, 172, 215, // present history
            175, 177, // DMA packet start, done
            178, 180, // queue packet start, stop
            184, // Present
            244, // queue packet start (wait packets)
            250, // engine types
            252, // FlipMultiPlaneOverlay
            259, // MMIOFlipMultiPlaneOverlay
            266, // IndependentFlip
            273, // VSyncDPC with several planes
            366, 367, 370, 371, // graphics memory per program
            382, // HSyncDPC with several planes
            422, 423, 424, // hardware queues: start, stop, already there
            501, // BlitCancel
        ],
    );
    dxgk.rundown = RESOURCE | LONG_HAUL;
    vec![
        dxgk,
        provider(WIN32K, TRACE_LEVEL_INFORMATION as u8, 0x1000 | 0x40 | 0x8000_0000 | 0x4000_0000_0000_0000 | 0x400, &[201, 301]),
        provider(DWM, TRACE_LEVEL_VERBOSE as u8, 0, &[15, 64, 69, 70, 101, 196]),
        provider(DXGI, TRACE_LEVEL_INFORMATION as u8, 0x2 | 0x8000_0000_0000_0000, &[10, 11, 12, 42, 43, 45, 46, 55, 56]),
        provider(D3D9, TRACE_LEVEL_INFORMATION as u8, 0x2 | 0x8000_0000_0000_0000, &[1, 2]),
    ]
}

/// The quiet session that runs while the app waits for a game.
pub fn light(name: &str) -> Config {
    Config {
        name: name.into(),
        guid: GUID::from_u128(0x6f1f7d6a_52a5_4d0c_9a35_0a5f6b1c9e02),
        kernel_flags: 0,
        providers: graphics(),
        buffer_kb: 64,
        min_buffers: 48,
        max_buffers: 256,
    }
}

pub const FULL_KERNEL: u32 = EVENT_TRACE_FLAG_PROCESS
    | EVENT_TRACE_FLAG_THREAD
    | EVENT_TRACE_FLAG_IMAGE_LOAD
    | EVENT_TRACE_FLAG_CSWITCH
    | EVENT_TRACE_FLAG_DISPATCHER
    | EVENT_TRACE_FLAG_DPC
    | EVENT_TRACE_FLAG_INTERRUPT
    | EVENT_TRACE_FLAG_DISK_IO
    | EVENT_TRACE_FLAG_DISK_FILE_IO
    | EVENT_TRACE_FLAG_MEMORY_HARD_FAULTS
    | EVENT_TRACE_FLAG_PROFILE;

/// The complete session that runs while a game is being recorded.
pub fn full(name: &str) -> Config {
    let mut providers = graphics();
    // Shader building in Direct3D 12 games.
    providers.push(provider(D3D12, TRACE_LEVEL_INFORMATION as u8, 0x400 | 0x2000_0000_0000_0000, &[155, 156, 157, 158, 159, 160, 161, 162, 163]));
    // Sizes and times of network packets, never their contents.
    providers.push(provider(KERNEL_NET, TRACE_LEVEL_INFORMATION as u8, 0x10 | 0x20, &[10, 11, 42, 43]));
    Config {
        name: name.into(),
        guid: GUID::from_u128(0x6f1f7d6a_52a5_4d0c_9a35_0a5f6b1c9e01),
        kernel_flags: FULL_KERNEL,
        providers,
        buffer_kb: 256,
        min_buffers: 160,
        max_buffers: 400,
    }
}
