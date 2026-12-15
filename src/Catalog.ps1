# Optimaxer tweak catalog. Each tweak is declarative (registry / services / tasks) plus optional Apply/Undo/Test scripts.
# Apply may return a data object that is stored and passed back to Undo. Original values are snapshotted automatically.
# Tags: safe = Recommended preset, gaming, privacy, max = Maximum preset. Tweaks tagged 'optin' are never in presets.
# Automatic plans (Smart optimize, -Preset auto) take only Risk 'Safe' tweaks tagged safe or smart; see Test-AutoPick.
# -Snapshot reads the original values a script tweak needs for undo. It runs before anything changes, its result is
# saved first, and it is passed to both -Apply and -Undo. -Conflict names a group of tweaks that write the same setting
# (only one of them can be ticked). -Retired keeps a tweak that no longer has a measurable effect (or that Windows
# blocks) only so an earlier apply can still be undone: it is hidden unless it has a saved record, and never ticked.
# Tag 'perf' marks the performance tweaks Smart optimize may tick on hardware they fit, even at Moderate risk.

$global:OptiCatalog = New-Object System.Collections.ArrayList

function Rg { param($p, $n, $v, $t = 'DWord') @{ P = $p; N = $n; V = $v; T = $t } }
function Sx { param($name, $start) @{ Name = $name; Start = $start } }

function T {
    param(
        [string]$Id, [string]$Name, [string]$Desc, [string]$Cat, [string]$Risk = 'Safe', [string[]]$Tags = @(),
        [object[]]$Reg = @(), [object[]]$Svc = @(), [string[]]$Task = @(),
        [scriptblock]$Apply, [scriptblock]$Undo, [scriptblock]$Test, [scriptblock]$Snapshot, [string]$Conflict = '', [string]$Retired = '',
        [switch]$Restart, [switch]$Explorer, [switch]$DesktopOnly, [switch]$SSDOnly, [string]$Vendor = '', [double]$SvcTol = 1.0, [double]$MinRamGB = 0, [string[]]$Need = @()
    )
    [void]$global:OptiCatalog.Add([pscustomobject]@{
        Id = $Id; Name = $Name; Desc = $Desc; Cat = $Cat; Risk = $Risk; Tags = $Tags
        Reg = $Reg; Svc = $Svc; Task = $Task; Apply = $Apply; Undo = $Undo; Test = $Test; Snapshot = $Snapshot; Conflict = $Conflict; Retired = $Retired
        Restart = [bool]$Restart; Explorer = [bool]$Explorer; DesktopOnly = [bool]$DesktopOnly; SSDOnly = [bool]$SSDOnly; Vendor = $Vendor; SvcTol = $SvcTol; MinRamGB = $MinRamGB; Need = $Need
    })
}

$CV   = 'HKCU:\Software\Microsoft\Windows\CurrentVersion'
$EXA  = "$CV\Explorer\Advanced"
$CDM  = "$CV\ContentDeliveryManager"
$PERS = "$CV\Themes\Personalize"
$POL  = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows'
$DESK = 'HKCU:\Control Panel\Desktop'
$GCS  = 'HKCU:\System\GameConfigStore'
$MMP  = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile'

# ======================================================================= PERFORMANCE
$P = 'Performance'
T -Id 'perf-ultimate' -Cat $P -Name 'Ultimate Performance power plan' -Tags max -DesktopOnly `
  -Desc 'Activates the hidden Ultimate Performance plan: no CPU throttling, minimal latency. Desktops only. It raises idle power and heat, so it is never ticked automatically; in a warm room Balanced is the better default.' `
  -Apply {
      $prev = Get-ActiveSchemeGuid
      $guid = Get-SchemeGuidByName 'Ultimate'
      $created = $null
      if (-not $guid) {
          $o = powercfg -duplicatescheme e9a42b02-d5df-448d-aa00-03f14749eb61 | Out-String
          if ($o -match '([0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})') { $guid = $Matches[1]; $created = $guid }
      }
      if ($guid) { powercfg -setactive $guid | Out-Null }
      @{ Prev = $prev; Created = $created }
  } `
  -Undo {
      param($d)
      if ($d -and $d.Prev) { powercfg -setactive $d.Prev | Out-Null }
      if ($d -and $d.Created) { powercfg -delete $d.Created | Out-Null }
  } `
  -Test { (Get-SchemeName (Get-ActiveSchemeGuid)) -match 'Ultimate' }

T -Id 'perf-animations' -Cat $P -Name 'Faster UI: minimize animations and menu delay' -Tags max -Explorer `
  -Desc 'Removes window minimize/maximize animation, taskbar animation and the menu hover delay. Snappier feel, zero risk.' `
  -Reg @(
      Rg $DESK 'MenuShowDelay' '0' 'String'
      Rg 'HKCU:\Control Panel\Desktop\WindowMetrics' 'MinAnimate' '0' 'String'
      Rg $EXA 'TaskbarAnimations' 0
      Rg $EXA 'ListviewAlphaSelect' 0
      Rg $EXA 'ListviewShadow' 0
      Rg 'HKCU:\Software\Microsoft\Windows\DWM' 'EnableAeroPeek' 0
  )

T -Id 'perf-visualfx' -Cat $P -Name 'Visual effects: best performance preset' -Tags max, smart -Risk Moderate -Restart -Need lowend `
  -Desc 'Windows "Adjust for best performance" visual-effects mask. Flatter look; applies fully after sign-out.' `
  -Reg @(
      Rg "$CV\Explorer\VisualEffects" 'VisualFXSetting' 2
      Rg $DESK 'UserPreferencesMask' ([byte[]](0x90, 0x12, 0x03, 0x80, 0x10, 0, 0, 0)) 'Binary'
  )

T -Id 'perf-transparency' -Cat $P -Name 'Disable transparency effects' -Tags max, smart -Need lowend `
  -Desc 'Turns off acrylic/mica transparency. Saves GPU work, especially on integrated graphics.' `
  -Reg @( Rg $PERS 'EnableTransparency' 0 )

T -Id 'perf-shutdown' -Cat $P -Name 'Faster shutdown and hung-app handling' -Tags max `
  -Desc 'Shortens the time Windows waits for stuck services and apps before ending them (5s / 3s instead of 20s / 5s).' `
  -Reg @(
      Rg 'HKLM:\SYSTEM\CurrentControlSet\Control' 'WaitToKillServiceTimeout' '5000' 'String'
      Rg $DESK 'WaitToKillAppTimeout' '5000' 'String'
      Rg $DESK 'HungAppTimeout' '3000' 'String'
  )

