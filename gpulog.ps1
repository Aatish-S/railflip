Add-Type -TypeDefinition @"
using System; using System.Runtime.InteropServices;
public static class AtkL {
  [DllImport("kernel32.dll", SetLastError=true, CharSet=CharSet.Unicode)] static extern IntPtr CreateFile(string n, uint a, uint s, IntPtr sa, uint c, uint f, IntPtr t);
  [DllImport("kernel32.dll", SetLastError=true)] static extern bool DeviceIoControl(IntPtr h, uint code, byte[] i, uint il, byte[] o, uint ol, ref uint r, IntPtr ov);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  public static uint Get(uint id) { IntPtr h = CreateFile(@"\\.\ATKACPI", 0xC0000000, 3, IntPtr.Zero, 3, 0x80, IntPtr.Zero);
    byte[] b = new byte[16]; BitConverter.GetBytes(0x53545344u).CopyTo(b,0); BitConverter.GetBytes(8u).CopyTo(b,4); BitConverter.GetBytes(id).CopyTo(b,8);
    byte[] o = new byte[16]; uint r=0; DeviceIoControl(h,0x0022240C,b,16,o,16,ref r,IntPtr.Zero); CloseHandle(h); return BitConverter.ToUInt32(o,0); }
}
"@
$q = 'timestamp,temperature.gpu,power.draw,clocks.gr,utilization.gpu,pstate,clocks_event_reasons.active'
$dir = Join-Path $PSScriptRoot 'logs'
New-Item -ItemType Directory -Force $dir | Out-Null
$log = Join-Path $dir "hw-$(Get-Date -Format yyyyMMdd-HHmm).csv"
"timestamp,gpu_temp_C,power_W,clock_MHz,util_pct,pstate,throttle,cpu_temp_C,cpu_load_pct,cpu_fan_rpm,gpu_fan_rpm,cpu_clock_MHz" | Set-Content $log
$cnt = New-Object System.Diagnostics.PerformanceCounter('Processor Information','% Processor Utility','_Total')
[void]$cnt.NextValue()
# Approx. effective CPU clock = (% Processor Performance / 100) * nominal MHz. Appended as the LAST column so older parsers still work.
$perf = New-Object System.Diagnostics.PerformanceCounter('Processor Information','% Processor Performance','_Total')
[void]$perf.NextValue()
$baseMhz = (Get-CimInstance Win32_Processor | Select-Object -First 1).MaxClockSpeed
while ($true) {
  $g = (& nvidia-smi --query-gpu=$q --format=csv,noheader,nounits) -join ''
  $c = [AtkL]::Get(0x00120094) -band 0xFF
  $cf = ([AtkL]::Get(0x00110013) -band 0xFFFF) * 100
  $gf = ([AtkL]::Get(0x00110014) -band 0xFFFF) * 100
  $cc = [math]::Round($perf.NextValue() / 100 * $baseMhz)
  Add-Content -Path $log -Value ("{0}, {1}, {2:N0}, {3}, {4}, {5}" -f $g, $c, $cnt.NextValue(), $cf, $gf, $cc)
  Start-Sleep -Seconds 5
}
