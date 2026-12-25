//! The machine's power and lock state for [`ochre_wire::background`] (T3's `HostPowerSnapshot`).
//!
//! Windows runs one short PowerShell query (`GetSystemPowerStatus`, `GetLastInputInfo`,
//! `OpenInputDesktop`) instead of native calls, the way the engine's keep-awake does: the workspace
//! forbids `unsafe` outside `ochre-webview` and `ochre-video`. It runs at most every few seconds
//! on the profile's host power intervals, so its compile cost is small. Linux reads `/sys`
//! and asks the desktop's services. Other platforms report nothing known, which pauses nothing.

use ochre_wire::background::Host;

/// Prints `ac=<0|1|255>;saver=<0|1>;locked=<0|1>;idle=<seconds>;speed=<percent>` (`speed` is the
/// processors' power limit against their maximum, empty when Windows will not say). A locked session has no
/// input desktop for this process to open.
#[cfg(windows)]
const SCRIPT: &str = r#"$m = '[StructLayout(LayoutKind.Sequential)] public struct SPS { public byte AC; public byte Flag; public byte Pct; public byte Saver; public uint Life; public uint Full; }
[StructLayout(LayoutKind.Sequential)] public struct LII { public uint Size; public uint Time; }
[DllImport("kernel32.dll")] public static extern bool GetSystemPowerStatus(out SPS s);
[DllImport("user32.dll")] public static extern bool GetLastInputInfo(ref LII i);
[DllImport("kernel32.dll")] public static extern uint GetTickCount();
[DllImport("user32.dll")] public static extern IntPtr OpenInputDesktop(uint f, bool i, uint a);
[DllImport("user32.dll")] public static extern bool CloseDesktop(IntPtr h);
[DllImport("powrprof.dll")] public static extern uint CallNtPowerInformation(int level, IntPtr input, uint inLen, IntPtr output, uint outLen);'
Add-Type -Name P -Namespace Ochre -MemberDefinition $m
$s = New-Object Ochre.P+SPS
$ok = [Ochre.P]::GetSystemPowerStatus([ref]$s)
$l = New-Object Ochre.P+LII
$l.Size = 8
$null = [Ochre.P]::GetLastInputInfo([ref]$l)
$idle = [int](([Ochre.P]::GetTickCount() - $l.Time) / 1000)
$d = [Ochre.P]::OpenInputDesktop(0, $false, 256)
$locked = 1
if ($d -ne [IntPtr]::Zero) { $locked = 0; $null = [Ochre.P]::CloseDesktop($d) }
$speed = ''
$size = 24 * [Environment]::ProcessorCount
$buf = [Runtime.InteropServices.Marshal]::AllocHGlobal($size)
if ([Ochre.P]::CallNtPowerInformation(11, [IntPtr]::Zero, 0, $buf, [uint32]$size) -eq 0) {
  $max = [Runtime.InteropServices.Marshal]::ReadInt32($buf, 4)
  $lim = [Runtime.InteropServices.Marshal]::ReadInt32($buf, 12)
  if ($max -gt 0) { $speed = [int](100 * $lim / $max) }
}
[Runtime.InteropServices.Marshal]::FreeHGlobal($buf)
"ac=$($s.AC);saver=$($s.Saver);locked=$locked;idle=$idle;speed=$speed""#;

/// Reads the output of [`SCRIPT`]; fields that are missing or unknown stay `None`.
pub fn parse(output: &str) -> Host {
    let mut host = Host::default();
    let line = output.lines().find(|l| l.contains("ac=")).unwrap_or("");
    for part in line.trim().split(';') {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            // 0 is battery, 1 is mains, 255 unknown.
            "ac" => {
                host.on_battery = match value {
                    "0" => Some(true),
                    "1" => Some(false),
                    _ => None,
                }
            }
            "saver" => host.low_power = value.parse::<u8>().ok().map(|v| v == 1),
            "locked" => host.locked = value.parse::<u8>().ok().map(|v| v == 1),
            "idle" => host.idle_secs = value.parse().ok(),
            "speed" => host.speed_limit = value.parse::<u16>().ok().map(|v| v.min(100) as u8),
            _ => {}
        }
    }
    host
}

/// One reading of this machine. Blocks for the query (about half a second); call it off the UI
/// thread. A failed query is an unknown reading.
pub fn read() -> Host {
    read_host()
}

#[cfg(windows)]
fn read_host() -> Host {
    use base64::Engine as _;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let utf16: Vec<u8> = SCRIPT.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
    Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .output()
        .map(|out| parse(&String::from_utf8_lossy(&out.stdout)))
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn read_host() -> Host {
    crate::linux::power::read()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn read_host() -> Host {
    Host::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_output_becomes_a_host_reading() {
        let host = parse("ac=0;saver=1;locked=0;idle=12;speed=85\r\n");
        assert_eq!(
            host,
            Host {
                locked: Some(false),
                on_battery: Some(true),
                low_power: Some(true),
                idle_secs: Some(12),
                speed_limit: Some(85),
            }
        );
        assert_eq!(parse("ac=1;speed=").speed_limit, None);
        assert_eq!(parse("ac=1;speed=130").speed_limit, Some(100));
        let host = parse("noise\nac=1;saver=0;locked=1;idle=3");
        assert_eq!(host.on_battery, Some(false));
        assert_eq!(host.locked, Some(true));
        // A machine without a battery reports 255; garbage reads as unknown.
        assert_eq!(parse("ac=255;saver=x;locked=;idle=").on_battery, None);
        assert_eq!(parse(""), Host::default());
    }
}
