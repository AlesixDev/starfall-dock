# Installs, updates or uninstalls starfall-dock for the current user.
# Does not need administrator rights.
#
#   powershell -ExecutionPolicy Bypass -File install.ps1
#   powershell -ExecutionPolicy Bypass -File install.ps1 -Uninstall
param([switch]$Uninstall)
$ErrorActionPreference = 'Stop'

$name = 'starfall-dock'
$dir = Join-Path $env:LOCALAPPDATA "Programs\$name"
$exe = Join-Path $dir "$name.exe"
$link = Join-Path ([Environment]::GetFolderPath('Programs')) "$name.lnk"
$current = 'HKCU:\Software\Microsoft\Windows\CurrentVersion'
$entry = "$current\Uninstall\$name"

# Asks it to quit the same way the dock menu does, so it restores the taskbar.
function Close-Dock {
    if (-not (Get-Process $name -ErrorAction SilentlyContinue)) { return }
    Add-Type -Namespace Starfall -Name Win -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)]
public static extern IntPtr FindWindowW(IntPtr cls, string title);
[DllImport("user32.dll")]
public static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
'@
    $hwnd = [Starfall.Win]::FindWindowW([IntPtr]::Zero, $name)
    if ($hwnd -ne [IntPtr]::Zero) {
        # WM_COMMAND with MENU_EXIT (src/shell.rs).
        [void][Starfall.Win]::PostMessageW($hwnd, 0x111, [IntPtr]1001, [IntPtr]::Zero)
    }
    for ($i = 0; $i -lt 50; $i++) {
        if (-not (Get-Process $name -ErrorAction SilentlyContinue)) { return }
        Start-Sleep -Milliseconds 200
    }
    throw "$name sigue abierto. Cerralo desde su menu (Salir) y proba de nuevo."
}

if ($Uninstall) {
    Close-Dock
    Remove-ItemProperty "$current\Run" $name -ErrorAction SilentlyContinue
    Remove-ItemProperty "$current\Explorer\StartupApproved\Run" $name -ErrorAction SilentlyContinue
    foreach ($path in $link, $entry, $dir) {
        if (Test-Path $path) { Remove-Item $path -Recurse -Force }
    }
    Write-Host "$name desinstalado. La configuracion sigue en $env:APPDATA\$name"
    return
}

Push-Location $PSScriptRoot
try {
    Close-Dock
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw 'Fallo la compilacion.' }
} finally {
    Pop-Location
}

New-Item -ItemType Directory -Force $dir | Out-Null
Copy-Item (Join-Path $PSScriptRoot "target\release\$name.exe") $exe -Force
Copy-Item $PSCommandPath (Join-Path $dir 'install.ps1') -Force

$shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
$shortcut.TargetPath = $exe
$shortcut.WorkingDirectory = $dir
$shortcut.Save()

# So that it shows up in Settings > Apps.
$version = (Select-String -Path (Join-Path $PSScriptRoot 'Cargo.toml') -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
New-Item $entry -Force | Out-Null
$values = @{
    DisplayName     = $name
    DisplayVersion  = $version
    DisplayIcon     = $exe
    InstallLocation = $dir
    UninstallString = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$dir\install.ps1`" -Uninstall"
}
foreach ($key in $values.Keys) { Set-ItemProperty $entry $key $values[$key] }
Set-ItemProperty $entry NoModify 1 -Type DWord
Set-ItemProperty $entry NoRepair 1 -Type DWord

Start-Process $exe
Write-Host "$name instalado en $dir"