T -Id 'perf-startupdelay' -Cat $P -Name 'Remove startup app delay' -Tags safe, max `
  -Desc 'Windows delays startup apps by about 10 seconds after sign-in and waits for the PC to go idle. This starts them immediately (idle wait from Win11Debloat 2026.12).' `
  -Reg @( Rg "$CV\Explorer\Serialize" 'StartupDelayInMSec' 0; Rg "$CV\Explorer\Serialize" 'WaitForIdleState' 0 )

T -Id 'perf-priosep' -Cat $P -Name 'Prioritize foreground apps' -Tags optin -Risk Advanced `
  -Desc 'Win32PrioritySeparation = 0x26: short, fixed quanta with a strong foreground boost. Not recommended on Windows 11: it changes scheduling for every process on the PC, not only games, and the Windows default already favours the foreground app.' `
  -Reg @( Rg 'HKLM:\SYSTEM\CurrentControlSet\Control\PriorityControl' 'Win32PrioritySeparation' 38 )

T -Id 'perf-powerthrottle' -Cat $P -Name 'Disable CPU power throttling' -Tags max, perf -Risk Moderate -DesktopOnly `
  -Desc 'Stops Windows from throttling background-process CPU speed. Useful on desktops; costs battery on laptops.' `
  -Reg @( Rg 'HKLM:\SYSTEM\CurrentControlSet\Control\Power\PowerThrottling' 'PowerThrottlingOff' 1 )

