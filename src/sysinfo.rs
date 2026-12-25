use windows::Networking::Connectivity::{NetworkConnectivityLevel, NetworkInformation};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Globalization::{
    DATE_LONGDATE, ENUM_DATE_FORMATS_FLAGS, GetDateFormatEx, GetTimeFormatEx, TIME_FORMAT_FLAGS,
    TIME_NOSECONDS,
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::core::PCWSTR;

use crate::config::{Config, Module};
use crate::util::{from_wide, wide};

#[derive(Clone, PartialEq, Default)]
pub struct Network {
    pub name: Option<String>,
    /// Signal bars (0–5); `None` if wired.
    pub wifi_bars: Option<u8>,
    pub internet: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Volume {
    pub percent: u32,
    pub muted: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Battery {
    pub percent: u32,
    pub plugged: bool,
    pub minutes_left: Option<u32>,
}

#[derive(Clone, PartialEq, Default)]
pub struct Snapshot {
    pub clock: String,
    pub date: String,
    pub network: Network,
    pub volume: Option<Volume>,
    /// `None` on machines without a battery.
    pub battery: Option<Battery>,
    /// Percentages, only if they are shown.
    pub cpu: Option<u32>,
    pub memory: Option<u32>,
    /// Title of the active window, only if it is shown.
    pub window: Option<String>,
}

/// The network and the default audio device rarely change and cost more to
/// query: they are reread every few ticks.
const SLOW_TICKS: u32 = 5;

#[derive(Default)]
pub struct Sampler {
    ticks: u32,
    network: Network,
    endpoint: Option<IAudioEndpointVolume>,
    /// Idle and total processor time in the previous reading.
    times: (u64, u64),
    cpu: u32,
    window: Option<String>,
}

impl Sampler {
    pub fn sample(&mut self, config: &Config) -> Snapshot {
        if self.ticks.is_multiple_of(SLOW_TICKS) {
            self.network = network();
            self.endpoint = default_endpoint();
        }
        self.ticks = self.ticks.wrapping_add(1);
        let shown = |module| config.zone_of(module).is_some();
        if !shown(Module::Window) {
            self.window = None;
        } else if let Ok(title) = crate::apps::active_title() {
            self.window = title;
        }
        Snapshot {
            clock: clock(config),
            date: date(DATE_LONGDATE, PCWSTR::null()),
            network: self.network.clone(),
            volume: self.volume(),
            battery: battery(),
            cpu: shown(Module::Cpu).then(|| self.cpu()),
            memory: shown(Module::Memory).then(memory).flatten(),
            window: self.window.clone(),
        }
    }

    /// Average since the previous reading.
    fn cpu(&mut self) -> u32 {
        let (mut idle, mut kernel, mut user) = Default::default();
        let read = unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) };
        let ticks = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
        // The kernel time includes the idle one.
        let now = (ticks(idle), ticks(kernel) + ticks(user));
        let (idle, total) = (
            now.0.saturating_sub(self.times.0),
            now.1.saturating_sub(self.times.1),
        );
        // Two readings in a row say nothing: 100 ms at least.
        if read.is_ok() && total > 1_000_000 {
            self.cpu = (100 - idle.min(total) * 100 / total) as u32;
            self.times = now;
        }
        self.cpu
    }

    fn volume(&self) -> Option<Volume> {
        let endpoint = self.endpoint.as_ref()?;
        unsafe {
            Some(Volume {
                percent: (endpoint.GetMasterVolumeLevelScalar().ok()? * 100.0).round() as u32,
                muted: endpoint.GetMute().ok()?.as_bool(),
            })
        }
    }

    pub fn change_volume(&self, delta: f32) {
        let Some(endpoint) = &self.endpoint else {
            return;
        };
        unsafe {
            if let Ok(level) = endpoint.GetMasterVolumeLevelScalar() {
                let _ = endpoint
                    .SetMasterVolumeLevelScalar((level + delta).clamp(0.0, 1.0), std::ptr::null());
            }
        }
    }

    pub fn toggle_mute(&self) {
        if let Some(endpoint) = &self.endpoint {
            unsafe {
                if let Ok(muted) = endpoint.GetMute() {
                    let _ = endpoint.SetMute(!muted.as_bool(), std::ptr::null());
                }
            }
        }
    }
}

fn clock(config: &Config) -> String {
    let time = time(config.clock_seconds);
    if config.clock_date.trim().is_empty() {
        return time;
    }
    let format = wide(&config.clock_date);
    let date = date(ENUM_DATE_FORMATS_FLAGS(0), PCWSTR(format.as_ptr()));
    format!("{date}   {time}")
}

/// Uses the user's regional format (including 12/24 h).
fn time(seconds: bool) -> String {
    let flags = if seconds {
        TIME_FORMAT_FLAGS(0)
    } else {
        TIME_NOSECONDS
    };
    let mut buf = [0u16; 64];
    unsafe { GetTimeFormatEx(PCWSTR::null(), flags, None, PCWSTR::null(), Some(&mut buf)) };
    from_wide(&buf)
}

fn date(flags: ENUM_DATE_FORMATS_FLAGS, format: PCWSTR) -> String {
    let mut buf = [0u16; 128];
    unsafe {
        GetDateFormatEx(
            PCWSTR::null(),
            flags,
            None,
            format,
            Some(&mut buf),
            PCWSTR::null(),
        )
    };
    from_wide(&buf)
}

/// Through WinRT rather than the Wlan API: since Windows 11 24H2, reading the
/// SSID with the latter requires location permission.
fn network() -> Network {
    let Ok(profile) = NetworkInformation::GetInternetConnectionProfile() else {
        return Network::default();
    };
    let wifi = profile.IsWlanConnectionProfile().unwrap_or(false);
    Network {
        name: profile.ProfileName().ok().map(|n| n.to_string_lossy()),
        wifi_bars: wifi.then(|| {
            profile
                .GetSignalBars()
                .and_then(|bars| bars.Value())
                .unwrap_or(0)
        }),
        internet: profile
            .GetNetworkConnectivityLevel()
            .is_ok_and(|level| level == NetworkConnectivityLevel::InternetAccess),
    }
}

fn default_endpoint() -> Option<IAudioEndpointVolume> {
    unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        devices
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .ok()?
            .Activate(CLSCTX_ALL, None)
            .ok()
    }
}

fn memory() -> Option<u32> {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some(status.dwMemoryLoad)
}

fn battery() -> Option<Battery> {
    const NO_BATTERY: u8 = 128;
    const UNKNOWN: u8 = 255;
    let mut status = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut status) }.ok()?;
    if status.BatteryFlag & NO_BATTERY != 0 || status.BatteryLifePercent == UNKNOWN {
        return None;
    }
    Some(Battery {
        percent: status.BatteryLifePercent as u32,
        plugged: status.ACLineStatus == 1,
        minutes_left: (status.BatteryLifeTime != u32::MAX).then_some(status.BatteryLifeTime / 60),
    })
}
