use windows::Networking::Connectivity::{NetworkConnectivityLevel, NetworkInformation};
use windows::Win32::Globalization::{
    DATE_LONGDATE, ENUM_DATE_FORMATS_FLAGS, GetDateFormatEx, GetTimeFormatEx, TIME_FORMAT_FLAGS,
    TIME_NOSECONDS,
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::core::PCWSTR;

use crate::config::Config;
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
}

/// The network and the default audio device rarely change and cost more to
/// query: they are reread every few ticks.
const SLOW_TICKS: u32 = 5;

#[derive(Default)]
pub struct Sampler {
    ticks: u32,
    network: Network,
    endpoint: Option<IAudioEndpointVolume>,
}

impl Sampler {
    pub fn sample(&mut self, config: &Config) -> Snapshot {
        if self.ticks.is_multiple_of(SLOW_TICKS) {
            self.network = network();
            self.endpoint = default_endpoint();
        }
        self.ticks = self.ticks.wrapping_add(1);
        Snapshot {
            clock: clock(config),
            date: date(DATE_LONGDATE, PCWSTR::null()),
            network: self.network.clone(),
            volume: self.volume(),
            battery: battery(),
        }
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