T -Id 'perf-fastboot' -Cat $P -Name 'Disable Fast Startup' -Tags max -Restart `
  -Desc 'Fast Startup is a hybrid hibernate that keeps stale driver state. Disabling gives true clean boots and fixes many odd issues.' `
  -Reg @( Rg 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Power' 'HiberbootEnabled' 0 )

T -Id 'perf-hibernate' -Cat $P -Name 'Disable hibernation (frees disk space)' -Tags max -Risk Moderate -DesktopOnly `
  -Desc 'Deletes hiberfil.sys (about 40% of RAM size). Do not use if you rely on hibernate. Undo turns hibernation back on only if it was on before.' `
  -Snapshot {
      $v = (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Power' -ErrorAction SilentlyContinue).HibernateEnabled
      if ($null -eq $v) { $v = 1 }
      @{ Prev = [int]$v }
  } `
  -Apply { param($d) powercfg /hibernate off | Out-Null } `
  -Undo  {
      param($d)
      if (-not $d -or $null -eq $d.Prev) { throw 'The saved hibernation setting is missing.' }
      if ([int]$d.Prev -ne 0) { powercfg /hibernate on | Out-Null }
  } `
  -Test  { (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Power' -ErrorAction SilentlyContinue).HibernateEnabled -eq 0 }

T -Id 'perf-ntfs' -Cat $P -Name 'NTFS: stop last-access timestamp writes' -Tags safe, max `
  -Desc 'Avoids a disk write for every file read. Reduces I/O and SSD wear.' `
  -Apply { $o = Invoke-Native fsutil @('behavior', 'query', 'disablelastaccess'); $prev = if ($o -match '=\s*(\d)') { [int]$Matches[1] } else { 2 }; fsutil behavior set disablelastaccess 1 | Out-Null; @{ Prev = $prev } } `
  -Undo  { param($d) $v = if ($d -and $null -ne $d.Prev) { $d.Prev } else { 2 }; fsutil behavior set disablelastaccess $v | Out-Null } `
  -Test  { (Invoke-Native fsutil @('behavior', 'query', 'disablelastaccess')) -match '=\s*[13]' }

T -Id 'perf-memcompress' -Cat $P -Name 'Disable memory compression (16 GB+ RAM)' -Tags optin -Risk Advanced -Restart -MinRamGB 15.5 -Need '!lowend' `
  -Desc 'Windows compresses memory only when RAM runs short. On 32 GB or more it rarely runs, so turning it off gains nothing; on smaller PCs it means more paging to disk. Not recommended on Windows 11.' `
  -Apply { Disable-MMAgent -MemoryCompression -ErrorAction Stop | Out-Null; $null } `
  -Undo  { Enable-MMAgent -MemoryCompression -ErrorAction Stop | Out-Null } `
  -Test  { -not (Get-MMAgent -ErrorAction Stop).MemoryCompression }

T -Id 'perf-prefetch' -Cat $P -Name 'Disable Prefetch and SysMain (SSD only)' -Tags optin -Risk Advanced -SSDOnly `
  -Desc 'Stops Prefetch and the SysMain service. Not recommended on Windows 11: SysMain still speeds up app launches on SSDs, and Windows already tunes it for solid-state drives.' `
  -Reg @(
      Rg 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters' 'EnablePrefetcher' 0
      Rg 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters' 'EnableSuperfetch' 0
  ) -Svc @( Sx 'SysMain' 4 )

T -Id 'perf-searchindex' -Cat $P -Name 'Disable Windows Search indexing' -Tags optin -Risk Advanced `
  -Desc 'Stops the indexer. Start-menu and Explorer searches become slower but background disk/CPU use drops.' `
  -Svc @( Sx 'WSearch' 4 )

T -Id 'perf-cpupower' -Cat $P -Name 'CPU: no core parking, always full speed (plugged in)' -Tags optin -Risk Advanced -DesktopOnly `
  -Desc 'Minimum processor state 100% and all cores unparked on AC power. Not recommended on Windows 11: it keeps a hot desktop CPU at full clocks while idle, and hybrid Intel CPUs rely on parking to steer work between P-cores and E-cores.' `
  -Apply { Set-PowerAC @(
        @{ Sub = '54533251-82be-4824-96c1-47b60b740d00'; Set = '0cc5b647-c1df-4637-891a-dec35c318583'; Val = 100 }
        @{ Sub = '54533251-82be-4824-96c1-47b60b740d00'; Set = 'bc5038f7-23e0-4960-96da-33abaf5935ec'; Val = 100 }) } `
  -Undo  { param($d) if ($d) { Set-PowerAC $d | Out-Null } } `
  -Test  { Test-PowerAC @(
        @{ Sub = '54533251-82be-4824-96c1-47b60b740d00'; Set = '0cc5b647-c1df-4637-891a-dec35c318583'; Val = 100 }
        @{ Sub = '54533251-82be-4824-96c1-47b60b740d00'; Set = 'bc5038f7-23e0-4960-96da-33abaf5935ec'; Val = 100 }) }

T -Id 'perf-usbpcie' -Cat $P -Name 'No USB selective suspend / PCIe link power saving' -Tags max, perf -DesktopOnly `
  -Desc 'Prevents devices and GPU links from sleeping mid-use: fixes USB stutter/disconnects and PCIe latency spikes.' `
  -Apply { Set-PowerAC @(
        @{ Sub = '2a737441-1930-4402-8d77-b2bebba308a3'; Set = '48e6b7a6-50f5-4782-a5d4-53bb8f07e226'; Val = 0 }
        @{ Sub = '501a4d13-42af-4429-9fd1-a8218c268e20'; Set = 'ee12f906-d277-404b-b6da-e5fa1a576df5'; Val = 0 }) } `
  -Undo  { param($d) if ($d) { Set-PowerAC $d | Out-Null } } `
  -Test  { Test-PowerAC @(
        @{ Sub = '2a737441-1930-4402-8d77-b2bebba308a3'; Set = '48e6b7a6-50f5-4782-a5d4-53bb8f07e226'; Val = 0 }
        @{ Sub = '501a4d13-42af-4429-9fd1-a8218c268e20'; Set = 'ee12f906-d277-404b-b6da-e5fa1a576df5'; Val = 0 }) }

T -Id 'perf-timer' -Cat $P -Name 'Low-latency timer (disable dynamic tick)' -Tags optin -Risk Advanced -DesktopOnly -Restart `
  -Desc 'bcdedit disabledynamictick=yes and removes a forced platform clock. Not recommended on Windows 11: this is a boot configuration change, not a measured FPS gain, and it raises idle power. Undo puts back the exact boot entries that were there before.' `
  -Snapshot { Get-BcdTimerValues } `
  -Apply { param($d) Invoke-Bcd @('/set', 'disabledynamictick', 'yes'); if ($d.useplatformclock) { Invoke-Bcd @('/deletevalue', 'useplatformclock') } } `
  -Undo  { param($d) Restore-BcdTimerValues $d } `
  -Test  { (Get-BcdTimerValues).disabledynamictick -eq 'Yes' }

T -Id 'perf-hags' -Cat $P -Name 'Hardware-accelerated GPU scheduling' -Tags max, perf -Risk Moderate -Restart -Need dgpu `
  -Desc 'Lets the GPU manage its own VRAM scheduling. Lower latency on modern NVIDIA/AMD GPUs (needs recent drivers).' `
  -Reg @( Rg 'HKLM:\SYSTEM\CurrentControlSet\Control\GraphicsDrivers' 'HwSchMode' 2 )

T -Id 'perf-vbs' -Cat $P -Name 'Disable Memory Integrity (VBS/HVCI)' -Tags optin -Risk Advanced -Restart `
  -Desc 'WARNING: lowers kernel security. Can give 5-10% FPS in some games. Only for dedicated gaming rigs.' `
  -Reg @( Rg 'HKLM:\SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity' 'Enabled' 0 )

T -Id 'perf-globaltimer' -Cat $P -Name 'Honor per-app timer resolution requests' -Tags max, perf -Risk Moderate -Restart -DesktopOnly `
  -Desc 'GlobalTimerResolutionRequests = 1 (Windows 11 / Server 2022 behaviour restored): games and tools that request a 0.5 ms timer apply it system-wide again. Slightly higher idle power.' `
  -Reg @( Rg 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\kernel' 'GlobalTimerResolutionRequests' 1 )

T -Id 'perf-mmagent' -Cat $P -Name 'Disable app pre-launch and page combining' -Tags max -Risk Moderate `
  -Desc 'Turns off MMAgent ApplicationPreLaunch and PageCombining: less background memory and disk activity. Apps may start marginally slower the first time.' `
  -Apply {
      $a = Get-MMAgent -ErrorAction Stop
      Disable-MMAgent -ApplicationPreLaunch -PageCombining -ErrorAction Stop | Out-Null
      @{ PreLaunch = [bool]$a.ApplicationPreLaunch; Combining = [bool]$a.PageCombining }
  } `
  -Undo {
      param($d)
      if ($d -and $d.PreLaunch) { Enable-MMAgent -ApplicationPreLaunch -ErrorAction Stop | Out-Null }
      if ($d -and $d.Combining) { Enable-MMAgent -PageCombining -ErrorAction Stop | Out-Null }
  } `
  -Test { $a = Get-MMAgent -ErrorAction Stop; -not $a.ApplicationPreLaunch -and -not $a.PageCombining }

# ======================================================================= GAMING
$G = 'Gaming'
T -Id 'game-mode' -Cat $G -Name 'Enable Game Mode' -Tags gaming, max, perf `
  -Desc 'Prioritizes the running game and suppresses driver/Windows-Update interruptions.' `
  -Reg @( Rg 'HKCU:\Software\Microsoft\GameBar' 'AutoGameModeEnabled' 1; Rg 'HKCU:\Software\Microsoft\GameBar' 'AllowAutoGameMode' 1 )

T -Id 'game-dvr' -Cat $G -Name 'Disable Game DVR background capture (this account)' -Tags gaming, max, perf `
  -Desc 'Stops Xbox Game Bar background recording for your account: saved clips, microphone and cursor capture. Game Bar itself still opens. Nothing machine-wide is changed; that is the separate opt-in "Game DVR machine policy".' `
  -Reg @(
      Rg $GCS 'GameDVR_Enabled' 0
      Rg "$CV\GameDVR" 'AppCaptureEnabled' 0
      Rg "$CV\GameDVR" 'HistoricalCaptureEnabled' 0
      Rg "$CV\GameDVR" 'AudioCaptureEnabled' 0
      Rg "$CV\GameDVR" 'CursorCaptureEnabled' 0
      Rg 'HKCU:\Software\Microsoft\GameBar' 'UseNexusForGameBarEnabled' 0
      Rg 'HKCU:\Software\Microsoft\GameBar' 'ShowStartupPanel' 0
  )

T -Id 'game-dvr-policy' -Cat $G -Name 'Game DVR machine policy (every user)' -Tags optin -Risk Moderate `
  -Desc 'Sets the AllowGameDVR=0 policy and the machine-wide AppCaptureEnabled=0. This turns Game DVR off for every account and can disable other Windows game-capture features, so it is never part of a preset.' `
  -Reg @(
      Rg 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\GameDVR' 'AppCaptureEnabled' 0
      Rg "$POL\GameDVR" 'AllowGameDVR' 0
  )

T -Id 'game-fso' -Cat $G -Name 'Disable fullscreen optimizations globally' -Tags optin -Risk Advanced `
  -Desc 'Forces exclusive fullscreen behaviour for every game. Not recommended on Windows 11: it is a global workaround, and modern games rely on fullscreen optimizations for flip-model presentation and VRR. Use Tools > Per-game profile to turn it off only for the games that need it.' `
  -Reg @(
      Rg $GCS 'GameDVR_FSEBehaviorMode' 2
      Rg $GCS 'GameDVR_HonorUserFSEBehaviorMode' 1
      Rg $GCS 'GameDVR_FSEBehavior' 2
      Rg $GCS 'GameDVR_DXGIHonorFSEWindowsCompatible' 1
  )

T -Id 'game-mpo' -Conflict 'mpo' -Cat $G -Name 'Disable Multiplane Overlay (MPO)' -Tags optin -Risk Advanced -Restart `
  -Desc 'Sets OverlayTestMode = 5 in the DWM key. Not recommended on Windows 11: it is a global workaround for flicker on some older driver and monitor combinations, current drivers fixed most of them, and it makes the desktop compositor do more work. Use it only if you see MPO flicker; undo restores the old value.' `
  -Reg @( Rg 'HKLM:\SOFTWARE\Microsoft\Windows\Dwm' 'OverlayTestMode' 5 )

T -Id 'game-windowed' -Cat $G -Name 'Optimizations for windowed games' -Risk Moderate -Tags max `
  -Desc 'Enables flip-model presentation for borderless/windowed DirectX 10/11 games: lower latency, VRR support. It replaces the whole DirectX user setting, so an existing Auto HDR choice (AutoHDREnable=1) is removed until you undo it.' `
  -Reg @( Rg 'HKCU:\Software\Microsoft\DirectX\UserGpuPreferences' 'DirectXUserGlobalSettings' 'SwapEffectUpgradeEnable=1;' 'String' )

T -Id 'game-mmcss' -Retired 'NetworkThrottlingIndex and SystemResponsiveness only affect multimedia-class scheduling; no measured game benefit.' -Cat $G -Name 'Multimedia scheduler: favor games and remove network throttle' -Tags max `
  -Desc 'MMCSS Games task gets high GPU/CPU priority and network throttling is lifted. Standard low-latency setup.' `
  -Reg @(
      Rg $MMP 'NetworkThrottlingIndex' 4294967295
      Rg $MMP 'SystemResponsiveness' 10
      Rg "$MMP\Tasks\Games" 'GPU Priority' 8
      Rg "$MMP\Tasks\Games" 'Priority' 6
      Rg "$MMP\Tasks\Games" 'Scheduling Category' 'High' 'String'
      Rg "$MMP\Tasks\Games" 'SFIO Priority' 'High' 'String'
  )

T -Id 'game-mouse' -Cat $G -Name 'Disable mouse acceleration (enhance pointer precision)' -Tags gaming `
  -Desc '1:1 mouse movement for consistent aim. Takes effect after sign-out.' `
  -Reg @( Rg 'HKCU:\Control Panel\Mouse' 'MouseSpeed' '0' 'String'; Rg 'HKCU:\Control Panel\Mouse' 'MouseThreshold1' '0' 'String'; Rg 'HKCU:\Control Panel\Mouse' 'MouseThreshold2' '0' 'String' )

T -Id 'game-sticky' -Cat $G -Name 'Disable Sticky/Filter/Toggle Keys popups' -Tags gaming, max `
  -Desc 'No more accessibility popup when you tap Shift five times in a game.' `
  -Reg @(
      Rg 'HKCU:\Control Panel\Accessibility\StickyKeys' 'Flags' '58' 'String'
      Rg 'HKCU:\Control Panel\Accessibility\Keyboard Response' 'Flags' '122' 'String'
      Rg 'HKCU:\Control Panel\Accessibility\ToggleKeys' 'Flags' '58' 'String'
  )

# ======================================================================= NETWORK
$N = 'Network'
T -Id 'net-nagle' -Cat $N -Name 'Disable Nagle algorithm (lower online-game latency)' -Tags optin -Risk Advanced `
  -Desc 'Sets TcpAckFrequency=1 and TCPNoDelay=1 on active interfaces so small packets are sent immediately. Not recommended on Windows 11: it is not a universal latency win (most games already set TCP_NODELAY or use UDP) and it adds ACK traffic. Undo puts back the exact values each interface had, including none.' `
  -Snapshot { , @(Get-NagleSnapshot) } `
  -Apply { param($d) foreach ($i in @($d)) { $p = Join-Path $global:OptiTcpIfBase $i.If; Set-RegEntry $p 'TcpAckFrequency' 1; Set-RegEntry $p 'TCPNoDelay' 1 } } `
  -Undo  { param($d) Restore-NagleSnapshot $d } `
  -Test  { Test-NagleApplied }

T -Id 'net-teredo' -Cat $N -Name 'Disable Teredo tunneling' -Tags max `
  -Desc 'Removes an IPv6-over-IPv4 tunnel that adds latency and is rarely needed.' `
  -Apply { netsh interface teredo set state disabled | Out-Null; $null } `
  -Undo  { netsh interface teredo set state default | Out-Null }

T -Id 'net-ipv4pref' -Cat $N -Name 'Prefer IPv4 over IPv6' -Tags max `
  -Desc 'Keeps IPv6 enabled but tries IPv4 first. Avoids slow connects on networks with broken IPv6.' -Restart `
  -Reg @( Rg 'HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip6\Parameters' 'DisabledComponents' 32 )

T -Id 'net-llmnr' -Cat $N -Name 'Disable LLMNR name resolution' -Tags privacy, max `
  -Desc 'Closes a spoofing-prone legacy name-resolution protocol. Regular DNS is unaffected.' `
  -Reg @( Rg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows NT\DNSClient' 'EnableMulticast' 0 )

T -Id 'net-do' -Cat $N -Name 'Delivery Optimization: no peer-to-peer uploads' -Tags privacy, max `
  -Desc 'Windows Update downloads only from Microsoft; your PC stops uploading updates to strangers.' `
  -Reg @(
      Rg "$POL\DeliveryOptimization" 'DODownloadMode' 0
      Rg 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\DeliveryOptimization\Config' 'DODownloadMode' 0
  )

T -Id 'net-smb1' -Cat $N -Name 'Disable SMBv1 server' -Tags max `
  -Desc 'Security hardening: SMBv1 is the protocol exploited by WannaCry.' `
  -Apply { Set-SmbServerConfiguration -EnableSMB1Protocol $false -Force -Confirm:$false | Out-Null; $null } `
  -Undo  { Set-SmbServerConfiguration -EnableSMB1Protocol $true -Force -Confirm:$false | Out-Null } `
  -Test  { (Get-SmbServerConfiguration).EnableSMB1Protocol -eq $false }

# ======================================================================= PRIVACY
$V = 'Privacy & Telemetry'
T -Id 'priv-telemetry' -Cat $V -Name 'Disable telemetry and diagnostic data' -Tags privacy, max `
  -Desc 'Sets telemetry to the minimum Windows allows, blocks device-name and dump uploads, stops DiagTrack and disables Microsoft data-collection tasks. Home and Pro still keep required diagnostics; this is the lowest setting those editions accept.' `
  -Reg @(
      Rg "$POL\DataCollection" 'AllowTelemetry' 0
      Rg 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\DataCollection' 'AllowTelemetry' 0
      Rg "$POL\DataCollection" 'DoNotShowFeedbackNotifications' 1
      Rg "$POL\DataCollection" 'DisableOneSettingsDownloads' 1
      Rg "$POL\DataCollection" 'AllowDeviceNameInTelemetry' 0
      Rg "$POL\DataCollection" 'LimitDiagnosticLogCollection' 1
      Rg "$POL\DataCollection" 'LimitDumpCollection' 1
  ) -Svc @( Sx 'DiagTrack' 4; Sx 'dmwappushservice' 4 ) `
  -Task @(
      'Microsoft\Windows\Application Experience\Microsoft Compatibility Appraiser'
      'Microsoft\Windows\Application Experience\ProgramDataUpdater'
      'Microsoft\Windows\Application Experience\StartupAppTask'
      'Microsoft\Windows\Customer Experience Improvement Program\Consolidator'
      'Microsoft\Windows\Customer Experience Improvement Program\KernelCeipTask'
      'Microsoft\Windows\Customer Experience Improvement Program\UsbCeip'
      'Microsoft\Windows\DiskDiagnostic\Microsoft-Windows-DiskDiagnosticDataCollector'
      'Microsoft\Windows\Feedback\Siuf\DmClient'
      'Microsoft\Windows\Feedback\Siuf\DmClientOnScenarioDownload'
  )

T -Id 'priv-activity' -Cat $V -Name 'Disable activity history and timeline' -Tags privacy, max `
  -Desc 'Stops Windows from recording and uploading your app/file activity. Clipboard history is unaffected.' `
  -Reg @(
      Rg "$POL\System" 'EnableActivityFeed' 0
      Rg "$POL\System" 'PublishUserActivities' 0
      Rg "$POL\System" 'UploadUserActivities' 0
  )

T -Id 'priv-adid' -Cat $V -Name 'Disable advertising ID and tailored ads' -Tags privacy, max `
  -Desc 'Turns off the per-user advertising ID (also by policy) and tailored experiences based on diagnostic data. Websites can no longer read your language list to pick local content.' `
  -Reg @(
      Rg "$CV\AdvertisingInfo" 'Enabled' 0
      Rg "$POL\AdvertisingInfo" 'DisabledByGroupPolicy' 1
      Rg 'HKCU:\Control Panel\International\User Profile' 'HttpAcceptLanguageOptOut' 1
      Rg "$CV\Privacy" 'TailoredExperiencesWithDiagnosticDataEnabled' 0
  )

T -Id 'priv-consumer' -Cat $V -Name 'Disable Start/lock-screen ads and suggested apps' -Tags safe, privacy, max, deai `
  -Desc 'Stops consumer features, silent app installs, Start suggestions, tips and "finish setting up" nags.' `
  -Reg @(
      Rg "$POL\CloudContent" 'DisableWindowsConsumerFeatures' 1
      Rg "$POL\CloudContent" 'DisableSoftLanding' 1
      Rg "$POL\CloudContent" 'DisableCloudOptimizedContent' 1
      Rg $CDM 'ContentDeliveryAllowed' 0
      Rg $CDM 'OemPreInstalledAppsEnabled' 0
      Rg $CDM 'PreInstalledAppsEnabled' 0
      Rg $CDM 'PreInstalledAppsEverEnabled' 0
      Rg $CDM 'SilentInstalledAppsEnabled' 0
      Rg $CDM 'SystemPaneSuggestionsEnabled' 0
      Rg $CDM 'SoftLandingEnabled' 0
      Rg $CDM 'FeatureManagementEnabled' 0
      Rg $CDM 'RotatingLockScreenEnabled' 0
      Rg $CDM 'RotatingLockScreenOverlayEnabled' 0
      Rg $CDM 'SubscribedContent-310093Enabled' 0
      Rg $CDM 'SubscribedContent-338387Enabled' 0
      Rg $CDM 'SubscribedContent-338388Enabled' 0
      Rg $CDM 'SubscribedContent-338389Enabled' 0
      Rg $CDM 'SubscribedContent-338393Enabled' 0
      Rg $CDM 'SubscribedContent-353694Enabled' 0
      Rg $CDM 'SubscribedContent-353696Enabled' 0
      Rg $CDM 'SubscribedContent-88000326Enabled' 0
      Rg "$CV\UserProfileEngagement" 'ScoobeSystemSettingEnabled' 0
  )

T -Id 'priv-websearch' -Cat $V -Name 'Disable Bing web results in Start search' -Tags privacy, max, deai `
  -Desc 'Start search only searches your PC. Bing, Cortana and location-based web suggestions stay off, and nothing you type is sent out.' `
  -Reg @(
      Rg "$CV\Search" 'BingSearchEnabled' 0
      Rg "$CV\Search" 'CortanaConsent' 0
      Rg 'HKCU:\SOFTWARE\Policies\Microsoft\Windows\Explorer' 'DisableSearchBoxSuggestions' 1
      Rg "$POL\Windows Search" 'AllowCortana' 0
      Rg "$POL\Windows Search" 'CortanaConsent' 0
      Rg "$POL\Windows Search" 'DisableWebSearch' 1
      Rg "$POL\Windows Search" 'ConnectedSearchUseWeb' 0
      Rg "$POL\Windows Search" 'AllowSearchToUseLocation' 0
  )

T -Id 'priv-ai' -Cat $V -Name 'Disable Copilot, Recall and Click to Do' -Tags safe, privacy, max, deai `
  -Desc 'Turns off the Windows AI features and the Copilot taskbar button via policy.' `
  -Reg @(
      Rg 'HKCU:\Software\Policies\Microsoft\Windows\WindowsCopilot' 'TurnOffWindowsCopilot' 1
      Rg "$POL\WindowsCopilot" 'TurnOffWindowsCopilot' 1
      Rg "$POL\WindowsAI" 'DisableAIDataAnalysis' 1
      Rg "$POL\WindowsAI" 'DisableClickToDo' 1
      Rg $EXA 'ShowCopilotButton' 0
  )

T -Id 'priv-location' -Cat $V -Name 'Disable location tracking' -Tags privacy -Risk Moderate `
  -Desc 'Denies location for the machine and this account, turns off the location sensor and stops the Geolocation service. Maps and Find My Device will not work.' `
  -Reg @(
      Rg 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\location' 'Value' 'Deny' 'String'
      Rg 'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\location' 'Value' 'Deny' 'String'
      Rg "$POL\LocationAndSensors" 'DisableLocation' 1
      Rg 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Sensor\Overrides\{BFA794E4-F964-4FDB-90F6-51056BFE4B44}' 'SensorPermissionState' 0
      Rg 'HKLM:\SYSTEM\Maps' 'AutoUpdateEnabled' 0
  ) -Svc @( Sx 'lfsvc' 4 )

T -Id 'priv-input' -Cat $V -Name 'Disable typing, inking and speech data collection' -Tags privacy, max `
  -Desc 'Stops Windows from harvesting what you type, ink and say to personalize services.' `
  -Reg @(
      Rg 'HKCU:\Software\Microsoft\InputPersonalization' 'RestrictImplicitTextCollection' 1
      Rg 'HKCU:\Software\Microsoft\InputPersonalization' 'RestrictImplicitInkCollection' 1
      Rg 'HKCU:\Software\Microsoft\InputPersonalization\TrainedDataStore' 'HarvestContacts' 0
      Rg 'HKCU:\Software\Microsoft\Personalization\Settings' 'AcceptedPrivacyPolicy' 0
      Rg 'HKCU:\Software\Microsoft\Input\TIPC' 'Enabled' 0
  )

T -Id 'priv-feedback' -Cat $V -Name 'Disable feedback prompts and app-launch tracking' -Tags privacy, max `
  -Desc 'No "How likely are you to recommend Windows" popups; Start stops tracking launched apps. The feedback timer is removed the same way Win11Debloat does, and undo puts it back.' `
  -Reg @( Rg 'HKCU:\Software\Microsoft\Siuf\Rules' 'NumberOfSIUFInPeriod' 0; Rg $EXA 'Start_TrackProgs' 0 ) `
  -Apply {
      $p = 'HKCU:\Software\Microsoft\Siuf\Rules'
      $snap = Get-RegSnapshot @{ P = $p; N = 'PeriodInNanoSeconds' }
      if ($snap.Exists) { Remove-RegEntry $p 'PeriodInNanoSeconds' }
      @{ Existed = [bool]$snap.Exists; Value = $snap.Value; Type = $snap.Type }
  } `
  -Undo { param($d) if ($d -and $d.Existed) { Set-RegEntry 'HKCU:\Software\Microsoft\Siuf\Rules' 'PeriodInNanoSeconds' $d.Value $d.Type } }

T -Id 'priv-wer' -Cat $V -Name 'Disable Windows Error Reporting' -Tags privacy, max -Risk Moderate `
  -Desc 'Crash reports are no longer sent to Microsoft. Local crash dialogs remain.' `
  -Reg @(
      Rg 'HKLM:\SOFTWARE\Microsoft\Windows\Windows Error Reporting' 'Disabled' 1
      Rg "$POL\Windows Error Reporting" 'Disabled' 1
  )

T -Id 'priv-clipboard' -Cat $V -Name 'Disable clipboard cloud sync' -Tags privacy `
  -Desc 'Clipboard history stays local; nothing is synced to your Microsoft account.' `
  -Reg @( Rg "$POL\System" 'AllowCrossDeviceClipboard' 0 )

T -Id 'priv-remoteassist' -Cat $V -Name 'Disable Remote Assistance' -Tags privacy, max `
  -Desc 'Blocks inbound Remote Assistance invitations. Reduces attack surface.' `
  -Reg @( Rg 'HKLM:\SYSTEM\CurrentControlSet\Control\Remote Assistance' 'fAllowToGetHelp' 0; Rg 'HKLM:\SYSTEM\CurrentControlSet\Control\Remote Assistance' 'fAllowFullControl' 0 )

# ======================================================================= DEBLOAT
$D = 'Debloat'
T -Id 'debloat-edge' -Cat $D -Name 'Edge: disable nags, telemetry and background mode' -Tags privacy, max, deai `
  -Desc 'Edge policies: no startup boost, no background running, no shopping/rewards/recommendation clutter, no diagnostic data.' `
  -Reg @(
      Rg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' 'StartupBoostEnabled' 0
      Rg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' 'BackgroundModeEnabled' 0
      Rg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' 'HideFirstRunExperience' 1
      Rg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' 'PersonalizationReportingEnabled' 0
      Rg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' 'ShowRecommendationsEnabled' 0
      Rg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' 'UserFeedbackAllowed' 0
      Rg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' 'DiagnosticData' 0
      Rg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' 'EdgeShoppingAssistantEnabled' 0
      Rg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' 'EdgeCollectionsEnabled' 0
      Rg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' 'EdgeFollowEnabled' 0
      Rg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' 'ShowMicrosoftRewards' 0
      Rg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' 'WebWidgetAllowed' 0
      Rg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' 'MicrosoftEdgeInsiderPromotionEnabled' 0
      Rg 'HKLM:\SOFTWARE\Policies\Microsoft\Edge' 'SpotlightExperiencesAndRecommendationsEnabled' 0
  )

T -Id 'debloat-widgets' -Cat $D -Name 'Remove Widgets and Chat taskbar buttons' -Tags safe, max, deai -Explorer `
  -Desc 'Hides Widgets and Teams Chat, blocks the news feed, stops Widgets preloading, and ends any Widgets process already running. The packages stay installed.' `
  -Reg @(
      Rg $EXA 'TaskbarDa' 0
      Rg $EXA 'TaskbarMn' 0
      Rg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Policies\Explorer' 'HideSCAMeetNow' 1
      Rg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Dsh' 'IsPrelaunchEnabled' 0
      Rg 'HKLM:\SOFTWARE\Policies\Microsoft\Dsh' 'AllowNewsAndInterests' 0
  ) `
  -Apply { Get-Process -Name 'Widgets','WidgetService','Win32Bridge.Server' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue; $null }

T -Id 'debloat-onedrive' -Cat $D -Name 'Uninstall OneDrive' -Tags optin -Risk Advanced -Explorer `
  -Desc 'Stops OneDrive, runs its per-user and per-machine uninstallers, blocks it from coming back (policy, update tasks, new-user setup entry), hides the Explorer sidebar entry and clears leftovers. Your files in the OneDrive folder are never deleted. Refuses to run while Desktop/Documents/Pictures are backed up into OneDrive: move them back first. Undo reinstalls it.' `
  -Reg @(
      Rg 'HKCU:\Software\Classes\CLSID\{018D5C66-4533-4307-9B53-224DE2ED1FE6}' 'System.IsPinnedToNameSpaceTree' 0
      Rg 'HKCU:\Software\Classes\Wow6432Node\CLSID\{018D5C66-4533-4307-9B53-224DE2ED1FE6}' 'System.IsPinnedToNameSpaceTree' 0
  ) `
  -Apply {
      $moved = @(Get-OneDriveRedirectedFolders)
      if ($moved.Count) {
          Write-Log '  NOT uninstalled: these folders are backed up into OneDrive and files may exist only in the cloud:' 'WARN'
          foreach ($m in $moved) { Write-Log "    $m" 'WARN' }
          Write-Log '  Open OneDrive > Settings > Sync and backup > Manage backup, stop backing them up, move the files back, then run this again.' 'WARN'
          return @{ Refused = $true; PolicyExisted = $false; PolicyValue = 0; Tasks = @() }
      }
      $pol = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\OneDrive'
      $snap = Get-RegSnapshot @{ P = $pol; N = 'DisableFileSyncNGSC' }
      $r = Uninstall-OneDrive
      Set-RegEntry $pol 'DisableFileSyncNGSC' 1
      @{ Refused = $false; PolicyExisted = [bool]$snap.Exists; PolicyValue = $snap.Value; Tasks = @($r.Tasks) }
  } `
  -Undo {
      param($d)
      if ($d -and $d.Refused) { return }
      $pol = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\OneDrive'
      if ($d -and $d.PolicyExisted) { Set-RegEntry $pol 'DisableFileSyncNGSC' $d.PolicyValue } else { Remove-RegEntry $pol 'DisableFileSyncNGSC' }
      foreach ($t in @($d.Tasks)) { if ($t) { Set-TaskEnabled $t $true } }
      Install-OneDrive
  } `
  -Test {
      -not (Test-OneDriveInstalled) -and ((Get-RegSnapshot @{ P = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\OneDrive'; N = 'DisableFileSyncNGSC' }).Value -eq 1)
  }

T -Id 'svc-manual' -Cat $D -Name 'Services: set unneeded services to Manual' -Tags max -SvcTol 0.9 `
  -Desc 'Moves rarely-needed services (diagnostic collectors, peer networking, touch keyboard, and similar) to Manual. They still start if something asks.' `
  -Svc @( $global:OptiServiceRecs | Where-Object { $_.Start -eq 3 } | ForEach-Object { Sx $_.Name 3 } )

T -Id 'svc-disable' -Cat $D -Name 'Services: disable truly useless services' -Tags max -Risk Moderate -SvcTol 0.9 `
  -Desc 'Disables Fax, Remote Registry, Retail Demo, Internet Connection Sharing, the graphics performance monitor, SNMP trap, Maps broker, Media Player sharing and similar.' `
  -Svc @( $global:OptiServiceRecs | Where-Object { $_.Start -eq 4 } | ForEach-Object { Sx $_.Name 4 } )

T -Id 'sto-reserved' -Cat $D -Name 'Disable Reserved Storage' -Tags optin -Risk Moderate `
  -Desc 'Gives back about 7 GB that Windows reserves for updates. Updates may fail on a nearly full disk. Undo restores the previous Reserved Storage state.' `
  -Snapshot {
      $o = Invoke-Native Dism.exe @('/Online', '/Get-ReservedStorageState')
      if ($o -match '(?i)Reserved storage is (Enabled|Disabled)') { @{ Prev = $Matches[1] } }
      elseif ($o -match '(?i)State\s*:\s*(Enabled|Disabled)') { @{ Prev = $Matches[1] } }
      else { throw "Could not read the Reserved Storage state. $o" }
  } `
  -Apply {
      param($d)
      $o = Invoke-Native Dism.exe @('/Online', '/Set-ReservedStorageState', '/State:Disabled')
      if ($global:OptiExit -ne 0) { throw "Could not disable Reserved Storage: $o" }
  } `
  -Undo {
      param($d)
      $prev = [string]$d.Prev
      if (-not $d -or $prev -notmatch '^(?i)(Enabled|Disabled)$') { throw 'The saved Reserved Storage state is missing or invalid.' }
      if ($prev -ieq 'Disabled') { return }
      $o = Invoke-Native Dism.exe @('/Online', '/Set-ReservedStorageState', '/State:Enabled')
      if ($global:OptiExit -ne 0) { throw "Could not restore Reserved Storage: $o" }
  } `
  -Test {
      $o = Invoke-Native Dism.exe @('/Online', '/Get-ReservedStorageState')
      $global:OptiExit -eq 0 -and $o -match '(?i)Reserved storage is Disabled|State\s*:\s*Disabled'
  }

# ======================================================================= INTERFACE
$I = 'Interface & Explorer'
T -Id 'ui-ext' -Cat $I -Name 'Show file extensions' -Tags safe -Explorer -Desc 'Always show .exe, .pdf, .zip... A basic security habit.' `
  -Reg @( Rg $EXA 'HideFileExt' 0 )
T -Id 'ui-hidden' -Cat $I -Name 'Show hidden files' -Explorer -Desc 'Show hidden files and folders in Explorer.' `
  -Reg @( Rg $EXA 'Hidden' 1 )
T -Id 'ui-thispc' -Conflict 'Explorer opens to' -Cat $I -Name 'Open Explorer to This PC' -Explorer -Desc 'Instead of Home/Quick access.' `
  -Reg @( Rg $EXA 'LaunchTo' 1 )
T -Id 'ui-nohome' -Conflict 'Explorer opens to' -Cat $I -Name 'Hide Home and Gallery in Explorer' -Explorer -Desc 'Removes the Home and Gallery entries from the navigation pane.' `
  -Reg @(
      Rg 'HKCU:\Software\Classes\CLSID\{e88865ea-0e1c-4e20-9aa6-edcd0212c87c}' 'System.IsPinnedToNameSpaceTree' 0
      Rg 'HKCU:\Software\Classes\CLSID\{f874310e-b6b7-47dc-bc84-b9e6b38f5903}' 'System.IsPinnedToNameSpaceTree' 0
      Rg $EXA 'LaunchTo' 1
  )
T -Id 'ui-classicmenu' -Cat $I -Name 'Classic right-click menu (Windows 11)' -Explorer -Risk Safe `
  -Desc 'Brings back the full context menu without "Show more options". Newer Windows 11 builds also need a second registration (from WinUtil and Win11Debloat); it is added only if missing and removed on undo only if Optimaxer added it.' `
  -Apply {
      $newer = 'HKCU:\Software\Classes\CLSID\{51668040-5e31-4023-bbe3-149163bd80f1}\InprocServer32'
      $madeNewer = -not (Test-Path -LiteralPath $newer)
      New-Item -Path 'HKCU:\Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\InprocServer32' -Force -Value '' | Out-Null
      if ($madeNewer) { New-Item -Path $newer -Force -Value '' | Out-Null }
      @{ MadeNewer = $madeNewer }
  } `
  -Undo  {
      param($d)
      Remove-Item -Path 'HKCU:\Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}' -Recurse -Force -ErrorAction SilentlyContinue
      # Records from before the newer registration carry no MadeNewer flag, so that key is left alone.
      if ($d -and $d.MadeNewer) { Remove-Item -LiteralPath 'HKCU:\Software\Classes\CLSID\{51668040-5e31-4023-bbe3-149163bd80f1}\InprocServer32' -Recurse -Force -ErrorAction SilentlyContinue }
  } `
  -Test  { Test-Path 'HKCU:\Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\InprocServer32' }
T -Id 'ui-dark' -Cat $I -Name 'Dark mode for apps and system' -Desc 'Dark theme for Windows and apps.' `
  -Reg @( Rg $PERS 'AppsUseLightTheme' 0; Rg $PERS 'SystemUsesLightTheme' 0 )
T -Id 'ui-taskbarleft' -Cat $I -Name 'Left-aligned taskbar' -Explorer -Desc 'Classic left taskbar alignment (Windows 11).' `
  -Reg @( Rg $EXA 'TaskbarAl' 0 )
T -Id 'ui-searchicon' -Conflict 'search style' -Cat $I -Name 'Hide taskbar search box' -Explorer -Desc 'Removes the search box from the taskbar (Win+S still works).' `
  -Reg @( Rg "$CV\Search" 'SearchboxTaskbarMode' 0 )
T -Id 'ui-taskview' -Cat $I -Name 'Hide Task View button' -Explorer -Desc 'Removes the Task View button from the taskbar.' `
  -Reg @( Rg $EXA 'ShowTaskViewButton' 0 )
T -Id 'ui-endtask' -Cat $I -Name 'End Task from taskbar right-click' -Tags max -Explorer -Desc 'Adds "End task" to the taskbar app context menu.' `
  -Reg @( Rg "$EXA\TaskbarDeveloperSettings" 'TaskbarEndTask' 1 )
T -Id 'ui-startrecs' -Cat $I -Name 'Start menu: hide recommendations' -Explorer -Desc 'Hides the Recommended tips/shortcuts and account notifications in Start.' `
  -Reg @( Rg $EXA 'Start_IrisRecommendations' 0; Rg $EXA 'Start_AccountNotifications' 0 )
T -Id 'ui-numlock' -Cat $I -Name 'Num Lock on at startup' -Desc 'Turn Num Lock on at sign-in.' `
  -Reg @( Rg 'HKCU:\Control Panel\Keyboard' 'InitialKeyboardIndicators' '2' 'String'; Rg 'HKU:\.DEFAULT\Control Panel\Keyboard' 'InitialKeyboardIndicators' '2' 'String' )
T -Id 'ui-longpaths' -Cat $I -Name 'Enable long file paths' -Tags max -Desc 'Lifts the 260-character path limit for apps that support it.' `
  -Reg @( Rg 'HKLM:\SYSTEM\CurrentControlSet\Control\FileSystem' 'LongPathsEnabled' 1 )
T -Id 'ui-nolock' -Cat $I -Name 'Disable lock screen' -Desc 'Skips the lock screen picture and goes straight to sign-in.' `
  -Reg @( Rg "$POL\Personalization" 'NoLockScreen' 1 )
T -Id 'ui-scrollbars' -Cat $I -Name 'Scrollbars always visible' -Desc 'Stops scrollbars hiding automatically.' `
  -Reg @( Rg 'HKCU:\Control Panel\Accessibility' 'DynamicScrollbars' 0 )
T -Id 'ui-verbosebsod' -Cat $I -Name 'Verbose blue-screen details' -Desc 'Shows technical parameters on BSOD for troubleshooting.' `
  -Reg @( Rg 'HKLM:\SYSTEM\CurrentControlSet\Control\CrashControl' 'DisplayParameters' 1 )

. "$PSScriptRoot\CatalogExtra.ps1"
. "$PSScriptRoot\CatalogSmart.ps1"
