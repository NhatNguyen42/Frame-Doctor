//! Plain names for programs, files loaded into games, and drivers.

use std::collections::BTreeMap;
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
    Browser,
    Chat,
    Music,
    Launcher,
    /// Lighting, fan and monitoring software.
    Tool,
    /// Recording, streaming and overlays.
    Capture,
    Sync,
    Download,
    Update,
    Security,
    AntiCheat,
    Windows,
    /// Work programs, whose windows may hold unsaved work.
    Work,
}

/// May the app offer to close it?
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Closing {
    /// Yes, and it is worth doing before a game.
    Suggest,
    /// Only if the player picks it: some people need it while they play.
    Ask,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Known {
    pub name: &'static str,
    pub kind: Kind,
    pub closing: Closing,
}

const fn k(name: &'static str, kind: Kind, closing: Closing) -> Known {
    Known { name, kind, closing }
}

/// Looks a program up by its file name, for example `MsMpEng.exe`.
pub fn program(exe: &str) -> Option<Known> {
    use Closing::*;
    use Kind::*;
    let e = exe.to_ascii_lowercase();
    let e = e.strip_suffix(".exe").unwrap_or(&e);
    Some(match e {
        "chrome" => k("Google Chrome", Browser, Suggest),
        "msedge" => k("Microsoft Edge", Browser, Suggest),
        "msedgewebview2" => k("Edge WebView (used by other programs)", Browser, Ask),
        "firefox" => k("Firefox", Browser, Suggest),
        "opera" => k("Opera", Browser, Suggest),
        "brave" => k("Brave", Browser, Suggest),
        "vivaldi" => k("Vivaldi", Browser, Suggest),
        "coccoc" | "browser" => k("Browser", Browser, Suggest),

        "discord" => k("Discord", Chat, Ask),
        "slack" => k("Slack", Chat, Suggest),
        "teams" | "ms-teams" => k("Microsoft Teams", Chat, Suggest),
        "telegram" => k("Telegram", Chat, Suggest),
        "whatsapp" | "whatsapp.root" => k("WhatsApp", Chat, Suggest),
        "zalo" => k("Zalo", Chat, Suggest),
        "zoom" => k("Zoom", Chat, Suggest),
        "skype" => k("Skype", Chat, Suggest),
        "signal" => k("Signal", Chat, Suggest),
        "wechat" | "weixin" => k("WeChat", Chat, Suggest),
        "qq" => k("QQ", Chat, Suggest),
        "line" => k("LINE", Chat, Suggest),
        "ts3client_win64" | "teamspeak" => k("TeamSpeak", Chat, Ask),

        "spotify" => k("Spotify", Music, Ask),
        "applemusic" | "itunes" => k("Apple Music", Music, Ask),
        "vlc" => k("VLC", Music, Suggest),

        "steam" | "steamwebhelper" | "steamservice" => k("Steam", Launcher, Ask),
        "epicgameslauncher" | "epicwebhelper" => k("Epic Games Launcher", Launcher, Ask),
        "galaxyclient" | "galaxyclient helper" => k("GOG Galaxy", Launcher, Ask),
        "eadesktop" | "eabackgroundservice" => k("EA app", Launcher, Ask),
        "upc" | "ubisoftconnect" | "uplaywebcore" => k("Ubisoft Connect", Launcher, Ask),
        "battle.net" => k("Battle.net", Launcher, Ask),
        "riotclientservices" | "riotclientux" | "riot client" => k("Riot Client", Launcher, Ask),
        "leagueclient" | "leagueclientux" | "leagueclientuxrender" => k("League of Legends client", Launcher, Ask),
        "hyp" | "hyphelper" => k("HoYoPlay", Launcher, Ask),
        "xboxpcapp" | "xboxpcappft" | "gamingservices" => k("Xbox app", Launcher, Ask),

        "msiafterburner" => k("MSI Afterburner", Tool, Ask),
        "rtss" | "rtsshooksloader64" | "encoderserver" => k("RivaTuner Statistics Server", Tool, Ask),
        "hwinfo64" | "hwinfo32" => k("HWiNFO", Tool, Suggest),
        "icue" | "corsair.service" | "corsaircpuidservice" => k("Corsair iCUE", Tool, Ask),
        "lghub" | "lghub_agent" | "lghub_updater" | "lghub_system_tray" => k("Logitech G HUB", Tool, Ask),
        "razer synapse 3" | "razer synapse service" | "razercentralservice" | "razer central" | "razerappengine" | "gamemanagerservice" => {
            k("Razer Synapse", Tool, Ask)
        }
        "steelseriesgg" | "steelseriesengine" | "steelseriessonar" => k("SteelSeries GG", Tool, Ask),
        "armourycrate" | "armourycrate.service" | "armourycrate.usersessionhelper" | "asuscertservice" | "lightingservice" | "asus_framework" => {
            k("ASUS Armoury Crate", Tool, Ask)
        }
        "msi.centralserver" | "msi center" | "msi_central_service" => k("MSI Center", Tool, Ask),
        "nzxt cam" => k("NZXT CAM", Tool, Suggest),
        "signalrgb" | "signalrgbservice" => k("SignalRGB", Tool, Suggest),
        "openrgb" => k("OpenRGB", Tool, Ask),
        "wallpaper32" | "wallpaper64" | "wallpaperservice32" => k("Wallpaper Engine", Tool, Suggest),
        "rainmeter" => k("Rainmeter", Tool, Suggest),
        "lively" => k("Lively Wallpaper", Tool, Suggest),

        "obs64" | "obs32" => k("OBS Studio", Capture, Ask),
        "streamlabs desktop" | "streamlabs obs" => k("Streamlabs Desktop", Capture, Ask),
        "medal" | "medalencoder" => k("Medal", Capture, Suggest),
        "overwolf" | "overwolfbrowser" | "overwolfhelper64" => k("Overwolf", Capture, Suggest),
        "nvidia overlay" | "nvidia share" => k("NVIDIA overlay", Capture, Ask),
        "nvcontainer" => k("NVIDIA background service", Capture, Never),
        "gamebar" | "gamebarftserver" | "gamebarpresencewriter" => k("Xbox Game Bar", Capture, Ask),
        "bcastdvr" => k("Windows game recording", Capture, Ask),
        "bdcam" => k("Bandicam", Capture, Ask),

        "onedrive" | "onedrive.sync.service" => k("OneDrive", Sync, Suggest),
        "dropbox" => k("Dropbox", Sync, Suggest),
        "googledrivefs" => k("Google Drive", Sync, Suggest),
        "megasync" => k("MEGA", Sync, Suggest),
        "iclouddrive" | "icloudservices" | "icloudphotos" => k("iCloud", Sync, Suggest),
        "nextcloud" => k("Nextcloud", Sync, Suggest),

        "qbittorrent" => k("qBittorrent", Download, Suggest),
        "utorrent" | "bittorrent" => k("BitTorrent", Download, Suggest),
        "idman" => k("Internet Download Manager", Download, Suggest),
        "fdm" => k("Free Download Manager", Download, Suggest),

        "tiworker" | "trustedinstaller" | "wuauclt" | "mousocoreworker" | "usoclient" | "wuaucltcore" => k("Windows Update", Update, Never),
        "compattelrunner" => k("Windows usage reports", Update, Never),
        "googleupdate" | "updater" => k("Google updater", Update, Suggest),
        "microsoftedgeupdate" => k("Edge updater", Update, Suggest),
        "adobearm" | "adobe desktop service" | "creative cloud" | "ccxprocess" => k("Adobe Creative Cloud", Update, Suggest),

        "msmpeng" | "nissrv" | "mpdefendercoreservice" | "mpcmdrun" => k("Windows Defender", Security, Never),
        "avastsvc" | "avastui" => k("Avast", Security, Never),
        "avgsvc" | "avgui" => k("AVG", Security, Never),
        "avp" | "avpui" => k("Kaspersky", Security, Never),
        "ekrn" | "egui" => k("ESET", Security, Never),
        "bdservicehost" | "bdagent" => k("Bitdefender", Security, Never),
        "mbamservice" | "mbam" | "malwarebytes" => k("Malwarebytes", Security, Never),
        "nortonsecurity" | "nortonsvc" => k("Norton", Security, Never),
        "mcshield" => k("McAfee", Security, Never),

        "vgc" | "vgtray" => k("Riot Vanguard", AntiCheat, Never),
        "easyanticheat" | "easyanticheat_eos" => k("Easy Anti-Cheat", AntiCheat, Never),
        "beservice" | "beservice_x64" => k("BattlEye", AntiCheat, Never),
        "faceitservice" | "faceit" => k("FACEIT Anti-Cheat", AntiCheat, Never),
        "sguard64" | "sguardsvc64" | "sguardsvc32" | "sguard32" => k("Tencent Anti-Cheat Expert", AntiCheat, Never),
        "gamemon" | "gamemon64" | "gamemon.des" | "gamemon64.des" => k("nProtect GameGuard", AntiCheat, Never),

        "system" => k("Windows itself", Windows, Never),
        "windows" | "idle" => k("Windows itself", Windows, Never),
        "registry" => k("Windows registry", Windows, Never),
        "memory compression" | "memcompression" => k("Windows memory compression", Windows, Never),
        "svchost" => k("Windows services", Windows, Never),
        "dwm" => k("Windows desktop", Windows, Never),
        "explorer" => k("Windows Explorer", Windows, Never),
        "csrss" | "wininit" | "winlogon" | "lsass" | "services" | "smss" | "fontdrvhost" | "sihost" | "taskhostw" | "ctfmon"
        | "runtimebroker" | "dllhost" | "conhost" | "spoolsv" | "applicationframehost" | "shellexperiencehost" | "startmenuexperiencehost"
        | "systemsettings" | "textinputhost" | "lockapp" | "widgets" | "widgetservice" | "crossdeviceservice" | "securityhealthservice"
        | "securityhealthsystray" | "useroobebroker" | "backgroundtaskhost" | "audiodg_" => k("Windows", Windows, Never),
        "audiodg" => k("Windows audio", Windows, Never),
        "searchindexer" | "searchprotocolhost" | "searchfilterhost" => k("Windows Search", Windows, Never),
        "searchhost" | "searchapp" => k("Windows Search", Windows, Never),
        "wmiprvse" => k("Windows management service", Windows, Never),
        "vmmem" | "vmmemwsl" | "vmmemws" | "vmwp" => k("Virtual machine", Work, Ask),

        "claude" => k("Claude", Work, Ask),
        "node" => k("Node.js", Work, Ask),
        "python" | "pythonw" => k("Python", Work, Ask),
        "devenv" => k("Visual Studio", Work, Ask),
        "code" => k("Visual Studio Code", Work, Ask),
        "docker desktop" | "com.docker.backend" => k("Docker Desktop", Work, Ask),
        "photoshop" => k("Photoshop", Work, Ask),
        "blender" => k("Blender", Work, Ask),
        "unity" => k("Unity Editor", Work, Ask),
        "unrealeditor" => k("Unreal Editor", Work, Ask),
        "winword" => k("Word", Work, Ask),
        "excel" => k("Excel", Work, Ask),
        "powerpnt" => k("PowerPoint", Work, Ask),
        "outlook" | "olk" => k("Outlook", Work, Ask),
        _ => return None,
    })
}

/// Folders that stores and launchers put their games in.
const GAME_FOLDERS: [&str; 18] = [
    r"\steamapps\common\",
    r"\epic games\",
    r"\xboxgames\",
    r"\riot games\",
    r"\hoyoplay\games\",
    r"\gog games\",
    r"\gog galaxy\games\",
    r"\ubisoft game launcher\games\",
    r"\ea games\",
    r"\origin games\",
    r"\battle.net\",
    r"\overwatch\",
    r"\world of warcraft\",
    r"\roblox\versions\",
    r"\nexon\",
    r"\wuthering waves\",
    r"\garena\",
    r"\games\",
];

/// How much a program looks like a game, going by its file alone. Above 0 = most likely one, below
/// 0 = certainly not one.
pub fn looks_like_a_game(exe: &str, path: &str, windows_dir: &str) -> i32 {
    let (e, p) = (exe.to_ascii_lowercase(), path.to_ascii_lowercase());
    if program(exe).is_some() || anti_cheat(exe).is_some() || p.starts_with(&windows_dir.to_ascii_lowercase()) {
        return -100;
    }
    // Helpers that come with games: launchers, crash reports, shops.
    if ["launcher", "crash", "setup", "install", "updater", "helper", "webview", "cefprocess", "overlay"].iter().any(|w| e.contains(w)) {
        return -100;
    }
    let mut n = 0;
    if GAME_FOLDERS.iter().any(|f| p.contains(f)) {
        n += 50;
    }
    if e.contains("-win64-shipping") || e.contains("-wingdk-shipping") {
        n += 50;
    }
    n
}

/// What unknown program files call themselves, as "Samsung Magician" for `samsungmagician.exe`.
static LEARNED: RwLock<BTreeMap<String, String>> = RwLock::new(BTreeMap::new());

/// Remembers the name a program file carries. Known programs and empty phrases are left out.
/// Returns whether the name is of use.
pub fn learn(exe: &str, name: &str) -> bool {
    let n = name.trim().trim_end_matches(".exe").trim_matches(['®', '™', ' ']);
    let empty = ["electron", "application", "bootstrappackagedgame", "launcher", "setup", "app", "client", "game", "windows"];
    if !(2..=40).contains(&n.chars().count()) || empty.contains(&n.to_lowercase().as_str()) || program(exe).is_some() {
        return false;
    }
    LEARNED.write().unwrap().insert(exe.to_ascii_lowercase(), n.to_string());
    true
}

/// A name for people: "Google Chrome" for `chrome.exe`, then what the file calls itself, otherwise
/// the file name without its ending.
pub fn nice_name(exe: &str) -> String {
    if let Some(k) = program(exe) {
        return k.name.to_string();
    }
    if let Some(n) = LEARNED.read().unwrap().get(&exe.to_ascii_lowercase()) {
        return n.clone();
    }
    let cut = exe.len().saturating_sub(4);
    if exe.is_char_boundary(cut) && exe[cut..].eq_ignore_ascii_case(".exe") { exe[..cut].to_string() } else { exe.to_string() }
}

/// What a program file found inside a game is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleRole {
    /// Turns shaders into programs for the graphics card.
    ShaderCompiler,
    /// Clears out unused memory of the game's engine.
    Memory,
    /// Graphics driver, running on the processor.
    GraphicsDriver,
    /// Drawn on top of the game or recording it.
    Overlay(&'static str),
    AntiCheat(&'static str),
    /// Holds the frame rate.
    Limiter(&'static str),
    FrameGeneration,
    Upscaler(&'static str),
    Windows,
}

pub fn module(file: &str) -> Option<ModuleRole> {
    use ModuleRole::*;
    let f = file.to_ascii_lowercase();
    Some(match f.as_str() {
        "nvgpucomp64.dll" | "nvgpucomp32.dll" | "nvrtum64.dll" | "d3dcompiler_47.dll" | "d3dcompiler_46.dll" | "d3dcompiler_43.dll"
        | "dxcompiler.dll" | "dxil.dll" | "igc64.dll" | "nvvm64.dll" => ShaderCompiler,
        "mono-2.0-bdwgc.dll" | "mono-2.0-boehm.dll" | "coreclr.dll" | "clrgc.dll" => Memory,
        "gameoverlayrenderer64.dll" | "gameoverlayrenderer.dll" => Overlay("Steam overlay"),
        "discordhook64.dll" | "discordhook.dll" => Overlay("Discord overlay"),
        "nvspcap64.dll" | "nvspcap.dll" => Overlay("NVIDIA overlay"),
        "graphics-hook64.dll" | "graphics-hook32.dll" => Overlay("OBS game capture"),
        "medal-hook64.dll" | "medal-hook32.dll" => Overlay("Medal"),
        "eosovh-win64-shipping.dll" | "eosovh-win32-shipping.dll" => Overlay("Epic Games overlay"),
        "igo64.dll" | "igo32.dll" => Overlay("EA overlay"),
        "overlay64.dll" | "uplay_overlay64.dll" => Overlay("Ubisoft overlay"),
        "owclient.dll" | "owutils.dll" | "ow-graphics-hook64.dll" => Overlay("Overwolf"),
        "bdcam64.dll" | "bdcamvk64.dll" => Overlay("Bandicam"),
        "fraps64.dll" => Overlay("Fraps"),
        "reshade64.dll" => Overlay("ReShade"),
        "specialk64.dll" => Overlay("Special K"),
        "rtsshooks64.dll" | "rtsshooks.dll" => Limiter("RivaTuner Statistics Server"),
        "nvngx_dlssg.dll" | "sl.dlss_g.dll" | "amd_fidelityfx_framegeneration_dx12.dll" | "ffx_framegeneration_x64.dll" => FrameGeneration,
        "nvngx_dlss.dll" => Upscaler("DLSS"),
        "amd_fidelityfx_dx12.dll" | "amd_fidelityfx_vk.dll" | "ffx_fsr2_api_x64.dll" | "amd_fidelityfx_upscaler_dx12.dll" => Upscaler("FSR"),
        "libxess.dll" => Upscaler("XeSS"),
        "easyanticheat.dll" | "easyanticheat_x64.dll" | "easyanticheat_eos.dll" => AntiCheat("Easy Anti-Cheat"),
        "beclient_x64.dll" | "beclient.dll" => AntiCheat("BattlEye"),
        "ntdll.dll" | "kernel32.dll" | "kernelbase.dll" | "ntoskrnl.exe" | "win32u.dll" | "user32.dll" | "gdi32.dll" | "gdi32full.dll"
        | "win32kfull.sys" | "win32kbase.sys" | "win32k.sys" | "ucrtbase.dll" | "windows kernel" => Windows,
        _ => {
            let starts = |list: &[&str]| list.iter().any(|p| f.starts_with(p));
            if starts(&["nvwgf2um", "nvd3dum", "nvldumd", "nvoglv", "nvppex", "amdxx", "amdxc", "atidxx", "atiumd", "amdvlk", "amdxn", "igd10", "igd11", "igd12", "igvk", "igxelp"]) {
                GraphicsDriver
            } else {
                return None;
            }
        }
    })
}

/// Which part of the PC a driver file belongs to, and what usually helps.
pub fn driver(file: &str) -> (&'static str, &'static str) {
    let f = file.to_ascii_lowercase();
    let starts = |list: &[&str]| list.iter().any(|p| f.starts_with(p));
    if starts(&["nvlddmkm"]) {
        ("the NVIDIA graphics driver", "Install the latest NVIDIA driver, or go back one version if this began after an update.")
    } else if starts(&["amdkmdag", "atikmdag", "amdkmdap"]) {
        ("the AMD graphics driver", "Install the latest AMD driver, or go back one version if this began after an update.")
    } else if starts(&["igdkmd", "igfx"]) {
        ("the Intel graphics driver", "Install the latest Intel graphics driver.")
    } else if starts(&["dxgkrnl", "dxgmms"]) {
        ("Windows' graphics system", "Update Windows and the graphics driver.")
    } else if starts(&["netwtw", "netwbw", "rtwlan", "rtl8", "rtwlane", "athw", "qcwlan", "mtkwl", "bcmwl"]) {
        ("the Wi-Fi driver", "Update the Wi-Fi driver from the maker of your mainboard or laptop, or use a network cable.")
    } else if starts(&["ndis", "tcpip", "netio", "afd", "rt640", "rtcx", "e1", "e2", "igc.", "killer", "nwifi"]) {
        ("the network driver", "Update the network driver from the maker of your mainboard or laptop. Stop downloads while you play.")
    } else if starts(&["storport", "stornvme", "storahci", "iastor", "classpnp", "disk.", "nvme"]) {
        ("the disk driver", "Check the disk's health and update the storage driver.")
    } else if starts(&["hdaud", "portcls", "rtkv", "nvhda", "usbaudio", "ks."]) {
        ("the sound driver", "Update the sound driver. Turning off unused sound devices in Windows helps too.")
    } else if starts(&["usbxhci", "usbport", "usbhub", "ucx01000", "hidclass", "hidusb", "xusb", "xinputhid"]) {
        ("the USB driver", "Unplug USB devices one at a time to find the one that causes it. A mouse set above 1000 Hz can do this.")
    } else if starts(&["acpi", "intelppm", "amdppm", "battc", "processr"]) {
        ("the power management driver", "Update the BIOS and chipset driver from the maker of your mainboard or laptop.")
    } else if starts(&["wdf01000"]) {
        ("a device driver", "Update the drivers for your mainboard and plugged-in devices.")
    } else if starts(&["ntoskrnl", "hal."]) {
        ("Windows itself", "Restart the PC and install waiting Windows updates.")
    } else {
        ("a driver", "Look for a newer version of this driver.")
    }
}

/// Anti-cheat systems by the programs and drivers that give them away.
pub fn anti_cheat(file: &str) -> Option<&'static str> {
    let f = file.to_ascii_lowercase();
    if let Some(Known { name, kind: Kind::AntiCheat, .. }) = program(&f) {
        return Some(name);
    }
    if let Some(ModuleRole::AntiCheat(n)) = module(&f) {
        return Some(n);
    }
    Some(match f.as_str() {
        "vgk.sys" => "Riot Vanguard",
        "easyanticheat.sys" | "easyanticheat_eos.sys" => "Easy Anti-Cheat",
        "bedaisy.sys" => "BattlEye",
        "hoyokprotect.sys" | "mhyprot2.sys" | "mhyprot3.sys" | "mhyprot.sys" => "HoYoverse protection",
        "faceit.sys" => "FACEIT Anti-Cheat",
        "xhunter1.sys" => "XIGNCODE3",
        "ace-base.sys" | "acedrv.sys" => "Tencent Anti-Cheat Expert",
        "ricochet.sys" | "randgrid.sys" => "Ricochet",
        "npggsvc.exe" => "nProtect GameGuard",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(nice_name("MsMpEng.exe"), "Windows Defender");
        assert_eq!(nice_name("MyTool.EXE"), "MyTool");
        assert_eq!(nice_name("System"), "Windows itself");
        assert_eq!(nice_name("é"), "é");
        assert_eq!(program("vgc.exe").unwrap().closing, Closing::Never);
        assert_eq!(module("nvwgf2umx.dll"), Some(ModuleRole::GraphicsDriver));
        assert_eq!(module("game.exe"), None);
        assert_eq!(anti_cheat("BEDaisy.sys"), Some("BattlEye"));
        assert_eq!(driver("ndis.sys").0, "the network driver");
    }

    #[test]
    fn which_programs_are_games() {
        let g = |exe: &str, path: &str| looks_like_a_game(exe, path, r"C:\Windows");
        assert!(g("eldenring.exe", r"D:\SteamLibrary\steamapps\common\ELDEN RING\Game\eldenring.exe") > 0);
        assert!(g("League of Legends.exe", r"C:\Riot Games\League of Legends\Game\League of Legends.exe") > 0);
        assert!(g("Thing-Win64-Shipping.exe", r"E:\x\Thing-Win64-Shipping.exe") > 0);
        assert!(g("LeagueClientUx.exe", r"C:\Riot Games\League of Legends\LeagueClientUx.exe") < 0);
        assert!(g("UnityCrashHandler64.exe", r"D:\SteamLibrary\steamapps\common\x\UnityCrashHandler64.exe") < 0);
        assert!(g("chrome.exe", r"C:\Program Files\Google\Chrome\Application\chrome.exe") < 0);
        assert!(g("notepad.exe", r"C:\WINDOWS\System32\notepad.exe") < 0);
        assert_eq!(g("mygame.exe", r"D:\stuff\mygame.exe"), 0);
    }
}
