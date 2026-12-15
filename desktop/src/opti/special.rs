//! Hand-ported tweaks whose PowerShell versions ran scripts: powercfg, fsutil, bcdedit, netsh, wevtutil, dism and
//! registry key removal. Each one reports what it will do (`describe`), whether it is active (`test`), and how to
//! apply and undo itself. Whatever `apply` returns is stored in the undo record and handed back to `undo`.
//! Ports that change many values (Nagle, the boot timer, event logs) first take a `snapshot` of every original; the
//! engine saves it before anything changes and `undo` puts exactly that back, failing loudly when it cannot.

use super::backend::{RegData, System};
use serde_json::{Value, json};
use std::path::Path;

const SVC_ROOT: &str = r"HKLM:\SYSTEM\CurrentControlSet\Services";
const CPU_SUB: &str = "54533251-82be-4824-96c1-47b60b740d00";
const POWER_KEY: &str = r"HKLM:\SYSTEM\CurrentControlSet\Control\Power";
const FS_KEY: &str = r"HKLM:\SYSTEM\CurrentControlSet\Control\FileSystem";
const AI_PAGE_KEY: &str = r"HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer";
const GAMEBAR_PROTOCOLS: [&str; 2] = ["ms-gamebar", "ms-gamebarservices"];
const THISPC_FOLDER_KEY: &str =
    r"HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\MyComputer\NameSpace";
const THISPC_FOLDER_IDS: [&str; 7] = [
    "{B4BFCC3A-DB2C-424C-B029-7FE99A87C641}",
    "{d3162b92-9365-467a-956b-92703aca08af}",
    "{088e3905-0323-4b02-9826-5d99428e115f}",
    "{1CF1260C-4DD0-4ebb-811F-33C572699FDE}",
    "{3dfdf296-dbec-4fb4-81d1-6a3438bcf4de}",
    "{24ad3ad4-a569-4530-98e1-ab02f9417aa8}",
    "{f86fa3ab-70d2-4fc7-9c99-fcbf05467f3a}",
];
const UPDATE_PAUSE_KEY: &str = r"HKLM:\SOFTWARE\Microsoft\WindowsUpdate\UX\Settings";
const UPDATE_PAUSE_VALUES: [&str; 6] = [
    "PauseFeatureUpdatesStartTime",
    "PauseQualityUpdatesStartTime",
    "PauseUpdatesStartTime",
    "PauseFeatureUpdatesEndTime",
    "PauseQualityUpdatesEndTime",
    "PauseUpdatesExpiryTime",
];

fn settings_page_hidden(value: &str, page: &str) -> bool {
    value
        .to_ascii_lowercase()
        .strip_prefix("hide:")
        .is_some_and(|pages| pages.split(';').any(|entry| entry == page))
}

fn apply_settings_page_hide_value(
    sys: &dyn System,
    current: &str,
    page: &str,
) -> Result<(), String> {
    if current.to_ascii_lowercase().starts_with("showonly:") {
        return Err(
            "Settings page visibility uses show-only mode; refusing to replace that policy".into(),
        );
    }
    if settings_page_hidden(current, page) {
        return Ok(());
    }
    let value = if current.to_ascii_lowercase().starts_with("hide:") {
        format!("{};{page}", current.trim_end_matches(';'))
    } else {
        format!("hide:{page}")
    };
    sys.reg_set(AI_PAGE_KEY, "SettingsPageVisibility", &RegData::Str(value))
}

fn apply_settings_page_hide_from_snap(
    sys: &dyn System,
    snap: &Value,
    page: &str,
) -> Result<(), String> {
    let current = match snap.get("Exists").and_then(Value::as_bool) {
        Some(true) => snap
            .get("Value")
            .and_then(Value::as_str)
            .ok_or("saved SettingsPageVisibility value is unreadable")?,
        Some(false) => "",
        None => return Err("saved SettingsPageVisibility state is unreadable".into()),
    };
    apply_settings_page_hide_value(sys, current, page)
}

fn reserved_storage_state(text: &str) -> Option<String> {
    for line in text.lines() {
        if let Some((key, value)) = line.split_once(':')
            && key.trim().eq_ignore_ascii_case("Reserved storage state")
        {
            let state = value.trim();
            if state.eq_ignore_ascii_case("Enabled") {
                return Some("Enabled".into());
            }
            if state.eq_ignore_ascii_case("Disabled") {
                return Some("Disabled".into());
            }
        }
        let lower = line.trim().to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("reserved storage is ") {
            let state = rest.trim_end_matches('.').trim();
            if state == "enabled" {
                return Some("Enabled".into());
            }
            if state == "disabled" {
                return Some("Disabled".into());
            }
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fs {
    LastAccess,
    Trim,
    Short8dot3,
}

#[derive(Clone, Copy, Debug)]
pub enum MmaFeature {
    MemoryCompression,
    AppPreLaunch,
}

#[derive(Debug)]
pub struct AcItem {
    pub sub: &'static str,
    pub setting: &'static str,
    pub val: u32,
}

#[derive(Clone, Copy, Debug)]
pub enum Special {
    Ultimate,
    Hibernate,
    Fsutil(Fs),
    MemoryAgent(MmaFeature),
    GameBarPop,
    ThisPcFolders,
    WindowsUpdatePause,
    PowerAc(&'static [AcItem]),
    BcdDynamicTick,
    BcdLegacyBootMenu,
    Teredo,
    Nagle,
    SvcHostSplit,
    DropRegValue {
        path: &'static str,
        name: &'static str,
    },
    SettingsAiPage,
    SettingsHomePage,
    CreateKey {
        create: &'static str,
        remove: &'static str,
        /// More keys created with an empty default value. Each is removed on undo only if it was missing before.
        extra: &'static [&'static str],
    },
    EventLogs(&'static [&'static str]),
    ReservedStorage,
    RemoveKeys {
        keys: &'static [&'static str],
        test: &'static [&'static str],
        tag: &'static str,
    },
    KillProcs(&'static [&'static str]),
}

pub struct Ctx<'a> {
    pub sys: &'a dyn System,
    pub backups: &'a Path,
}

pub static CPU_AC: [AcItem; 2] = [
    AcItem {
        sub: CPU_SUB,
        setting: "0cc5b647-c1df-4637-891a-dec35c318583",
        val: 100,
    },
    AcItem {
        sub: CPU_SUB,
        setting: "bc5038f7-23e0-4960-96da-33abaf5935ec",
        val: 100,
    },
];
pub static USB_PCIE_AC: [AcItem; 2] = [
    AcItem {
        sub: "2a737441-1930-4402-8d77-b2bebba308a3",
        setting: "48e6b7a6-50f5-4782-a5d4-53bb8f07e226",
        val: 0,
    },
    AcItem {
        sub: "501a4d13-42af-4429-9fd1-a8218c268e20",
        setting: "ee12f906-d277-404b-b6da-e5fa1a576df5",
        val: 0,
    },
];

// region text helpers
/// First 8-4-4-4-12 hex GUID in the text. powercfg output is parsed this way so it works in any language.
pub fn find_guid(text: &str) -> Option<String> {
    let b = text.as_bytes();
    let shape = [8usize, 4, 4, 4, 12];
    let total = 36;
    (0..b.len().saturating_sub(total - 1)).find_map(|i| {
        let mut pos = i;
        for (n, len) in shape.iter().enumerate() {
            if !b[pos..pos + len].iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            pos += len;
            if n < 4 {
                if b.get(pos) != Some(&b'-') {
                    return None;
                }
                pos += 1;
            }
        }
        Some(text[i..i + total].to_string())
    })
}

/// Name in parentheses after a GUID in `powercfg /list` output, e.g. "Ultimate Performance".
fn scheme_name(list: &str, guid: &str) -> String {
    let l = list.to_lowercase();
    let Some(i) = l.find(&guid.to_lowercase()) else {
        return String::new();
    };
    let rest = &list[i + guid.len()..];
    match (rest.find('('), rest.find(')')) {
        (Some(a), Some(b)) if b > a => rest[a + 1..b].to_string(),
        _ => String::new(),
    }
}

fn first_digit_after(text: &str, marker: &str) -> Option<u32> {
    let l = text.to_lowercase();
    let i = l.find(marker)? + marker.len();
    l[i..]
        .chars()
        .find(char::is_ascii_digit)
        .and_then(|c| c.to_digit(10))
}

/// True when a line starts with `key` and its next word is `val` (case-insensitive): bcdedit's "key   value" rows.
fn has_pair(text: &str, key: &str, val: &str) -> bool {
    text.lines().any(|l| {
        let mut w = l.split_whitespace();
        w.next().is_some_and(|k| k.eq_ignore_ascii_case(key))
            && w.next().is_some_and(|v| v.eq_ignore_ascii_case(val))
    })
}

/// Second word of the bcdedit row whose first word is `key`, e.g. "Yes" for "disabledynamictick  Yes".
fn bcd_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let mut w = l.split_whitespace();
        if w.next().is_some_and(|k| k.eq_ignore_ascii_case(key)) {
            w.next().map(str::to_string)
        } else {
            None
        }
    })
}

const BCD_TIMER: [&str; 3] = ["disabledynamictick", "useplatformclock", "useplatformtick"];

fn checked(sys: &dyn System, exe: &str, args: &[&str]) -> Result<String, String> {
    let out = sys.run(exe, args);
    if out.code == 0 {
        Ok(out.text)
    } else {
        Err(format!(
            "{exe} {} failed: {}",
            args.join(" "),
            out.text.trim()
        ))
    }
}

fn mma_state(sys: &dyn System) -> Result<Value, String> {
    const SCRIPT: &str = "$m=Get-MMAgent -ErrorAction Stop; [pscustomobject]@{MemoryCompression=[bool]$m.MemoryCompression;ApplicationPreLaunch=[bool]$m.ApplicationPreLaunch;PageCombining=[bool]$m.PageCombining} | ConvertTo-Json -Compress";
    let output = checked(
        sys,
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-Command", SCRIPT],
    )?;
    serde_json::from_str(&output).map_err(|e| format!("could not parse MMAgent state: {e}"))
}

fn mma_set(sys: &dyn System, feature: &str, enabled: bool) -> Result<(), String> {
    let operation = if enabled {
        "Enable-MMAgent"
    } else {
        "Disable-MMAgent"
    };
    let script = format!("{operation} -{feature} -ErrorAction Stop");
    checked(
        sys,
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-Command", &script],
    )
    .map(|_| ())
}

fn mma_features(feature: MmaFeature) -> &'static [(&'static str, &'static str)] {
    match feature {
        MmaFeature::MemoryCompression => &[("MemoryCompression", "MemoryCompression")],
        MmaFeature::AppPreLaunch => &[
            ("ApplicationPreLaunch", "ApplicationPreLaunch"),
            ("PageCombining", "PageCombining"),
        ],
    }
}

