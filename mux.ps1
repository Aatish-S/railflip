<#
  mux.ps1 - Read or flip the GPU MUX on ASUS ROG laptops (target: Strix G713PI)
  Talks directly to the ASUS ACPI driver (\\.\ATKACPI), the same way G-Helper does.
  (The WMI route returned "Generic failure" on writes on this machine.)

  Usage:
    .\mux.ps1               # show current state
    .\mux.ps1 -Ultimate     # RTX 4070 drives the laptop screen directly (MUX = dGPU)
    .\mux.ps1 -Optimus      # back to hybrid (Radeon drives screen, better battery)
    add -Restart to reboot right away

  A restart is ALWAYS required before the switch takes effect.
  Close Armoury Crate / G-Helper first so they don't overwrite the setting.
#>
[CmdletBinding(DefaultParameterSetName = 'Status')]
param(
    [Parameter(ParameterSetName = 'Ultimate')][switch]$Ultimate,
    [Parameter(ParameterSetName = 'Optimus')][switch]$Optimus,
    [switch]$Restart
)

$ErrorActionPreference = 'Stop'

# ASUS ACPI device IDs
$ID_GPU_MUX = [uint32]0x00090016   # 0 = Ultimate (dGPU direct), 1 = Optimus/Standard
$ID_GPU_ECO = [uint32]0x00090020   # 1 = Eco (dGPU powered off), 0 = dGPU on

if (-not ('AsusAcpi' -as [type])) {
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class AsusAcpi {
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern IntPtr CreateFile(string name, uint access, uint share, IntPtr sa, uint disp, uint flags, IntPtr tmpl);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool DeviceIoControl(IntPtr h, uint code, byte[] inBuf, uint inLen, byte[] outBuf, uint outLen, ref uint ret, IntPtr ov);
    [DllImport("kernel32.dll")]
    static extern bool CloseHandle(IntPtr h);

    const uint IOCTL = 0x0022240C;
    const uint DSTS  = 0x53545344;  // "DSTS" get
    const uint DEVS  = 0x53564544;  // "DEVS" set

    static uint Call(uint method, uint id, uint value) {
        IntPtr h = CreateFile(@"\\.\ATKACPI", 0xC0000000, 3, IntPtr.Zero, 3, 0x80, IntPtr.Zero);
        if (h == new IntPtr(-1))
            throw new Exception("Cannot open ATKACPI driver (error " + Marshal.GetLastWin32Error() + "). Is ASUS System Control Interface installed?");
        try {
            byte[] inBuf = new byte[16];
            BitConverter.GetBytes(method).CopyTo(inBuf, 0);
            BitConverter.GetBytes(8u).CopyTo(inBuf, 4);
            BitConverter.GetBytes(id).CopyTo(inBuf, 8);
            BitConverter.GetBytes(value).CopyTo(inBuf, 12);
            byte[] outBuf = new byte[16]; uint ret = 0;
            if (!DeviceIoControl(h, IOCTL, inBuf, (uint)inBuf.Length, outBuf, (uint)outBuf.Length, ref ret, IntPtr.Zero))
                throw new Exception("DeviceIoControl failed (error " + Marshal.GetLastWin32Error() + ")");
            return BitConverter.ToUInt32(outBuf, 0);
        } finally { CloseHandle(h); }
    }
    public static uint Get(uint id)             { return Call(DSTS, id, 0); }
    public static uint Set(uint id, uint value) { return Call(DEVS, id, value); }
}
'@
}

function Get-AsusDevice([uint32]$Id) {
    [int64]$raw = [AsusAcpi]::Get($Id)
    if ($raw -eq 4294967294 -or ($raw -band 0x00010000) -eq 0) { return $null }  # not supported
    return [int]($raw -band 0xFFFF)
}

function Show-State {
    $mux = Get-AsusDevice $ID_GPU_MUX
    $eco = Get-AsusDevice $ID_GPU_ECO
    if ($null -eq $mux) { Write-Host 'MUX:  not reported by firmware' -ForegroundColor Red }
    elseif ($mux -eq 0) { Write-Host 'MUX:  ULTIMATE  (RTX 4070 drives the screen)' -ForegroundColor Green }
    else                { Write-Host 'MUX:  OPTIMUS   (Radeon drives the screen, RTX renders via it)' -ForegroundColor Yellow }
    if ($null -ne $eco) { Write-Host ("Eco:  {0}" -f $(if ($eco -eq 1) { 'ON (dGPU powered off)' } else { 'off' })) }
    return $mux
}

# --- main -----------------------------------------------------------------
Write-Host "`n== ASUS GPU MUX ==" -ForegroundColor Cyan
$current = Show-State
if ($null -eq $current) { throw 'This firmware does not expose the MUX control.' }

if (-not ($Ultimate -or $Optimus)) {
    Write-Host "`nRun with -Ultimate or -Optimus to switch."
    return
}

$target = if ($Ultimate) { 0 } else { 1 }
if ($current -eq $target) {
    Write-Host "`nAlready set to that mode. If the screen doesn't reflect it yet, restart." -ForegroundColor Green
    return
}

foreach ($p in 'ArmouryCrate', 'ArmouryCrate.UserSessionHelper', 'GHelper') {
    if (Get-Process -Name $p -ErrorAction SilentlyContinue) {
        Write-Warning "$p is running and may overwrite the MUX setting. Close it (tray icon > Exit) if the switch doesn't stick."
    }
}

# Ultimate needs the dGPU powered: turn Eco off first (same order G-Helper uses)
if ($Ultimate -and (Get-AsusDevice $ID_GPU_ECO) -eq 1) {
    Write-Host 'Turning Eco mode off first...'
    [void][AsusAcpi]::Set($ID_GPU_ECO, 0)
    Start-Sleep -Seconds 3
}

Write-Host ("`nSwitching MUX to {0}..." -f $(if ($Ultimate) { 'ULTIMATE' } else { 'OPTIMUS' }))
$res = [AsusAcpi]::Set($ID_GPU_MUX, [uint32]$target)
Write-Host ("Firmware returned: 0x{0:X8}  (1 = accepted)" -f $res)

$after = Get-AsusDevice $ID_GPU_MUX
if ($after -eq $target) {
    Write-Host 'MUX setting accepted. RESTART to apply.' -ForegroundColor Green
} elseif ($res -eq 1) {
    Write-Host 'Firmware accepted the command; it will apply on RESTART.' -ForegroundColor Green
} else {
    Write-Warning "Firmware did not confirm the switch (read-back: $after). Close Armoury Crate and try again."
}

if ($Restart) {
    Write-Host 'Restarting in 10 seconds (Ctrl+C to cancel)...'
    Start-Sleep -Seconds 10
    Restart-Computer -Force
}