fn pause_time(seconds: u64) -> String {
    let (year, month, day, hour, minute, second) = super::civil(seconds);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn valid_pause_time(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 20
        && [4, 7, 10, 13, 16, 19]
            .iter()
            .zip(['-', '-', 'T', ':', ':', 'Z'])
            .all(|(i, ch)| bytes[*i] == ch as u8)
        && bytes
            .iter()
            .enumerate()
            .all(|(i, byte)| [4, 7, 10, 13, 16, 19].contains(&i) || byte.is_ascii_digit())
}

/// The log's enabled flag from `wevtutil gl`, or None when this Windows has no such log.
fn log_enabled(sys: &dyn System, log: &str) -> Option<bool> {
    let out = sys.run("wevtutil.exe", &["gl", log]);
    if out.code != 0 {
        return None;
    }
    out.text.lines().find_map(|l| {
        let l = l.trim().to_lowercase();
        l.strip_prefix("enabled:").map(|v| v.trim() == "true")
    })
}

fn reg_snapshot(sys: &dyn System, path: &str, name: &str) -> Value {
    match sys.reg_get(path, name) {
        Some(d) => json!({ "Exists": true, "Value": d.to_json(), "Type": d.type_name() }),
        None => json!({ "Exists": false, "Value": null, "Type": null }),
    }
}

fn reg_restore(sys: &dyn System, path: &str, name: &str, snap: &Value) -> Result<(), String> {
    if snap.get("Exists").and_then(Value::as_bool).unwrap_or(false) {
        let ty = snap.get("Type").and_then(Value::as_str).unwrap_or("DWord");
        let d = snap
            .get("Value")
            .and_then(|v| RegData::from_json(v, ty))
            .ok_or_else(|| format!("{path}\\{name}: saved value is unreadable"))?;
        sys.reg_set(path, name, &d)
    } else if sys.reg_get(path, name).is_some() {
        sys.reg_delete_value(path, name)
    } else {
        Ok(())
    }
}

fn active_scheme(sys: &dyn System) -> Option<String> {
    find_guid(&sys.run("powercfg", &["/getactivescheme"]).text)
}

fn get_ac(sys: &dyn System, sub: &str, setting: &str) -> Option<u32> {
    get_ac_in_scheme(sys, "SCHEME_CURRENT", sub, setting)
}

fn get_ac_in_scheme(sys: &dyn System, scheme: &str, sub: &str, setting: &str) -> Option<u32> {
    let result = sys.run("powercfg", &["/q", scheme, sub, setting]);
    if result.code != 0 {
        return None;
    }
    let out = result.text;
    let hex: Vec<u32> = out
        .split_whitespace()
        .filter_map(|w| {
            w.strip_prefix("0x")
                .filter(|h| h.len() == 8)
                .and_then(|h| u32::from_str_radix(h, 16).ok())
        })
        .collect();
    (hex.len() >= 2).then(|| hex[hex.len() - 2])
}

fn set_ac(
    sys: &dyn System,
    scheme: &str,
    items: &[(String, String, u32)],
) -> Result<Vec<Value>, String> {
    let mut old = Vec::new();
    for (sub, setting, val) in items {
        let cur = get_ac_in_scheme(sys, scheme, sub, setting)
            .ok_or_else(|| format!("could not read power setting {sub}/{setting}"))?;
        old.push(json!({ "Sub": sub, "Set": setting, "Val": cur }));
        checked(
            sys,
            "powercfg",
            &["/setacvalueindex", scheme, sub, setting, &val.to_string()],
        )?;
    }
    let active = active_scheme(sys).ok_or("could not read the active power plan")?;
    checked(sys, "powercfg", &["/setactive", &active])?;
    Ok(old)
}

fn fs_query(sys: &dyn System, kind: Fs) -> Result<String, String> {
    match kind {
        Fs::LastAccess => checked(sys, "fsutil", &["behavior", "query", "disablelastaccess"]),
        Fs::Trim => checked(sys, "fsutil", &["behavior", "query", "DisableDeleteNotify"]),
        Fs::Short8dot3 => checked(sys, "fsutil", &["8dot3name", "query"]),
    }
}

fn fs_set(sys: &dyn System, kind: Fs, v: u32) -> Result<(), String> {
    let v = v.to_string();
    match kind {
        Fs::LastAccess => checked(sys, "fsutil", &["behavior", "set", "disablelastaccess", &v]),
        Fs::Trim => checked(
            sys,
            "fsutil",
            &["behavior", "set", "DisableDeleteNotify", "NTFS", &v],
        ),
        Fs::Short8dot3 => checked(sys, "fsutil", &["8dot3name", "set", &v]),
    }
    .map(|_| ())
}

fn trim_enabled(query: &str) -> bool {
    query
        .lines()
        .any(|l| l.trim_start().starts_with("NTFS") && l.contains("= 0"))
}
// endregion

impl Special {
    pub fn describe(&self) -> String {
        match self {
            Special::Ultimate => "Switch the active power plan to Ultimate Performance (created if missing)".into(),
            Special::Hibernate => "powercfg /hibernate off (deletes hiberfil.sys)".into(),
            Special::Fsutil(Fs::LastAccess) => "fsutil behavior set disablelastaccess 1".into(),
            Special::Fsutil(Fs::Trim) => "fsutil behavior set DisableDeleteNotify 0 (TRIM on)".into(),
            Special::Fsutil(Fs::Short8dot3) => "fsutil 8dot3name set 1".into(),
            Special::MemoryAgent(MmaFeature::MemoryCompression) => "Disable MMAgent memory compression and restore its captured state on undo".into(),
            Special::MemoryAgent(MmaFeature::AppPreLaunch) => "Disable MMAgent app pre-launch and page combining, with exact state restoration".into(),
            Special::GameBarPop => "Redirect Game Bar launch protocols to Windows notification handling, saving the prior registry values".into(),
            Special::ThisPcFolders => "Show the standard user folders in This PC while saving and restoring their visibility values".into(),
            Special::WindowsUpdatePause => "Pause updates for 35 days and restore all six prior pause values on undo".into(),
            Special::PowerAc(items) => format!("Set {} power-plan value(s) on AC power with powercfg", items.len()),
            Special::BcdDynamicTick => "bcdedit /set disabledynamictick yes (restart needed; the current boot values are saved first)".into(),
            Special::BcdLegacyBootMenu => "bcdedit /set {default} bootmenupolicy legacy".into(),
            Special::Teredo => "netsh interface teredo set state disabled".into(),
            Special::Nagle => "Set TcpAckFrequency=1 and TCPNoDelay=1 on every active network interface (old values saved first)".into(),
            Special::SvcHostSplit => "Set SvcHostSplitDisable=1 on every service key (Xbox services excluded)".into(),
            Special::DropRegValue { path, name } => format!("Remove {path}\\{name} (the old value is saved for undo)"),
            Special::SettingsAiPage => "Hide the AI components Settings page while preserving the existing page visibility policy".into(),
            Special::SettingsHomePage => "Hide the Settings home page while preserving the existing page visibility policy".into(),
            Special::CreateKey { create, .. } => format!("Create registry key {create}"),
            Special::EventLogs(logs) => format!("Turn off {} diagnostic event log(s) with wevtutil", logs.len()),
            Special::ReservedStorage => "DISM: disable Reserved Storage".into(),
            Special::RemoveKeys { keys, .. } => format!("Export, then delete {} registry key(s); undo imports the backup", keys.len()),
            Special::KillProcs(p) => format!("End running process(es): {}", p.join(", ")),
        }
    }

    /// `None` means the script version had no check of its own, so the declarative part (or the undo record) decides.
    pub fn test(&self, ctx: &Ctx) -> Option<bool> {
        let sys = ctx.sys;
        match self {
            Special::Ultimate => {
                let guid = active_scheme(sys)?;
                Some(
                    scheme_name(&sys.run("powercfg", &["/list"]).text, &guid)
                        .to_lowercase()
                        .contains("ultimate"),
                )
            }
            Special::Hibernate => Some(matches!(
                sys.reg_get(POWER_KEY, "HibernateEnabled"),
                Some(RegData::Dword(0) | RegData::Qword(0))
            )),
            Special::Fsutil(Fs::LastAccess) => {
                let q = fs_query(sys, Fs::LastAccess).ok()?;
                Some(matches!(first_digit_after(&q, "="), Some(1 | 3)))
            }
            Special::Fsutil(Fs::Trim) => Some(trim_enabled(&fs_query(sys, Fs::Trim).ok()?)),
            Special::Fsutil(Fs::Short8dot3) => Some(matches!(
                sys.reg_get(FS_KEY, "NtfsDisable8dot3NameCreation"),
                Some(RegData::Dword(1))
            )),
            Special::MemoryAgent(feature) => {
                let current = mma_state(sys).ok()?;
                Some(
                    mma_features(*feature).iter().all(|(name, _)| {
                        current.get(*name).and_then(Value::as_bool) == Some(false)
                    }),
                )
            }
            Special::GameBarPop => Some(GAMEBAR_PROTOCOLS.iter().all(|proto| {
                let root = format!(r"HKCU:\Software\Classes\{proto}");
                let command = format!(r"{root}\shell\open\command");
                sys.reg_get(&root, "").as_ref() == Some(&RegData::Str(format!("URL:{proto}")))
                    && sys.reg_get(&root, "URL Protocol").as_ref()
                        == Some(&RegData::Str(String::new()))
                    && sys.reg_get(&root, "NoOpenWith").as_ref()
                        == Some(&RegData::Str(String::new()))
                    && sys.reg_get(&command, "").as_ref()
                        == Some(&RegData::Str("%SystemRoot%/System32/systray.exe".into()))
            })),
            Special::ThisPcFolders => Some(THISPC_FOLDER_IDS.iter().all(|id| {
                let path = format!(r"{THISPC_FOLDER_KEY}\{id}");
                matches!(
                    sys.reg_get(&path, "HiddenByDefault"),
                    Some(RegData::Dword(0))
                ) && sys.reg_get(&path, "HideIfEnabled").is_none()
            })),
            Special::WindowsUpdatePause => {
                let Some(RegData::Str(expiry)) =
                    sys.reg_get(UPDATE_PAUSE_KEY, "PauseUpdatesExpiryTime")
                else {
                    return Some(false);
                };
                Some(valid_pause_time(&expiry) && expiry > pause_time(super::now_secs()))
            }
            Special::PowerAc(items) => Some(
                items
                    .iter()
                    .all(|i| get_ac(sys, i.sub, i.setting) == Some(i.val)),
            ),
            Special::BcdDynamicTick => Some(has_pair(
                &sys.run("bcdedit", &["/enum", "{current}"]).text,
                "disabledynamictick",
                "yes",
            )),
            Special::BcdLegacyBootMenu => Some(has_pair(
                &sys.run("bcdedit", &["/enum", "{current}"]).text,
                "bootmenupolicy",
                "legacy",
            )),
            Special::SvcHostSplit => {
                let on = |n: &str| {
                    matches!(
                        sys.reg_get(&format!(r"{SVC_ROOT}\{n}"), "SvcHostSplitDisable"),
                        Some(RegData::Dword(1))
                    )
                };
                Some(on("Dnscache") && on("Schedule"))
            }
            Special::CreateKey { create, .. } => Some(sys.reg_key_exists(create)),
            Special::SettingsAiPage => {
                let Some(RegData::Str(value)) = sys.reg_get(AI_PAGE_KEY, "SettingsPageVisibility")
                else {
                    return Some(false);
                };
                Some(settings_page_hidden(&value, "aicomponents"))
            }
            Special::SettingsHomePage => {
                let Some(RegData::Str(value)) = sys.reg_get(AI_PAGE_KEY, "SettingsPageVisibility")
                else {
                    return Some(false);
                };
                Some(settings_page_hidden(&value, "home"))
            }
            Special::RemoveKeys { test, .. } => Some(test.iter().all(|k| !sys.reg_key_exists(k))),
            _ => None,
        }
    }

    /// Reads the originals of a port that changes many values, without changing anything. `None` for ports whose
    /// `apply` returns its own undo data.
    /// Registry-key snapshots also write their export files before the engine saves the undo record.
    pub fn snapshot(&self, ctx: &Ctx) -> Result<Option<Value>, String> {
        let sys = ctx.sys;
        Ok(match self {
            Special::Ultimate => {
                let previous = active_scheme(sys).ok_or("could not read the active power plan")?;
                let list = checked(sys, "powercfg", &["/list"])?;
                let existing = list
                    .lines()
                    .find(|l| l.to_lowercase().contains("ultimate"))
                    .and_then(find_guid);
                let created = existing.is_none();
                let target = existing.unwrap_or_else(|| {
                    let stamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos();
                    let h = format!("{:032x}", stamp ^ ((std::process::id() as u128) << 64));
                    format!(
                        "{}-{}-{}-{}-{}",
                        &h[..8],
                        &h[8..12],
                        &h[12..16],
                        &h[16..20],
                        &h[20..]
                    )
                });
                Some(
                    json!({ "Prev": previous, "Target": target, "Created": if created { Some(target.clone()) } else { None } }),
                )
            }
            Special::Fsutil(kind) => {
                let q = fs_query(sys, *kind)?;
                let prev = match kind {
                    Fs::LastAccess => first_digit_after(&q, "="),
                    Fs::Trim => q
                        .lines()
                        .find(|l| l.trim_start().starts_with("NTFS"))
                        .and_then(|l| first_digit_after(l, "=")),
                    Fs::Short8dot3 => {
                        first_digit_after(&q, "state").or_else(|| first_digit_after(&q, "value"))
                    }
                }
                .ok_or("could not read the original filesystem setting")?;
                Some(json!({ "Prev": prev }))
            }
            Special::MemoryAgent(feature) => {
                let current = mma_state(sys)?;
                let mut saved = serde_json::Map::new();
                for (name, _) in mma_features(*feature) {
                    let value = current
                        .get(*name)
                        .and_then(Value::as_bool)
                        .ok_or_else(|| format!("could not read MMAgent {name} state"))?;
                    saved.insert((*name).into(), Value::Bool(value));
                }
                Some(Value::Object(saved))
            }
            Special::GameBarPop => {
                let entries = GAMEBAR_PROTOCOLS
                    .iter()
                    .map(|proto| {
                        let root = format!(r"HKCU:\Software\Classes\{proto}");
                        let command = format!(r"{root}\shell\open\command");
                        json!({
                            "Protocol": proto,
                            "RootExisted": sys.reg_key_exists(&root),
                            "CommandExisted": sys.reg_key_exists(&command),
                            "RootDefault": reg_snapshot(sys, &root, ""),
                            "UrlProtocol": reg_snapshot(sys, &root, "URL Protocol"),
                            "NoOpenWith": reg_snapshot(sys, &root, "NoOpenWith"),
                            "CommandDefault": reg_snapshot(sys, &command, ""),
                        })
                    })
                    .collect::<Vec<_>>();
                Some(json!({ "Entries": entries }))
            }
            Special::ThisPcFolders => {
                let entries = THISPC_FOLDER_IDS
                    .iter()
                    .map(|id| {
                        let path = format!(r"{THISPC_FOLDER_KEY}\{id}");
                        json!({
                            "Id": id,
                            "KeyExisted": sys.reg_key_exists(&path),
                            "HideIfEnabled": reg_snapshot(sys, &path, "HideIfEnabled"),
                            "HiddenByDefault": reg_snapshot(sys, &path, "HiddenByDefault"),
                        })
                    })
                    .collect::<Vec<_>>();
                Some(json!({ "Entries": entries }))
            }
            Special::WindowsUpdatePause => {
                let mut saved = serde_json::Map::new();
                for name in UPDATE_PAUSE_VALUES {
                    saved.insert(name.into(), reg_snapshot(sys, UPDATE_PAUSE_KEY, name));
                }
                Some(Value::Object(saved))
            }
            Special::PowerAc(items) => {
                let scheme = active_scheme(sys).ok_or("could not read the active power plan")?;
                let mut old = Vec::new();
                for item in *items {
                    let value = get_ac_in_scheme(sys, &scheme, item.sub, item.setting).ok_or_else(
                        || format!("could not read power setting {}/{}", item.sub, item.setting),
                    )?;
                    old.push(json!({ "Sub": item.sub, "Set": item.setting, "Val": value }));
                }
                Some(json!({ "Scheme": scheme, "Values": old }))
            }
            Special::DropRegValue { path, name } => {
                let mut snap = reg_snapshot(sys, path, name);
                snap["Existed"] = snap["Exists"].clone();
                Some(snap)
            }
            Special::SettingsAiPage | Special::SettingsHomePage => {
                Some(reg_snapshot(sys, AI_PAGE_KEY, "SettingsPageVisibility"))
            }
            Special::CreateKey { create, extra, .. } => Some(json!({
                "Existed": sys.reg_key_exists(create),
                "Default": reg_snapshot(sys, create, ""),
                "Extra": extra
                    .iter()
                    .map(|k| json!({ "Key": k, "Existed": sys.reg_key_exists(k) }))
                    .collect::<Vec<_>>(),
            })),
            Special::Hibernate => {
                let enabled = match sys.reg_get(POWER_KEY, "HibernateEnabled") {
                    Some(RegData::Dword(value)) => value != 0,
                    Some(RegData::Qword(value)) => value != 0,
                    None => true,
                    _ => return Err("could not read the original hibernation state".into()),
                };
                Some(json!({ "Enabled": enabled }))
            }
            Special::BcdLegacyBootMenu => {
                let text = checked(sys, "bcdedit", &["/enum", "{default}"])?;
                Some(json!({ "Previous": bcd_value(&text, "bootmenupolicy") }))
            }
            Special::ReservedStorage => {
                let text = checked(
                    sys,
                    "dism.exe",
                    &["/Online", "/English", "/Get-ReservedStorageState"],
                )?;
                let state =
                    reserved_storage_state(&text).ok_or("could not read reserved storage state")?;
                if !["Enabled", "Disabled"]
                    .iter()
                    .any(|s| state.eq_ignore_ascii_case(s))
                {
                    return Err("unrecognized reserved storage state".into());
                }
                Some(json!({ "Previous": state }))
            }
            Special::Teredo => {
                let text = checked(sys, "netsh", &["interface", "teredo", "dump"])?;
                let line = text
                    .lines()
                    .map(str::trim)
                    .find(|l| l.starts_with("set state "))
                    .ok_or("could not read the original Teredo configuration")?;
                Some(json!({ "Command": line.split_whitespace().collect::<Vec<_>>() }))
            }
            Special::SvcHostSplit => {
                let names: Vec<_> = sys
                    .reg_subkeys(SVC_ROOT)
                    .into_iter()
                    .filter(|k| !k.contains("Xbl") && !k.contains("Xbox"))
                    .filter(|k| {
                        let p = format!(r"{SVC_ROOT}\{k}");
                        sys.reg_get(&p, "Start").is_some()
                            && sys.reg_get(&p, "SvcHostSplitDisable").is_none()
                    })
                    .collect();
                Some(json!(names))
            }
            Special::RemoveKeys { keys, tag, .. } => {
                let mut saved = Vec::new();
                for (i, key) in keys.iter().enumerate() {
                    if !sys.reg_key_exists(key) {
                        continue;
                    }
                    let file = ctx
                        .backups
                        .join(format!("{tag}-{}-{i}.reg", super::now_stamp()))
                        .to_string_lossy()
                        .to_string();
                    checked(sys, "reg.exe", &["export", key, &file, "/y"])?;
                    if !sys.file_exists(&file) {
                        return Err(format!("could not back up {key}"));
                    }
                    saved.push(json!({ "Key": key, "File": file }));
                }
                Some(json!(saved))
            }
            Special::Nagle => {
                let base = format!(r"{SVC_ROOT}\Tcpip\Parameters\Interfaces");
                let mut out = Vec::new();
                for k in sys.reg_subkeys(&base) {
                    let p = format!(r"{base}\{k}");
                    let has_ip = matches!(sys.reg_get(&p, "DhcpIPAddress"), Some(RegData::Str(s)) if !s.is_empty())
                        || matches!(sys.reg_get(&p, "IPAddress"), Some(RegData::Multi(m)) if m.iter().any(|s| !s.is_empty()))
                        || matches!(sys.reg_get(&p, "IPAddress"), Some(RegData::Str(s)) if !s.is_empty());
                    if has_ip {
                        out.push(json!({ "If": k, "TcpAckFrequency": reg_snapshot(sys, &p, "TcpAckFrequency"), "TCPNoDelay": reg_snapshot(sys, &p, "TCPNoDelay") }));
                    }
                }
                Some(Value::Array(out))
            }
            Special::BcdDynamicTick => {
                let text = checked(sys, "bcdedit", &["/enum", "{current}"])?;
                let mut m = serde_json::Map::new();
                for n in BCD_TIMER {
                    m.insert(
                        n.into(),
                        bcd_value(&text, n)
                            .map(Value::String)
                            .unwrap_or(Value::Null),
                    );
                }
                Some(Value::Object(m))
            }
            Special::EventLogs(logs) => {
                let mut m = serde_json::Map::new();
                for l in logs.iter() {
                    if let Some(on) = log_enabled(sys, l) {
                        m.insert(l.to_string(), Value::Bool(on));
                    }
                }
                Some(Value::Object(m))
            }
            _ => None,
        })
    }

    /// Applies a snapshot port with the originals the engine already saved.
    pub fn apply_snapshot(
        &self,
        ctx: &Ctx,
        snap: &Value,
        log: &mut dyn FnMut(&str),
    ) -> Result<(), String> {
        let sys = ctx.sys;
        match self {
            Special::Ultimate => {
                let target = snap["Target"].as_str().ok_or("This saved power-plan backup uses an older format. Undo this tweak before applying it again; its original backup was kept.")?;
                if snap["Created"].is_string() {
                    let list = checked(sys, "powercfg", &["/list"])?;
                    if !list.to_lowercase().contains(&target.to_lowercase()) {
                        checked(
                            sys,
                            "powercfg",
                            &[
                                "-duplicatescheme",
                                "e9a42b02-d5df-448d-aa00-03f14749eb61",
                                target,
                            ],
                        )?;
                    }
                }
                checked(sys, "powercfg", &["-setactive", target]).map(|_| ())
            }
            Special::MemoryAgent(feature) => {
                for (_, argument) in mma_features(*feature) {
                    mma_set(sys, argument, false)?;
                }
                Ok(())
            }
            Special::GameBarPop => {
                let entries = snap
                    .get("Entries")
                    .and_then(Value::as_array)
                    .ok_or("no saved Game Bar protocol state")?;
                if entries.len() != GAMEBAR_PROTOCOLS.len() {
                    return Err("saved Game Bar protocol state is incomplete".into());
                }
                for item in entries {
                    let proto = item
                        .get("Protocol")
                        .and_then(Value::as_str)
                        .ok_or("saved Game Bar protocol name is unreadable")?;
                    if !GAMEBAR_PROTOCOLS.contains(&proto) {
                        return Err("saved Game Bar protocol name is invalid".into());
                    }
                    let root = format!(r"HKCU:\Software\Classes\{proto}");
                    let command = format!(r"{root}\shell\open\command");
                    sys.reg_create_key(&root)?;
                    sys.reg_set(&root, "", &RegData::Str(format!("URL:{proto}")))?;
                    sys.reg_set(&root, "URL Protocol", &RegData::Str(String::new()))?;
                    sys.reg_set(&root, "NoOpenWith", &RegData::Str(String::new()))?;
                    sys.reg_create_key(&command)?;
                    sys.reg_set(
                        &command,
                        "",
                        &RegData::Str("%SystemRoot%/System32/systray.exe".into()),
                    )?;
                }
                Ok(())
            }
            Special::ThisPcFolders => {
                let entries = snap
                    .get("Entries")
                    .and_then(Value::as_array)
                    .ok_or("no saved This PC folder state")?;
                if entries.len() != THISPC_FOLDER_IDS.len() {
                    return Err("saved This PC folder state is incomplete".into());
                }
                for item in entries {
                    let id = item
                        .get("Id")
                        .and_then(Value::as_str)
                        .ok_or("saved This PC folder ID is unreadable")?;
                    if !THISPC_FOLDER_IDS.contains(&id) {
                        return Err("saved This PC folder ID is invalid".into());
                    }
                    let path = format!(r"{THISPC_FOLDER_KEY}\{id}");
                    sys.reg_create_key(&path)?;
                    sys.reg_delete_value(&path, "HideIfEnabled")?;
                    sys.reg_set(&path, "HiddenByDefault", &RegData::Dword(0))?;
                }
                Ok(())
            }
            Special::WindowsUpdatePause => {
                if UPDATE_PAUSE_VALUES
                    .iter()
                    .any(|name| snap.get(*name).is_none())
                {
                    return Err("saved Windows Update pause values are incomplete".into());
                }
                let now = super::now_secs();
                let start = pause_time(now);
                let end = pause_time(now + 35 * 24 * 60 * 60);
                for (index, name) in UPDATE_PAUSE_VALUES.iter().enumerate() {
                    let value = if index < 3 { &start } else { &end };
                    sys.reg_set(UPDATE_PAUSE_KEY, name, &RegData::Str(value.clone()))?;
                }
                Ok(())
            }
            Special::Fsutil(kind) => {
                fs_set(sys, *kind, if matches!(kind, Fs::Trim) { 0 } else { 1 })
            }
            Special::PowerAc(items) => {
                let want: Vec<_> = items
                    .iter()
                    .map(|i| (i.sub.to_string(), i.setting.to_string(), i.val))
                    .collect();
                set_ac(
                    sys,
                    snap["Scheme"].as_str().unwrap_or("SCHEME_CURRENT"),
                    &want,
                )
                .map(|_| ())
            }
            Special::SvcHostSplit => {
                for key in snap
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    sys.reg_set(
                        &format!(r"{SVC_ROOT}\{key}"),
                        "SvcHostSplitDisable",
                        &RegData::Dword(1),
                    )?;
                }
                Ok(())
            }
            Special::RemoveKeys { .. } => {
                for item in snap.as_array().into_iter().flatten() {
                    let key = item["Key"].as_str().ok_or("This saved registry backup uses an older format. Undo this tweak before applying it again; its original backup was kept.")?;
                    let file = item["File"]
                        .as_str()
                        .ok_or("missing registry backup path")?;
                    if !sys.file_exists(file) {
                        return Err(format!("registry backup is missing: {file}"));
                    }
                    sys.reg_delete_key(key)?;
                }
                Ok(())
            }
            Special::Nagle => {
                let base = format!(r"{SVC_ROOT}\Tcpip\Parameters\Interfaces");
                let mut n = 0;
                for i in snap.as_array().into_iter().flatten() {
                    let Some(k) = i.get("If").and_then(Value::as_str) else {
                        continue;
                    };
                    let p = format!(r"{base}\{k}");
                    sys.reg_set(&p, "TcpAckFrequency", &RegData::Dword(1))?;
                    sys.reg_set(&p, "TCPNoDelay", &RegData::Dword(1))?;
                    n += 1;
                }
                log(&format!("  {n} network interface(s) updated"));
                Ok(())
            }
            Special::BcdDynamicTick => {
                checked(sys, "bcdedit", &["/set", "disabledynamictick", "yes"])?;
                if snap.get("useplatformclock").is_some_and(|v| !v.is_null()) {
                    checked(sys, "bcdedit", &["/deletevalue", "useplatformclock"])?;
                }
                Ok(())
            }
            Special::EventLogs(_) => {
                for (l, _) in snap.as_object().into_iter().flatten() {
                    checked(sys, "wevtutil.exe", &["set-log", l, "/e:false"])?;
                }
                Ok(())
            }
            Special::SettingsAiPage => {
                apply_settings_page_hide_from_snap(sys, snap, "aicomponents")
            }
            Special::SettingsHomePage => apply_settings_page_hide_from_snap(sys, snap, "home"),
            other => other.apply(ctx, log).map(|_| ()),
        }
    }

    pub fn apply(&self, ctx: &Ctx, log: &mut dyn FnMut(&str)) -> Result<Value, String> {
        let sys = ctx.sys;
        match self {
            Special::Ultimate => {
                let snap = self.snapshot(ctx)?.ok_or("missing power-plan snapshot")?;
                self.apply_snapshot(ctx, &snap, log)?;
                Ok(snap)
            }
            Special::Hibernate => {
                checked(sys, "powercfg", &["/hibernate", "off"])?;
                Ok(Value::Null)
            }
            Special::Fsutil(kind) => {
                let q = fs_query(sys, *kind)?;
                let (prev, target) = match kind {
                    Fs::LastAccess => (first_digit_after(&q, "=").unwrap_or(2), 1),
                    Fs::Trim => (if trim_enabled(&q) { 0 } else { 1 }, 0),
                    Fs::Short8dot3 => (
                        first_digit_after(&q, "state")
                            .or_else(|| first_digit_after(&q, "value"))
                            .unwrap_or(2),
                        1,
                    ),
                };
                fs_set(sys, *kind, target)?;
                Ok(json!({ "Prev": prev }))
            }
            Special::MemoryAgent(_feature) => {
                let snap = self.snapshot(ctx)?.ok_or("missing MMAgent snapshot")?;
                self.apply_snapshot(ctx, &snap, log)?;
                Ok(snap)
            }
            Special::GameBarPop => {
                let snap = self
                    .snapshot(ctx)?
                    .ok_or("missing Game Bar protocol snapshot")?;
                self.apply_snapshot(ctx, &snap, log)?;
                Ok(snap)
            }
            Special::ThisPcFolders => {
                let snap = self
                    .snapshot(ctx)?
                    .ok_or("missing This PC folder snapshot")?;
                self.apply_snapshot(ctx, &snap, log)?;
                Ok(snap)
            }
            Special::WindowsUpdatePause => {
                let snap = self
                    .snapshot(ctx)?
                    .ok_or("missing Windows Update pause snapshot")?;
                self.apply_snapshot(ctx, &snap, log)?;
                Ok(snap)
            }
            Special::PowerAc(items) => {
                let _ = items;
                let snap = self
                    .snapshot(ctx)?
                    .ok_or("missing power-setting snapshot")?;
                self.apply_snapshot(ctx, &snap, log)?;
                Ok(snap)
            }
            Special::BcdDynamicTick | Special::Nagle | Special::EventLogs(_) => {
                let snap = self.snapshot(ctx)?.unwrap_or(Value::Null);
                self.apply_snapshot(ctx, &snap, log)?;
                Ok(snap)
            }
            Special::BcdLegacyBootMenu => {
                checked(
                    sys,
                    "bcdedit",
                    &["/set", "{default}", "bootmenupolicy", "legacy"],
                )?;
                Ok(Value::Null)
            }
            Special::Teredo => {
                checked(
                    sys,
                    "netsh",
                    &["interface", "teredo", "set", "state", "disabled"],
                )?;
                Ok(Value::Null)
            }
            Special::SvcHostSplit => {
                let mut done = Vec::new();
                for k in sys.reg_subkeys(SVC_ROOT) {
                    if k.contains("Xbl") || k.contains("Xbox") {
                        continue;
                    }
                    let p = format!(r"{SVC_ROOT}\{k}");
                    if sys.reg_get(&p, "Start").is_some()
                        && sys.reg_get(&p, "SvcHostSplitDisable").is_none()
                        && sys
                            .reg_set(&p, "SvcHostSplitDisable", &RegData::Dword(1))
                            .is_ok()
                    {
                        done.push(k);
                    }
                }
                log(&format!("  {} service key(s) updated", done.len()));
                Ok(json!(done))
            }
            Special::DropRegValue { path, name } => {
                let cur = sys.reg_get(path, name);
                if cur.is_some() {
                    sys.reg_delete_value(path, name)?;
                }
                Ok(match cur {
                    Some(d) => {
                        json!({ "Existed": true, "Value": d.to_json(), "Type": d.type_name() })
                    }
                    None => json!({ "Existed": false }),
                })
            }
            Special::SettingsAiPage | Special::SettingsHomePage => {
                let snap = self
                    .snapshot(ctx)?
                    .ok_or("missing SettingsPageVisibility snapshot")?;
                self.apply_snapshot(ctx, &snap, log)?;
                Ok(snap)
            }
            Special::CreateKey { create, extra, .. } => {
                sys.reg_create_key(create)?;
                // the classic-menu key needs an empty default value to take effect
                sys.reg_set(create, "", &RegData::Str(String::new()))?;
                for key in extra.iter() {
                    if !sys.reg_key_exists(key) {
                        sys.reg_create_key(key)?;
                        sys.reg_set(key, "", &RegData::Str(String::new()))?;
                    }
                }
                Ok(Value::Null)
            }
            Special::ReservedStorage => {
                checked(
                    sys,
                    "dism.exe",
                    &["/Online", "/Set-ReservedStorageState", "/State:Disabled"],
                )?;
                Ok(Value::Null)
            }
            Special::RemoveKeys { keys, tag, .. } => {
                let stamp = super::now_stamp();
                let mut files = Vec::new();
                for (i, k) in keys.iter().enumerate() {
                    if !sys.reg_key_exists(k) {
                        continue;
                    }
                    let file = ctx.backups.join(format!("{tag}-{stamp}-{}.reg", i + 1));
                    let f = file.to_string_lossy().to_string();
                    checked(sys, "reg.exe", &["export", k, &f, "/y"])?;
                    if sys.file_exists(&f) {
                        sys.reg_delete_key(k)?;
                        files.push(f);
                    } else {
                        log(&format!("  could not back up {k}, left untouched"));
                    }
                }
                Ok(json!(files))
            }
            Special::KillProcs(names) => {
                for n in names.iter() {
                    sys.run("taskkill", &["/F", "/IM", &format!("{n}.exe")]);
                }
                Ok(Value::Null)
            }
        }
    }

    /// Puts the saved originals back. An error means something was not restored; the engine then keeps the record.
    pub fn undo(&self, ctx: &Ctx, data: &Value, log: &mut dyn FnMut(&str)) -> Result<(), String> {
        let sys = ctx.sys;
        match self {
            Special::Ultimate => {
                if let Some(p) = data.get("Prev").and_then(Value::as_str) {
                    checked(sys, "powercfg", &["-setactive", p])?;
                }
                if let Some(c) = data.get("Created").and_then(Value::as_str) {
                    let list = checked(sys, "powercfg", &["/list"])?;
                    if list.to_lowercase().contains(&c.to_lowercase()) {
                        checked(sys, "powercfg", &["-delete", c])?;
                    }
                }
            }
            Special::Hibernate => {
                checked(
                    sys,
                    "powercfg",
                    &[
                        "/hibernate",
                        if data["Enabled"].as_bool() == Some(false) {
                            "off"
                        } else {
                            "on"
                        },
                    ],
                )?;
            }
            Special::MemoryAgent(feature) => {
                if !data.is_object() {
                    return Err("no saved MMAgent state".into());
                }
                for (name, argument) in mma_features(*feature) {
                    let enabled = data
                        .get(*name)
                        .and_then(Value::as_bool)
                        .ok_or_else(|| format!("saved MMAgent {name} state is unreadable"))?;
                    mma_set(sys, argument, enabled)?;
                }
            }
            Special::GameBarPop => {
                let entries = data
                    .get("Entries")
                    .and_then(Value::as_array)
                    .ok_or("no saved Game Bar protocol state")?;
                if entries.len() != GAMEBAR_PROTOCOLS.len() {
                    return Err("saved Game Bar protocol state is incomplete".into());
                }
                let mut failed = Vec::new();
                for item in entries {
                    let proto = item
                        .get("Protocol")
                        .and_then(Value::as_str)
                        .ok_or("saved Game Bar protocol name is unreadable")?;
                    if !GAMEBAR_PROTOCOLS.contains(&proto) {
                        return Err("saved Game Bar protocol name is invalid".into());
                    }
                    let root = format!(r"HKCU:\Software\Classes\{proto}");
                    let command = format!(r"{root}\shell\open\command");
                    for (path, name, key) in [
                        (&root, "", "RootDefault"),
                        (&root, "URL Protocol", "UrlProtocol"),
                        (&root, "NoOpenWith", "NoOpenWith"),
                        (&command, "", "CommandDefault"),
                    ] {
                        match item.get(key) {
                            Some(snap) => {
                                if let Err(e) = reg_restore(sys, path, name, snap) {
                                    failed.push(format!("{path}\\{name}: {e}"));
                                }
                            }
                            None => failed.push(format!("{path}\\{name}: saved value is missing")),
                        }
                    }
                    if item.get("CommandExisted").and_then(Value::as_bool) == Some(false)
                        && let Err(e) = sys.reg_delete_key(&command)
                    {
                        failed.push(format!("{command}: {e}"));
                    }
                    if item.get("RootExisted").and_then(Value::as_bool) == Some(false)
                        && let Err(e) = sys.reg_delete_key(&root)
                    {
                        failed.push(format!("{root}: {e}"));
                    }
                }
                if !failed.is_empty() {
                    return Err(failed.join("; "));
                }
            }
            Special::ThisPcFolders => {
                let entries = data
                    .get("Entries")
                    .and_then(Value::as_array)
                    .ok_or("no saved This PC folder state")?;
                if entries.len() != THISPC_FOLDER_IDS.len() {
                    return Err("saved This PC folder state is incomplete".into());
                }
                let mut failed = Vec::new();
                for item in entries {
                    let id = item
                        .get("Id")
                        .and_then(Value::as_str)
                        .ok_or("saved This PC folder ID is unreadable")?;
                    if !THISPC_FOLDER_IDS.contains(&id) {
                        return Err("saved This PC folder ID is invalid".into());
                    }
                    let path = format!(r"{THISPC_FOLDER_KEY}\{id}");
                    if !sys.reg_key_exists(&path)
                        && item.get("KeyExisted").and_then(Value::as_bool) == Some(false)
                    {
                        continue;
                    }
                    for name in ["HideIfEnabled", "HiddenByDefault"] {
                        match item.get(name) {
                            Some(snap) => {
                                if let Err(e) = reg_restore(sys, &path, name, snap) {
                                    failed.push(format!("{path}\\{name}: {e}"));
                                }
                            }
                            None => failed.push(format!("{path}\\{name}: saved value is missing")),
                        }
                    }
                    if item.get("KeyExisted").and_then(Value::as_bool) == Some(false)
                        && let Err(e) = sys.reg_delete_key(&path)
                    {
                        failed.push(format!("{path}: {e}"));
                    }
                }
                if !failed.is_empty() {
                    return Err(failed.join("; "));
                }
            }
            Special::WindowsUpdatePause => {
                if !data.is_object()
                    || UPDATE_PAUSE_VALUES
                        .iter()
                        .any(|name| data.get(*name).is_none())
                {
                    return Err("saved Windows Update pause values are incomplete".into());
                }
                let mut failed = Vec::new();
                for name in UPDATE_PAUSE_VALUES {
                    if let Err(e) = reg_restore(sys, UPDATE_PAUSE_KEY, name, &data[name]) {
                        failed.push(format!("{UPDATE_PAUSE_KEY}\\{name}: {e}"));
                    }
                }
                if !failed.is_empty() {
                    return Err(failed.join("; "));
                }
            }
            Special::Fsutil(kind) => {
                let prev = data.get("Prev").and_then(Value::as_u64).unwrap_or(2) as u32;
                fs_set(sys, *kind, prev)?;
            }
            Special::PowerAc(_) => {
                let old: Vec<(String, String, u32)> = data
                    .get("Values")
                    .unwrap_or(data)
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|o| {
                                Some((
                                    o.get("Sub")?.as_str()?.to_string(),
                                    o.get("Set")?.as_str()?.to_string(),
                                    o.get("Val")?.as_u64()? as u32,
                                ))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if !old.is_empty() {
                    set_ac(
                        sys,
                        data["Scheme"].as_str().unwrap_or("SCHEME_CURRENT"),
                        &old,
                    )?;
                }
            }
            Special::BcdDynamicTick => {
                if let Some(had) = data.get("HadPlatformClock") {
                    // record from v2.13.5 or older, which kept only this flag
                    checked(sys, "bcdedit", &["/deletevalue", "disabledynamictick"])?;
                    if had.as_bool().unwrap_or(false) {
                        checked(sys, "bcdedit", &["/set", "useplatformclock", "yes"])?;
                    }
                    return Ok(());
                }
                if !data.is_object() {
                    return Err("no saved boot values".into());
                }
                let now = checked(sys, "bcdedit", &["/enum", "{current}"])?;
                for n in BCD_TIMER {
                    let cur = bcd_value(&now, n);
                    match data.get(n).and_then(Value::as_str) {
                        Some(old) if cur.as_deref() != Some(old) => {
                            checked(sys, "bcdedit", &["/set", n, old])?;
                        }
                        None if cur.is_some() => {
                            checked(sys, "bcdedit", &["/deletevalue", n])?;
                        }
                        _ => {}
                    }
                }
            }
            Special::BcdLegacyBootMenu => {
                let Some(old) = data.get("Previous") else {
                    return Err("no saved boot menu policy".into());
                };
                match old.as_str() {
                    Some(value) => {
                        checked(
                            sys,
                            "bcdedit",
                            &["/set", "{default}", "bootmenupolicy", value],
                        )?;
                    }
                    None => {
                        let now = checked(sys, "bcdedit", &["/enum", "{default}"])?;
                        if bcd_value(&now, "bootmenupolicy").is_some() {
                            checked(
                                sys,
                                "bcdedit",
                                &["/deletevalue", "{default}", "bootmenupolicy"],
                            )?;
                        }
                    }
                }
            }
            Special::Teredo => {
                if let Some(command) = data["Command"].as_array() {
                    let mut args = vec!["interface", "teredo"];
                    for arg in command {
                        args.push(arg.as_str().ok_or("invalid saved Teredo command")?);
                    }
                    if args.get(2..4) != Some(&["set", "state"][..]) {
                        return Err("invalid saved Teredo command".into());
                    }
                    checked(sys, "netsh", &args)?;
                } else {
                    checked(
                        sys,
                        "netsh",
                        &["interface", "teredo", "set", "state", "default"],
                    )?;
                }
            }
            Special::Nagle => {
                let base = format!(r"{SVC_ROOT}\Tcpip\Parameters\Interfaces");
                let mut bad = Vec::new();
                for i in data.as_array().into_iter().flatten() {
                    if let Some(k) = i.as_str() {
                        // record from v2.13.5 or older: only the interface name was kept, and both values were deleted
                        let p = format!(r"{base}\{k}");
                        sys.reg_delete_value(&p, "TcpAckFrequency")?;
                        sys.reg_delete_value(&p, "TCPNoDelay")?;
                        continue;
                    }
                    let Some(k) = i.get("If").and_then(Value::as_str) else {
                        continue;
                    };
                    let p = format!(r"{base}\{k}");
                    for n in ["TcpAckFrequency", "TCPNoDelay"] {
                        if let Some(snap) = i.get(n)
                            && let Err(e) = reg_restore(sys, &p, n, snap)
                        {
                            bad.push(format!("{p}\\{n}: {e}"));
                        }
                    }
                }
                if !bad.is_empty() {
                    return Err(format!("could not restore {}", bad.join("; ")));
                }
            }
            Special::SvcHostSplit => {
                for n in data
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    sys.reg_delete_value(&format!(r"{SVC_ROOT}\{n}"), "SvcHostSplitDisable")?;
                }
            }
            Special::DropRegValue { path, name } => {
                if data.get("Existed").is_none() {
                    return Err("no saved registry value".into());
                }
                if data
                    .get("Existed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    let ty = data.get("Type").and_then(Value::as_str).unwrap_or("String");
                    let d = data
                        .get("Value")
                        .and_then(|v| RegData::from_json(v, ty))
                        .ok_or_else(|| format!("{path}\\{name}: saved value is unreadable"))?;
                    if let Err(e) = sys.reg_set(path, name, &d) {
                        log(&format!("  restore failed {path}\\{name}: {e}"));
                        return Err(e);
                    }
                } else {
                    sys.reg_delete_value(path, name)?;
                }
            }
            Special::SettingsAiPage | Special::SettingsHomePage => {
                if data.get("Exists").is_none() {
                    return Err("no saved SettingsPageVisibility value".into());
                }
                reg_restore(sys, AI_PAGE_KEY, "SettingsPageVisibility", data)?;
            }
            Special::CreateKey {
                create,
                remove,
                extra,
            } => {
                // records made before `extra` existed carry no "Extra" list, so those keys are left alone
                for saved in data["Extra"].as_array().into_iter().flatten() {
                    let key = saved["Key"].as_str().unwrap_or_default();
                    if saved["Existed"].as_bool() == Some(false) && extra.contains(&key) {
                        sys.reg_delete_key(key)?;
                    }
                }
                if let Some(existed) = data["Existed"].as_bool() {
                    if existed {
                        reg_restore(sys, create, "", &data["Default"])?;
                    } else {
                        sys.reg_delete_key(create)?;
                    }
                } else {
                    sys.reg_delete_key(remove)?;
                }
            }
            Special::EventLogs(logs) => {
                let mut bad = Vec::new();
                let pairs: Vec<(String, bool)> = match data.as_object() {
                    Some(m) => m
                        .iter()
                        .map(|(k, v)| (k.clone(), v.as_bool().unwrap_or(true)))
                        .collect(),
                    // records from v2.13.5 or older saved nothing; those versions always turned the logs back on
                    None => logs
                        .iter()
                        .filter(|l| log_enabled(sys, l).is_some())
                        .map(|l| (l.to_string(), true))
                        .collect(),
                };
                for (l, on) in pairs {
                    if let Err(e) = checked(
                        sys,
                        "wevtutil.exe",
                        &["set-log", &l, if on { "/e:true" } else { "/e:false" }],
                    ) {
                        bad.push(e);
                    }
                }
                if !bad.is_empty() {
                    return Err(bad.join("; "));
                }
            }
            Special::ReservedStorage => {
                let previous = data
                    .get("Previous")
                    .and_then(Value::as_str)
                    .ok_or("no saved reserved storage state")?;
                let state = if previous.eq_ignore_ascii_case("Enabled") {
                    "Enabled"
                } else if previous.eq_ignore_ascii_case("Disabled") {
                    "Disabled"
                } else {
                    return Err("invalid saved reserved storage state".into());
                };
                if state == "Disabled" {
                    return Ok(());
                }
                checked(
                    sys,
                    "dism.exe",
                    &[
                        "/Online",
                        "/Set-ReservedStorageState",
                        &format!("/State:{state}"),
                    ],
                )?;
            }
            Special::RemoveKeys { .. } => {
                for item in data.as_array().into_iter().flatten() {
                    let f = item
                        .as_str()
                        .or_else(|| item["File"].as_str())
                        .ok_or("invalid registry backup record")?;
                    if sys.file_exists(f) {
                        checked(sys, "reg.exe", &["import", f])?;
                    } else {
                        return Err(format!("registry backup is missing: {f}"));
                    }
                }
            }
            Special::KillProcs(_) => {}
        }
        Ok(())
    }
}

/// Maps a PowerShell tweak id to its Rust port. Ids missing here and still holding a script are not ported.
pub fn special_for(id: &str) -> Option<Special> {
    const SHARE: &str = r"HKEY_CLASSES_ROOT\*\shellex\ContextMenuHandlers\ModernSharing";
    const ACCESS: [&str; 6] = [
        r"HKEY_CLASSES_ROOT\*\shellex\ContextMenuHandlers\Sharing",
        r"HKEY_CLASSES_ROOT\Directory\Background\shellex\ContextMenuHandlers\Sharing",
        r"HKEY_CLASSES_ROOT\Directory\shellex\ContextMenuHandlers\Sharing",
        r"HKEY_CLASSES_ROOT\Drive\shellex\ContextMenuHandlers\Sharing",
        r"HKEY_CLASSES_ROOT\LibraryFolder\background\shellex\ContextMenuHandlers\Sharing",
        r"HKEY_CLASSES_ROOT\UserLibraryFolder\shellex\ContextMenuHandlers\Sharing",
    ];
    static SHARE_KEYS: [&str; 1] = [SHARE];
    static ACCESS_KEYS: [&str; 6] = ACCESS;
    static ACCESS_TEST: [&str; 3] = [ACCESS[0], ACCESS[2], ACCESS[3]];
    static LIB_KEYS: [&str; 2] = [
        r"HKEY_CLASSES_ROOT\Folder\ShellEx\ContextMenuHandlers\Library Location",
        r"HKEY_LOCAL_MACHINE\SOFTWARE\Classes\Folder\ShellEx\ContextMenuHandlers\Library Location",
    ];
    static LIB_TEST: [&str; 1] = [LIB_KEYS[1]];
    static THISPC_KEYS: [&str; 5] = [
        concat!(
            r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\MyComputer\NameSpace",
            r"\{0DB7E03F-FC29-4DC6-9020-FF41B59E513A}"
        ),
        concat!(
            r"HKEY_LOCAL_MACHINE\SOFTWARE\Wow6432Node\Microsoft\Windows\CurrentVersion\Explorer\MyComputer\NameSpace",
            r"\{0DB7E03F-FC29-4DC6-9020-FF41B59E513A}"
        ),
        concat!(
            r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\MyComputer\NameSpace",
            r"\{3dfdf296-dbec-4fb4-81d1-6a3438bcf4de}"
        ),
        concat!(
            r"HKEY_LOCAL_MACHINE\SOFTWARE\Wow6432Node\Microsoft\Windows\CurrentVersion\Explorer\MyComputer\NameSpace",
            r"\{3dfdf296-dbec-4fb4-81d1-6a3438bcf4de}"
        ),
        r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\Desktop\NameSpace\DelegateFolders\{F5FB2C77-0E2F-4A16-A381-3E560C68BC83}",
    ];
    static THISPC_TEST: [&str; 2] = [THISPC_KEYS[2], THISPC_KEYS[4]];
    static OOBE_KEYS: [&str; 2] = [
        r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\WindowsUpdate\Orchestrator\UScheduler_Oobe\OutlookUpdate",
        r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\WindowsUpdate\Orchestrator\UScheduler_Oobe\DevHomeUpdate",
    ];
    static SLEEP_LOGS: [&str; 3] = [
        "Microsoft-Windows-SleepStudy/Diagnostic",
        "Microsoft-Windows-Kernel-Processor-Power/Diagnostic",
        "Microsoft-Windows-UserModePowerService/Diagnostic",
    ];
    static WIDGET_PROCS: [&str; 3] = ["Widgets", "WidgetService", "Win32Bridge.Server"];
    Some(match id {
        "perf-ultimate" => Special::Ultimate,
        "perf-hibernate" => Special::Hibernate,
        "perf-ntfs" => Special::Fsutil(Fs::LastAccess),
        "perf-trimon" => Special::Fsutil(Fs::Trim),
        "perf-8dot3" => Special::Fsutil(Fs::Short8dot3),
        "perf-memcompress" => Special::MemoryAgent(MmaFeature::MemoryCompression),
        "perf-mmagent" => Special::MemoryAgent(MmaFeature::AppPreLaunch),
        "game-barpop" => Special::GameBarPop,
        "ui-thispc-folders" => Special::ThisPcFolders,
        "wu-pause" => Special::WindowsUpdatePause,
        "perf-cpupower" => Special::PowerAc(&CPU_AC),
        "perf-usbpcie" => Special::PowerAc(&USB_PCIE_AC),
        "perf-timer" => Special::BcdDynamicTick,
        "ui-legacyboot" => Special::BcdLegacyBootMenu,
        "net-teredo" => Special::Teredo,
        "net-nagle" => Special::Nagle,
        "perf-svchostsplit" => Special::SvcHostSplit,
        "priv-feedback" => Special::DropRegValue {
            path: r"HKCU:\Software\Microsoft\Siuf\Rules",
            name: "PeriodInNanoSeconds",
        },
        "ai-settingspage" => Special::SettingsAiPage,
        "ui-settingshome" => Special::SettingsHomePage,
        "ui-classicmenu" => Special::CreateKey {
            create: r"HKCU:\Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\InprocServer32",
            remove: r"HKCU:\Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}",
            // newer Windows 11 builds also need this registration (WinUtil 26.12, Win11Debloat 2026.12)
            extra: &[r"HKCU:\Software\Classes\CLSID\{51668040-5e31-4023-bbe3-149163bd80f1}\InprocServer32"],
        },
        "ui-netwizard" => Special::CreateKey {
            create: r"HKLM:\SYSTEM\CurrentControlSet\Control\Network\NewNetworkWindowOff",
            remove: r"HKLM:\SYSTEM\CurrentControlSet\Control\Network\NewNetworkWindowOff",
            extra: &[],
        },
        "perf-sleepstudy" => Special::EventLogs(&SLEEP_LOGS),
        "sto-reserved" => Special::ReservedStorage,
        "ui-ctx-share" => Special::RemoveKeys {
            keys: &SHARE_KEYS,
            test: &SHARE_KEYS,
            tag: "ctx-share",
        },
        "ui-ctx-giveaccess" => Special::RemoveKeys {
            keys: &ACCESS_KEYS,
            test: &ACCESS_TEST,
            tag: "ctx-giveaccess",
        },
        "ui-ctx-library" => Special::RemoveKeys {
            keys: &LIB_KEYS,
            test: &LIB_TEST,
            tag: "ctx-library",
        },
        "ui-thispc-clean" => Special::RemoveKeys {
            keys: &THISPC_KEYS,
            test: &THISPC_TEST,
            tag: "thispc",
        },
        "debloat-oobeapps" => Special::RemoveKeys {
            keys: &OOBE_KEYS,
            test: &OOBE_KEYS,
            tag: "oobe",
        },
        "debloat-widgets" => Special::KillProcs(&WIDGET_PROCS),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::opti::backend::fake::FakeSystem;
    use std::path::{Path, PathBuf};

    fn ctx<'a>(sys: &'a FakeSystem, dir: &'a Path) -> Ctx<'a> {
        Ctx { sys, backups: dir }
    }

    #[test]
    fn guid_and_scheme_name_parse_in_any_language() {
        let out = "Power Scheme GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Balanced)";
        assert_eq!(
            find_guid(out).as_deref(),
            Some("381b4222-f694-41f0-9685-ff5bb260df2e")
        );
        assert_eq!(
            scheme_name(out, "381b4222-f694-41f0-9685-ff5bb260df2e"),
            "Balanced"
        );
        assert_eq!(find_guid("no guid here"), None);
    }

    #[test]
    fn ultimate_plan_is_created_activated_and_undone() {
        let sys = FakeSystem::default();
        sys.answer(
            "powercfg /getactivescheme",
            "GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Balanced)",
        );
        sys.answer(
            "powercfg /list",
            "GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Balanced) *",
        );
        sys.answer(
            "powercfg -duplicatescheme",
            "GUID: 11111111-2222-3333-4444-555555555555  (Ultimate Performance)",
        );
        let dir = PathBuf::new();
        let c = ctx(&sys, &dir);
        let data = Special::Ultimate.apply(&c, &mut |_| {}).unwrap();
        let target = data["Target"].as_str().unwrap();
        assert!(sys.ran(&format!("powercfg -setactive {target}")));
        assert_eq!(data["Prev"], "381b4222-f694-41f0-9685-ff5bb260df2e");
        sys.answer(
            "powercfg /list",
            &format!("GUID: {target} (Ultimate Performance)"),
        );
        Special::Ultimate.undo(&c, &data, &mut |_| {}).unwrap();
        assert!(sys.ran("powercfg -setactive 381b4222-f694-41f0-9685-ff5bb260df2e"));
        assert!(sys.ran(&format!("powercfg -delete {target}")));
    }

    #[test]
    fn ac_values_use_the_second_to_last_hex_value() {
        let sys = FakeSystem::default();
        sys.answer("powercfg /q", "Current AC Power Setting Index: 0x00000005\nCurrent DC Power Setting Index: 0x00000000");
        assert_eq!(get_ac(&sys, "a", "b"), Some(5));
    }

    #[test]
    fn fsutil_remembers_and_restores_the_previous_value() {
        let sys = FakeSystem::default();
        sys.answer(
            "fsutil behavior query disablelastaccess",
            "DisableLastAccess = 2  (System Managed, Enabled)",
        );
        let dir = PathBuf::new();
        let c = ctx(&sys, &dir);
        let s = Special::Fsutil(Fs::LastAccess);
        let data = s.apply(&c, &mut |_| {}).unwrap();
        assert_eq!(data["Prev"], 2);
        assert!(sys.ran("fsutil behavior set disablelastaccess 1"));
        s.undo(&c, &data, &mut |_| {}).unwrap();
        assert!(sys.ran("fsutil behavior set disablelastaccess 2"));
    }

    #[test]
    fn trim_check_reads_the_ntfs_line() {
        assert!(trim_enabled(
            "NTFS DisableDeleteNotify = 0  (Disabled)\nReFS DisableDeleteNotify = 1"
        ));
        assert!(!trim_enabled("NTFS DisableDeleteNotify = 1  (Enabled)"));
    }

    #[test]
    fn remove_keys_backs_up_before_deleting_and_undo_imports() {
        let sys = FakeSystem::default();
        let key = r"HKEY_CLASSES_ROOT\*\shellex\ContextMenuHandlers\ModernSharing";
        sys.reg_create_key(key).unwrap();
        let dir = PathBuf::from(r"C:\backups");
        let c = ctx(&sys, &dir);
        let s = special_for("ui-ctx-share").unwrap();
        assert_eq!(s.test(&c), Some(false));
        let data = s.apply(&c, &mut |_| {}).unwrap();
        assert!(sys.ran("reg.exe export"));
        assert_eq!(s.test(&c), Some(true));
        s.undo(&c, &data, &mut |_| {}).unwrap();
        assert!(sys.ran("reg.exe import"));
    }

    #[test]
    fn nagle_touches_only_interfaces_with_an_address() {
        let sys = FakeSystem::default();
        let base = r"HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces";
        sys.put(
            &format!(r"{base}\{{A}}"),
            "DhcpIPAddress",
            RegData::Str("192.168.1.5".into()),
        );
        sys.put(
            &format!(r"{base}\{{B}}"),
            "DhcpIPAddress",
            RegData::Str(String::new()),
        );
        let dir = PathBuf::new();
        let c = ctx(&sys, &dir);
        let data = Special::Nagle.apply(&c, &mut |_| {}).unwrap();
        assert_eq!(data.as_array().unwrap().len(), 1);
        assert_eq!(data[0]["If"], "{a}");
        assert_eq!(
            sys.reg_get(&format!(r"{base}\{{A}}"), "TCPNoDelay"),
            Some(RegData::Dword(1))
        );
        assert_eq!(sys.reg_get(&format!(r"{base}\{{B}}"), "TCPNoDelay"), None);
    }

    #[test]
    fn nagle_undo_restores_a_pre_existing_value_instead_of_deleting_it() {
        let sys = FakeSystem::default();
        let base = r"HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces";
        let a = format!(r"{base}\{{A}}");
        sys.put(&a, "DhcpIPAddress", RegData::Str("192.168.1.5".into()));
        sys.put(&a, "TcpAckFrequency", RegData::Dword(2));
        let dir = PathBuf::new();
        let c = ctx(&sys, &dir);
        let snap = Special::Nagle.snapshot(&c).unwrap().unwrap();
        Special::Nagle
            .apply_snapshot(&c, &snap, &mut |_| {})
            .unwrap();
        assert_eq!(sys.reg_get(&a, "TcpAckFrequency"), Some(RegData::Dword(1)));
        // through JSON, like a record read back from state.json
        let saved: Value = serde_json::from_str(&snap.to_string()).unwrap();
        Special::Nagle.undo(&c, &saved, &mut |_| {}).unwrap();
        assert_eq!(sys.reg_get(&a, "TcpAckFrequency"), Some(RegData::Dword(2)));
        assert_eq!(sys.reg_get(&a, "TCPNoDelay"), None);
    }

    #[test]
    fn boot_timer_undo_puts_back_the_exact_entries() {
        let sys = FakeSystem::default();
        sys.answer(
            "bcdedit /enum",
            "identifier  {current}\nuseplatformclock        Yes\nuseplatformtick         No",
        );
        let dir = PathBuf::new();
        let c = ctx(&sys, &dir);
        let snap = Special::BcdDynamicTick.snapshot(&c).unwrap().unwrap();
        assert_eq!(snap["useplatformclock"], "Yes");
        assert!(snap["disabledynamictick"].is_null());
        Special::BcdDynamicTick
            .apply_snapshot(&c, &snap, &mut |_| {})
            .unwrap();
        assert!(
            sys.ran("bcdedit /set disabledynamictick yes")
                && sys.ran("bcdedit /deletevalue useplatformclock")
        );
        sys.answer(
            "bcdedit /enum",
            "identifier  {current}\ndisabledynamictick      Yes\nuseplatformtick         No",
        );
        sys.commands.borrow_mut().clear();
        Special::BcdDynamicTick
            .undo(&c, &snap, &mut |_| {})
            .unwrap();
        assert!(sys.ran("bcdedit /deletevalue disabledynamictick"));
        assert!(sys.ran("bcdedit /set useplatformclock Yes"));
        assert!(
            !sys.ran("useplatformtick"),
            "an unchanged entry was touched"
        );
    }

    #[test]
    fn event_log_undo_restores_each_state_and_reports_failure() {
        let sys = FakeSystem::default();
        sys.answer(
            "wevtutil.exe gl Microsoft-Windows-SleepStudy",
            "name: x\nenabled: false\n",
        );
        sys.answer(
            "wevtutil.exe gl Microsoft-Windows-Kernel-Processor-Power",
            "name: y\nenabled: true\n",
        );
        let dir = PathBuf::new();
        let c = ctx(&sys, &dir);
        let s = special_for("perf-sleepstudy").unwrap();
        let snap = s.snapshot(&c).unwrap().unwrap();
        s.undo(&c, &snap, &mut |_| {}).unwrap();
        assert!(sys.ran("wevtutil.exe set-log Microsoft-Windows-SleepStudy/Diagnostic /e:false"));
        assert!(sys.ran(
            "wevtutil.exe set-log Microsoft-Windows-Kernel-Processor-Power/Diagnostic /e:true"
        ));
        sys.fail.borrow_mut().insert("wevtutil.exe set-log".into());
        assert!(s.undo(&c, &snap, &mut |_| {}).is_err());
    }

    #[test]
    fn every_special_has_a_description() {
        assert!(
            special_for("perf-fth").is_none(),
            "the FTH list reset cannot be undone and is gone"
        );
        for id in [
            "perf-ultimate",
            "perf-timer",
            "ui-classicmenu",
            "net-nagle",
            "debloat-widgets",
        ] {
            assert!(!special_for(id).unwrap().describe().is_empty());
        }
    }

    #[test]
    fn ai_settings_page_policy_appends_and_restores_exact_visibility_value() {
        let sys = FakeSystem::default();
        sys.put(
            AI_PAGE_KEY,
            "SettingsPageVisibility",
            RegData::Str("hide:display;about".into()),
        );
        let c = ctx(&sys, Path::new(""));
        let special = special_for("ai-settingspage").unwrap();
        let snap = special.snapshot(&c).unwrap().unwrap();
        special.apply_snapshot(&c, &snap, &mut |_| {}).unwrap();
        assert_eq!(
            sys.reg_get(AI_PAGE_KEY, "SettingsPageVisibility"),
            Some(RegData::Str("hide:display;about;aicomponents".into()))
        );
        assert_eq!(special.test(&c), Some(true));
        special.undo(&c, &snap, &mut |_| {}).unwrap();
        assert_eq!(
            sys.reg_get(AI_PAGE_KEY, "SettingsPageVisibility"),
            Some(RegData::Str("hide:display;about".into()))
        );
    }

    #[test]
    fn ai_settings_page_policy_preserves_existing_hide_and_refuses_show_only() {
        let sys = FakeSystem::default();
        let c = ctx(&sys, Path::new(""));
        let special = special_for("ai-settingspage").unwrap();
        sys.put(
            AI_PAGE_KEY,
            "SettingsPageVisibility",
            RegData::Str("hide:AIComponents;display".into()),
        );
        let snap = special.snapshot(&c).unwrap().unwrap();
        special.apply_snapshot(&c, &snap, &mut |_| {}).unwrap();
        assert_eq!(
            sys.reg_get(AI_PAGE_KEY, "SettingsPageVisibility"),
            Some(RegData::Str("hide:AIComponents;display".into()))
        );

        sys.put(
            AI_PAGE_KEY,
            "SettingsPageVisibility",
            RegData::Str("showonly:display".into()),
        );
        let snap = special.snapshot(&c).unwrap().unwrap();
        let error = special.apply_snapshot(&c, &snap, &mut |_| {}).unwrap_err();
        assert!(error.contains("show-only mode"));
        assert_eq!(
            sys.reg_get(AI_PAGE_KEY, "SettingsPageVisibility"),
            Some(RegData::Str("showonly:display".into()))
        );
    }

    #[test]
    fn ai_settings_page_restore_rejects_missing_snapshot() {
        let sys = FakeSystem::default();
        let c = ctx(&sys, Path::new(""));
        assert!(
            special_for("ai-settingspage")
                .unwrap()
                .undo(&c, &Value::Null, &mut |_| {})
                .is_err()
        );
    }

    #[test]
    fn mmagent_tweaks_capture_and_restore_only_their_original_features() {
        let sys = FakeSystem::default();
        sys.answer(
            "powershell.exe -NoProfile -NonInteractive -Command",
            r#"{"MemoryCompression":true,"ApplicationPreLaunch":true,"PageCombining":false}"#,
        );
        let c = ctx(&sys, Path::new(""));
        let compression = special_for("perf-memcompress").unwrap();
        let snap = compression.snapshot(&c).unwrap().unwrap();
        assert_eq!(snap, json!({"MemoryCompression": true}));
        compression.apply_snapshot(&c, &snap, &mut |_| {}).unwrap();
        assert!(sys.ran("Disable-MMAgent -MemoryCompression"));
        compression.undo(&c, &snap, &mut |_| {}).unwrap();
        assert!(sys.ran("Enable-MMAgent -MemoryCompression"));

        sys.commands.borrow_mut().clear();
        let prelaunch = special_for("perf-mmagent").unwrap();
        let snap = prelaunch.snapshot(&c).unwrap().unwrap();
        assert_eq!(
            snap,
            json!({"ApplicationPreLaunch": true, "PageCombining": false})
        );
        prelaunch.apply_snapshot(&c, &snap, &mut |_| {}).unwrap();
        assert!(sys.ran("Disable-MMAgent -ApplicationPreLaunch"));
        assert!(sys.ran("Disable-MMAgent -PageCombining"));
        sys.commands.borrow_mut().clear();
        prelaunch.undo(&c, &snap, &mut |_| {}).unwrap();
        assert!(sys.ran("Enable-MMAgent -ApplicationPreLaunch"));
        assert!(sys.ran("Disable-MMAgent -PageCombining"));
    }

    #[test]
    fn mmagent_read_failure_blocks_any_change() {
        let sys = FakeSystem::default();
        sys.fail
            .borrow_mut()
            .insert("powershell.exe -NoProfile -NonInteractive -Command".into());
        let c = ctx(&sys, Path::new(""));
        let special = special_for("perf-memcompress").unwrap();
        assert!(special.snapshot(&c).is_err());
        assert_eq!(sys.commands.borrow().len(), 1);
        assert!(!sys.ran("Disable-MMAgent"));
    }

    #[test]
    fn gamebar_protocol_apply_and_undo_restore_registry_values_and_key_existence() {
        let sys = FakeSystem::default();
        let existing_root = r"HKCU:\Software\Classes\ms-gamebar";
        let existing_command = r"HKCU:\Software\Classes\ms-gamebar\shell\open\command";
        sys.put(existing_root, "", RegData::Str("URL:original".into()));
        sys.put(existing_root, "OtherValue", RegData::Dword(7));
        sys.put(
            existing_command,
            "",
            RegData::Str("C:\\old-handler.exe".into()),
        );
        let special = special_for("game-barpop").unwrap();
        let c = ctx(&sys, Path::new(""));
        let snap = special.snapshot(&c).unwrap().unwrap();
        special.apply_snapshot(&c, &snap, &mut |_| {}).unwrap();
        assert_eq!(special.test(&c), Some(true));
        special.undo(&c, &snap, &mut |_| {}).unwrap();
        assert_eq!(
            sys.reg_get(existing_root, ""),
            Some(RegData::Str("URL:original".into()))
        );
        assert_eq!(
            sys.reg_get(existing_root, "OtherValue"),
            Some(RegData::Dword(7))
        );
        assert_eq!(
            sys.reg_get(existing_command, ""),
            Some(RegData::Str("C:\\old-handler.exe".into()))
        );
        assert!(!sys.reg_key_exists(r"HKCU:\Software\Classes\ms-gamebarservices"));
    }

    #[test]
    fn thispc_folder_apply_restores_values_and_removes_new_keys() {
        let sys = FakeSystem::default();
        let first = format!(r"{THISPC_FOLDER_KEY}\{}", THISPC_FOLDER_IDS[0]);
        sys.put(&first, "HideIfEnabled", RegData::Dword(1));
        sys.put(&first, "HiddenByDefault", RegData::Str("original".into()));
        sys.put(&first, "Keep", RegData::Dword(9));
        let c = ctx(&sys, Path::new(""));
        let special = special_for("ui-thispc-folders").unwrap();
        let snap = special.snapshot(&c).unwrap().unwrap();
        special.apply_snapshot(&c, &snap, &mut |_| {}).unwrap();
        assert_eq!(special.test(&c), Some(true));
        special.undo(&c, &snap, &mut |_| {}).unwrap();
        assert_eq!(
            sys.reg_get(&first, "HideIfEnabled"),
            Some(RegData::Dword(1))
        );
        assert_eq!(
            sys.reg_get(&first, "HiddenByDefault"),
            Some(RegData::Str("original".into()))
        );
        assert_eq!(sys.reg_get(&first, "Keep"), Some(RegData::Dword(9)));
        for id in &THISPC_FOLDER_IDS[1..] {
            assert!(!sys.reg_key_exists(&format!(r"{THISPC_FOLDER_KEY}\{id}")));
        }
    }

    #[test]
    fn windows_update_pause_saves_all_prior_values_and_types() {
        let sys = FakeSystem::default();
        sys.put(
            UPDATE_PAUSE_KEY,
            UPDATE_PAUSE_VALUES[0],
            RegData::Str("old-start".into()),
        );
        sys.put(UPDATE_PAUSE_KEY, UPDATE_PAUSE_VALUES[5], RegData::Dword(42));
        let c = ctx(&sys, Path::new(""));
        let special = special_for("wu-pause").unwrap();
        let snap = special.snapshot(&c).unwrap().unwrap();
        special.apply_snapshot(&c, &snap, &mut |_| {}).unwrap();
        assert_eq!(special.test(&c), Some(true));
        for name in UPDATE_PAUSE_VALUES {
            assert!(
                matches!(sys.reg_get(UPDATE_PAUSE_KEY, name), Some(RegData::Str(_))),
                "{name}"
            );
        }
        special.undo(&c, &snap, &mut |_| {}).unwrap();
        assert_eq!(
            sys.reg_get(UPDATE_PAUSE_KEY, UPDATE_PAUSE_VALUES[0]),
            Some(RegData::Str("old-start".into()))
        );
        assert_eq!(
            sys.reg_get(UPDATE_PAUSE_KEY, UPDATE_PAUSE_VALUES[5]),
            Some(RegData::Dword(42))
        );
        for name in &UPDATE_PAUSE_VALUES[1..5] {
            assert_eq!(
                sys.reg_get(UPDATE_PAUSE_KEY, name),
                None,
                "{name} should be absent"
            );
        }
    }

    #[test]
    fn windows_update_pause_refuses_partial_backup_and_keeps_state_on_restore_failure() {
        let sys = FakeSystem::default();
        let c = ctx(&sys, Path::new(""));
        let special = special_for("wu-pause").unwrap();
        let incomplete = json!({ UPDATE_PAUSE_VALUES[0]: {"Exists": false} });
        assert!(
            special
                .apply_snapshot(&c, &incomplete, &mut |_| {})
                .is_err()
        );

        sys.put(
            UPDATE_PAUSE_KEY,
            UPDATE_PAUSE_VALUES[0],
            RegData::Str("prior value".into()),
        );
        let snap = special.snapshot(&c).unwrap().unwrap();
        special.apply_snapshot(&c, &snap, &mut |_| {}).unwrap();
        sys.deny_writes
            .borrow_mut()
            .insert(UPDATE_PAUSE_KEY.to_ascii_lowercase());
        assert!(special.undo(&c, &snap, &mut |_| {}).is_err());
    }

    #[test]
    fn failed_special_commands_and_unreadable_originals_are_errors() {
        let sys = FakeSystem::default();
        let dir = PathBuf::new();
        let c = ctx(&sys, &dir);
        assert!(Special::Fsutil(Fs::LastAccess).snapshot(&c).is_err());
        assert!(Special::PowerAc(&CPU_AC).snapshot(&c).is_err());
        assert!(Special::Ultimate.snapshot(&c).is_err());
        sys.fail.borrow_mut().insert("powercfg /hibernate".into());
        assert!(Special::Hibernate.apply(&c, &mut |_| {}).is_err());
        assert!(
            Special::Hibernate
                .undo(&c, &json!({"Enabled": true}), &mut |_| {})
                .is_err()
        );
    }

    #[test]
    fn trim_undo_restores_zero_and_changes_only_ntfs() {
        let sys = FakeSystem::default();
        sys.answer(
            "fsutil behavior query DisableDeleteNotify",
            "NTFS DisableDeleteNotify = 0\nReFS DisableDeleteNotify = 1",
        );
        let dir = PathBuf::new();
        let c = ctx(&sys, &dir);
        let special = Special::Fsutil(Fs::Trim);
        let snap = special.snapshot(&c).unwrap().unwrap();
        special.apply_snapshot(&c, &snap, &mut |_| {}).unwrap();
        special.undo(&c, &snap, &mut |_| {}).unwrap();
        assert_eq!(
            sys.commands
                .borrow()
                .iter()
                .filter(|cmd| cmd.as_str() == "fsutil behavior set DisableDeleteNotify NTFS 0")
                .count(),
            2
        );
        assert!(!sys.ran("DisableDeleteNotify ReFS"));
    }

    #[test]
    fn newer_classic_menu_registration_is_removed_only_when_optimaxer_added_it() {
        let newer =
            r"HKCU:\Software\Classes\CLSID\{51668040-5e31-4023-bbe3-149163bd80f1}\InprocServer32";
        let special = special_for("ui-classicmenu").unwrap();
        let dir = PathBuf::new();

        let sys = FakeSystem::default();
        let c = ctx(&sys, &dir);
        let snap = special.snapshot(&c).unwrap().unwrap();
        special.apply_snapshot(&c, &snap, &mut |_| {}).unwrap();
        assert!(sys.reg_key_exists(newer));
        special.undo(&c, &snap, &mut |_| {}).unwrap();
        assert!(!sys.reg_key_exists(newer));

        let sys = FakeSystem::default();
        sys.put(newer, "", RegData::Str("someone else's".into()));
        let c = ctx(&sys, &dir);
        let snap = special.snapshot(&c).unwrap().unwrap();
        special.apply_snapshot(&c, &snap, &mut |_| {}).unwrap();
        special.undo(&c, &snap, &mut |_| {}).unwrap();
        assert_eq!(
            sys.reg_get(newer, ""),
            Some(RegData::Str("someone else's".into()))
        );

        // an undo record written before the newer registration existed must not delete it
        let legacy = json!({ "Existed": false, "Default": Value::Null });
        special.undo(&c, &legacy, &mut |_| {}).unwrap();
        assert!(sys.reg_key_exists(newer));
    }

    #[test]
    fn existing_classic_menu_key_and_default_survive_undo() {
        let sys = FakeSystem::default();
        let special = special_for("ui-classicmenu").unwrap();
        let Special::CreateKey { create, .. } = special else {
            panic!("expected CreateKey")
        };
        sys.put(create, "", RegData::Str("original handler".into()));
        sys.put(create, "Other", RegData::Dword(7));
        let dir = PathBuf::new();
        let c = ctx(&sys, &dir);
        let snap = special.snapshot(&c).unwrap().unwrap();
        special.apply_snapshot(&c, &snap, &mut |_| {}).unwrap();
        special.undo(&c, &snap, &mut |_| {}).unwrap();
        assert_eq!(
            sys.reg_get(create, ""),
            Some(RegData::Str("original handler".into()))
        );
        assert_eq!(sys.reg_get(create, "Other"), Some(RegData::Dword(7)));
    }

    #[test]
    fn teredo_undo_restores_saved_configuration_instead_of_default() {
        let sys = FakeSystem::default();
        sys.answer(
            "netsh interface teredo dump",
            "pushd interface teredo\nset state type=enterpriseclient servername=example.test\npopd",
        );
        let dir = PathBuf::new();
        let c = ctx(&sys, &dir);
        let snap = Special::Teredo.snapshot(&c).unwrap().unwrap();
        Special::Teredo.undo(&c, &snap, &mut |_| {}).unwrap();
        assert!(
            sys.ran(
                "netsh interface teredo set state type=enterpriseclient servername=example.test"
            )
        );
    }

    #[test]
    fn power_setting_undo_targets_the_captured_plan() {
        let sys = FakeSystem::default();
        let first = "381b4222-f694-41f0-9685-ff5bb260df2e";
        let second = "11111111-2222-3333-4444-555555555555";
        sys.answer("powercfg /getactivescheme", first);
        sys.answer("powercfg /q", "AC 0x00000005\nDC 0x00000000");
        let special = Special::PowerAc(&CPU_AC);
        let dir = PathBuf::new();
        let c = ctx(&sys, &dir);
        let snap = special.snapshot(&c).unwrap().unwrap();
        sys.answer("powercfg /getactivescheme", second);
        special.undo(&c, &snap, &mut |_| {}).unwrap();
        assert!(sys.ran(&format!("powercfg /setacvalueindex {first}")));
        assert!(sys.ran(&format!("powercfg /setactive {second}")));
        assert!(!sys.ran(&format!("powercfg /setacvalueindex {second}")));
    }

    #[test]
    fn legacy_backups_require_undo_before_reapply_without_changing_the_system() {
        let sys = FakeSystem::default();
        let dir = PathBuf::new();
        let c = ctx(&sys, &dir);
        let legacy = json!({ "Prev": "381b4222-f694-41f0-9685-ff5bb260df2e", "Created": null });
        let error = Special::Ultimate
            .apply_snapshot(&c, &legacy, &mut |_| {})
            .unwrap_err();
        assert!(error.contains("Undo this tweak before applying it again"));
        let special = special_for("ui-ctx-share").unwrap();
        let error = special
            .apply_snapshot(&c, &json!(["backup.reg"]), &mut |_| {})
            .unwrap_err();
        assert!(error.contains("Undo this tweak before applying it again"));
        assert!(sys.commands.borrow().is_empty());
    }

    #[test]
    fn settings_home_page_policy_appends_and_restores_exact_visibility_value() {
        let sys = FakeSystem::default();
        sys.put(
            AI_PAGE_KEY,
            "SettingsPageVisibility",
            RegData::Str("hide:aicomponents;display".into()),
        );
        let c = ctx(&sys, Path::new(""));
        let special = special_for("ui-settingshome").unwrap();
        let snap = special.snapshot(&c).unwrap().unwrap();
        special.apply_snapshot(&c, &snap, &mut |_| {}).unwrap();
        assert_eq!(
            sys.reg_get(AI_PAGE_KEY, "SettingsPageVisibility"),
            Some(RegData::Str("hide:aicomponents;display;home".into()))
        );
        assert_eq!(special.test(&c), Some(true));
        special.undo(&c, &snap, &mut |_| {}).unwrap();
        assert_eq!(
            sys.reg_get(AI_PAGE_KEY, "SettingsPageVisibility"),
            Some(RegData::Str("hide:aicomponents;display".into()))
        );
    }

    #[test]
    fn hibernate_snapshot_defaults_to_enabled_when_the_value_is_missing() {
        let sys = FakeSystem::default();
        let c = ctx(&sys, Path::new(""));
        let snap = Special::Hibernate.snapshot(&c).unwrap().unwrap();
        assert_eq!(snap, json!({ "Enabled": true }));
        sys.put(POWER_KEY, "HibernateEnabled", RegData::Dword(0));
        let snap = Special::Hibernate.snapshot(&c).unwrap().unwrap();
        assert_eq!(snap, json!({ "Enabled": false }));
        sys.put(POWER_KEY, "HibernateEnabled", RegData::Qword(1));
        let snap = Special::Hibernate.snapshot(&c).unwrap().unwrap();
        assert_eq!(snap, json!({ "Enabled": true }));
    }

    #[test]
    fn reserved_storage_parses_both_dism_formats_and_refuses_undo_without_a_snapshot() {
        let sys = FakeSystem::default();
        let c = ctx(&sys, Path::new(""));
        let special = special_for("sto-reserved").unwrap();
        sys.answer(
            "dism.exe /Online /English /Get-ReservedStorageState",
            "Reserved storage is enabled.",
        );
        assert_eq!(
            special.snapshot(&c).unwrap().unwrap(),
            json!({ "Previous": "Enabled" })
        );
        sys.answer(
            "dism.exe /Online /English /Get-ReservedStorageState",
            "Reserved Storage State : disabled",
        );
        assert_eq!(
            special.snapshot(&c).unwrap().unwrap(),
            json!({ "Previous": "Disabled" })
        );
        assert!(special.undo(&c, &Value::Null, &mut |_| {}).is_err());
        special
            .undo(&c, &json!({ "Previous": "Disabled" }), &mut |_| {})
            .unwrap();
        assert!(!sys.ran("/Set-ReservedStorageState"));
    }

    #[test]
    fn legacy_boot_menu_undo_requires_the_saved_policy() {
        let sys = FakeSystem::default();
        let c = ctx(&sys, Path::new(""));
        let special = special_for("ui-legacyboot").unwrap();
        assert!(special.undo(&c, &json!({}), &mut |_| {}).is_err());
        sys.answer("bcdedit /enum {default}", "bootmenupolicy    Legacy");
        special
            .undo(&c, &json!({ "Previous": null }), &mut |_| {})
            .unwrap();
        assert!(sys.ran("bootmenupolicy"));
        assert!(sys.ran("/deletevalue"));
    }
}
