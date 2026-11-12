//! MuxTray - tiny tray app to monitor / switch the ASUS ROG GPU MUX.
//!
//! Talks directly to the ASUS ACPI driver (\\.\ATKACPI), same as G-Helper.
//!   * Tray icon colour: green = Ultimate (RTX direct), blue = Optimus (hybrid).
//!     A ring of a different colour = a switch is pending until restart.
//!   * Auto mode: plugged in -> Ultimate, on battery -> Optimus.
//!     It only *sets* the mode and tells you; it never restarts on its own.

#![windows_subsystem = "windows"]

use std::{
    mem::{size_of, zeroed},
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicIsize, AtomicU32, Ordering},
        Mutex,
    },
    time::{SystemTime, UNIX_EPOCH},
};
use windows_sys::core::GUID;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    Storage::FileSystem::*,
    System::{
        LibraryLoader::GetModuleHandleW, Power::*, Registry::*,
        SystemInformation::GetTickCount64, Threading::CreateMutexW, IO::DeviceIoControl,
    },
    UI::{Shell::*, WindowsAndMessaging::*},
};

// ---------------------------------------------------------------- ASUS ACPI
const DEV_MUX: u32 = 0x0009_0016; // 0 = Ultimate, 1 = Optimus
const DEV_ECO: u32 = 0x0009_0020; // 1 = Eco (dGPU off)
const DEV_PERF: u32 = 0x0012_0075; // 0 = Performance, 1 = Turbo, 2 = Silent
const DEV_CPU_TEMP: u32 = 0x0012_0094;
const DEV_CPU_FAN: u32 = 0x0011_0013;
const DEV_GPU_FAN: u32 = 0x0011_0014;
const DSTS: u32 = 0x5354_5344;
const DEVS: u32 = 0x5356_4544;
const IOCTL_ATK: u32 = 0x0022_240C;

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn acpi(method: u32, id: u32, val: u32) -> Option<u32> {
    unsafe {
        let path = w(r"\\.\ATKACPI");
        let h = CreateFileW(
            path.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut inb = [0u8; 16];
        inb[0..4].copy_from_slice(&method.to_le_bytes());
        inb[4..8].copy_from_slice(&8u32.to_le_bytes());
        inb[8..12].copy_from_slice(&id.to_le_bytes());
        inb[12..16].copy_from_slice(&val.to_le_bytes());
        let mut out = [0u8; 16];
        let mut ret = 0u32;
        let ok = DeviceIoControl(
            h, IOCTL_ATK, inb.as_ptr().cast(), 16, out.as_mut_ptr().cast(), 16, &mut ret, null_mut(),
        );
        CloseHandle(h);
        (ok != 0).then(|| u32::from_le_bytes([out[0], out[1], out[2], out[3]]))
    }
}

fn dev_get(id: u32) -> Option<u32> {
    acpi(DSTS, id, 0).filter(|r| *r != 0xFFFF_FFFE && r & 0x1_0000 != 0).map(|r| r & 0xFFFF)
}

/// (cpu temp C, cpu fan rpm, gpu fan rpm)
fn sensors() -> (u32, u32, u32) {
    let t = acpi(DSTS, DEV_CPU_TEMP, 0).unwrap_or(0) & 0xFF;
    let cf = (acpi(DSTS, DEV_CPU_FAN, 0).unwrap_or(0) & 0xFFFF) * 100;
    let gf = (acpi(DSTS, DEV_GPU_FAN, 0).unwrap_or(0) & 0xFFFF) * 100;
    (t, cf, gf)
}

const PERF_MODES: [(u8, &str); 3] = [(2, "Silent"), (0, "Performance"), (1, "Turbo")];

fn perf_name(v: u8) -> &'static str {
    PERF_MODES.iter().find(|(c, _)| *c == v).map(|(_, n)| *n).unwrap_or("?")
}

fn set_perf(v: u8) -> bool {
    let ok = acpi(DEVS, DEV_PERF, v as u32).is_some();
    if ok {
        ST.lock().unwrap().perf = Some(v);
        save_cfg();
        update_tray(NIM_MODIFY);
    }
    ok
}

// ---------------------------------------------------------------- CPU boost
// Windows power setting "Processor performance boost mode" on the active plan.
// 0 = Disabled (cooler), 2 = Aggressive (Windows/ASUS default here).
const SUB_PROCESSOR: GUID = GUID::from_u128(0x54533251_82be_4824_96c1_47b60b740d00);
const PERF_BOOST_MODE: GUID = GUID::from_u128(0xbe337238_0d82_4146_a960_4f3749d470c7);
const BOOST_ON_VALUE: u32 = 2;

fn active_scheme() -> Option<GUID> {
    unsafe {
        let mut p: *mut GUID = null_mut();
        if PowerGetActiveScheme(null_mut(), &mut p) != 0 || p.is_null() {
            return None;
        }
        let g = *p;
        LocalFree(p.cast());
        Some(g)
    }
}

fn boost_value() -> Option<u32> {
    let s = active_scheme()?;
    let mut v = 0u32;
    (unsafe { PowerReadACValueIndex(null_mut(), &s, &SUB_PROCESSOR, &PERF_BOOST_MODE, &mut v) } == 0).then_some(v)
}

fn write_boost(v: u32) -> bool {
    let Some(s) = active_scheme() else { return false };
    unsafe {
        let a = PowerWriteACValueIndex(null_mut(), &s, &SUB_PROCESSOR, &PERF_BOOST_MODE, v);
        let d = PowerWriteDCValueIndex(null_mut(), &s, &SUB_PROCESSOR, &PERF_BOOST_MODE, v);
        PowerSetActiveScheme(null_mut(), &s); // re-activate so it takes effect now
        a == 0 && d == 0
    }
}

/// Make the active plan match the user's boost choice (ASUS swaps plans on fan-mode change).
fn enforce_boost() {
    if snap().boost_off && boost_value().is_some_and(|v| v != 0) {
        write_boost(0);
    }
}

// ---------------------------------------------------------------- state
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Ultimate,
    Optimus,
}
impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Ultimate => "Ultimate",
            Mode::Optimus => "Optimus",
        }
    }
    fn code(self) -> char {
        match self {
            Mode::Ultimate => 'u',
            Mode::Optimus => 'o',
        }
    }
}

#[derive(Clone, Copy)]
struct State {
    active: Option<Mode>,
    pending: Option<Mode>,
    auto: bool,
    on_ac: bool,
    perf: Option<u8>,
    boost_off: bool,
    cpu_temp: u32,
    cpu_fan: u32,
    gpu_fan: u32,
}

static ST: Mutex<State> = Mutex::new(State {
    active: None, pending: None, auto: false, on_ac: true,
    perf: None, boost_off: false, cpu_temp: 0, cpu_fan: 0, gpu_fan: 0,
});
static HWND_G: AtomicIsize = AtomicIsize::new(0);
static ICON_G: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_MSG: AtomicU32 = AtomicU32::new(0);

fn snap() -> State {
    *ST.lock().unwrap()
}
fn hwnd() -> HWND {
    HWND_G.load(Ordering::Relaxed) as HWND
}

fn boot_time() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    now.saturating_sub(unsafe { GetTickCount64() } / 1000)
}

// ---------------------------------------------------------------- config
fn cfg_path() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("MuxTray").join("config.txt")
}

fn load_cfg() {
    let Ok(txt) = std::fs::read_to_string(cfg_path()) else { return };
    let (mut pending, mut boot) = (None, 0u64);
    let mut st = ST.lock().unwrap();
    for line in txt.lines() {
        match line.split_once('=') {
            Some(("auto", v)) => st.auto = v.trim() == "1",
            Some(("pending", v)) => {
                pending = match v.trim() {
                    "u" => Some(Mode::Ultimate),
                    "o" => Some(Mode::Optimus),
                    _ => None,
                }
            }
            Some(("boot", v)) => boot = v.trim().parse().unwrap_or(0),
            Some(("perf", v)) => st.perf = v.trim().parse().ok().filter(|p: &u8| *p <= 2),
            Some(("boost_off", v)) => st.boost_off = v.trim() == "1",
            _ => {}
        }
    }
    // a pending switch only counts if we haven't rebooted since
    if boot.abs_diff(boot_time()) < 120 {
        st.pending = pending;
    }
}

fn save_cfg() {
    let s = snap();
    let p = cfg_path();
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    let _ = std::fs::write(
        p,
        format!(
            "auto={}\npending={}\nboot={}\nperf={}\nboost_off={}\n",
            s.auto as u8,
            s.pending.map(|m| m.code()).unwrap_or('-'),
            boot_time(),
            s.perf.map(|p| p.to_string()).unwrap_or_else(|| "-".into()),
            s.boost_off as u8
        ),
    );
}

// ---------------------------------------------------------------- autostart
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VAL: &str = "MuxTray";

fn autostart_on() -> bool {
    unsafe {
        let (k, v) = (w(RUN_KEY), w(RUN_VAL));
        RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), null_mut())
            == ERROR_SUCCESS
    }
}

fn set_autostart(on: bool) {
    unsafe {
        let (k, v) = (w(RUN_KEY), w(RUN_VAL));
        if on {
            let exe = std::env::current_exe().unwrap_or_default();
            let data = w(&format!("\"{}\"", exe.display()));
            RegSetKeyValueW(
                HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr(), REG_SZ,
                data.as_ptr().cast(), (data.len() * 2) as u32,
            );
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr());
        }
    }
}

// ---------------------------------------------------------------- logic
fn refresh() {
    let active = dev_get(DEV_MUX).map(|v| if v == 0 { Mode::Ultimate } else { Mode::Optimus });
    let mut ps: SYSTEM_POWER_STATUS = unsafe { zeroed() };
    let on_ac = unsafe { GetSystemPowerStatus(&mut ps) } != 0 && ps.ACLineStatus == 1;
    let (t, cf, gf) = sensors();
    let mut st = ST.lock().unwrap();
    st.active = active;
    st.on_ac = on_ac;
    st.cpu_temp = t;
    st.cpu_fan = cf;
    st.gpu_fan = gf;
    if st.pending.is_some() && st.pending == st.active {
        st.pending = None;
    }
}

/// Write the MUX setting. Returns true if firmware accepted it.
fn apply(m: Mode) -> bool {
    if m == Mode::Ultimate && dev_get(DEV_ECO) == Some(1) {
        acpi(DEVS, DEV_ECO, 0);
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
    let ok = acpi(DEVS, DEV_MUX, if m == Mode::Ultimate { 0 } else { 1 }) == Some(1);
    if ok {
        let mut st = ST.lock().unwrap();
        st.pending = if st.active == Some(m) { None } else { Some(m) };
    }
    save_cfg();
    update_tray(NIM_MODIFY);
    ok
}

fn auto_eval() {
    refresh();
    let s = snap();
    if !s.auto || s.active.is_none() {
        return;
    }
    let want = if s.on_ac { Mode::Ultimate } else { Mode::Optimus };
    if s.pending.or(s.active) == Some(want) {
        return;
    }
    if apply(want) {
        let why = if s.on_ac { "Plugged in" } else { "On battery" };
        notify(
            &format!("{why}: set to {}", want.name()),
            "Restart when convenient to apply it (right-click the tray icon > Restart now).",
        );
    } else {
        notify("MUX switch failed", "Firmware refused the change. Is Armoury Crate interfering?");
    }
}

fn restart() {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("shutdown")
        .args(["/r", "/t", "5", "/c", "MuxTray: restarting to apply GPU mode"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn();
}

// ---------------------------------------------------------------- tray UI
const WM_TRAY: u32 = WM_APP + 1;
const T_REFRESH: usize = 1;
const T_AUTO: usize = 2;
const PBT_APMPOWERSTATUSCHANGE: usize = 0x000A;

const GREEN: u32 = 0x22C55E;
const BLUE: u32 = 0x3B82F6;
const GRAY: u32 = 0x9CA3AF;

fn color(m: Option<Mode>) -> u32 {
    match m {
        Some(Mode::Ultimate) => GREEN,
        Some(Mode::Optimus) => BLUE,
        None => GRAY,
    }
}

/// Round icon: inner = active mode colour, outer ring = pending colour.
unsafe fn make_icon(outer: u32, inner: u32) -> HICON {
    let n = GetSystemMetrics(SM_CXSMICON).max(16) as usize;
    let c = (n as f32 - 1.0) / 2.0;
    let r_out = n as f32 / 2.0 - 0.5;
    let r_in = if outer != inner { r_out * 0.55 } else { r_out };
    let mut px = vec![0u32; n * n];
    for y in 0..n {
        for x in 0..n {
            let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt();
            let a = (r_out + 0.5 - d).clamp(0.0, 1.0);
            if a <= 0.0 {
                continue;
            }
            let t = (r_in + 0.5 - d).clamp(0.0, 1.0);
            let mix = |sh: u32| {
                let o = ((outer >> sh) & 0xFF) as f32;
                let i = ((inner >> sh) & 0xFF) as f32;
                ((o + (i - o) * t) as u32) << sh
            };
            px[y * n + x] = ((a * 255.0) as u32) << 24 | mix(16) | mix(8) | mix(0);
        }
    }
    let color_bm = CreateBitmap(n as i32, n as i32, 1, 32, px.as_ptr().cast());
    let mask = vec![0u8; ((n + 15) / 16) * 2 * n];
    let mask_bm = CreateBitmap(n as i32, n as i32, 1, 1, mask.as_ptr().cast());
    let ii = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask_bm, hbmColor: color_bm };
    let icon = CreateIconIndirect(&ii);
    DeleteObject(color_bm);
    DeleteObject(mask_bm);
    icon
}

fn copy_w(dst: &mut [u16], s: &str) {
    let v: Vec<u16> = s.encode_utf16().take(dst.len() - 1).collect();
    dst[..v.len()].copy_from_slice(&v);
    dst[v.len()] = 0;
}

unsafe fn base_nid() -> NOTIFYICONDATAW {
    let mut n: NOTIFYICONDATAW = zeroed();
    n.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = hwnd();
    n.uID = 1;
    n
}

fn tooltip(s: &State) -> String {
    let mut t = format!(
        "GPU MUX: {}\n{}",
        s.active.map(|m| m.name()).unwrap_or("unknown"),
        if s.on_ac { "Plugged in" } else { "On battery" }
    );
    if let Some(p) = s.pending {
        t += &format!("\nPending: {} (restart)", p.name());
    }
    if s.auto {
        t += "\nAuto: on";
    }
    if let Some(p) = s.perf {
        t += &format!("\nFan mode: {}", perf_name(p));
    }
    if s.boost_off {
        t += "\nCPU boost: off";
    }
    t += &format!("\nCPU {}\u{00B0}C  fans {}/{} rpm", s.cpu_temp, s.cpu_fan, s.gpu_fan);
    t
}

fn update_tray(op: NOTIFY_ICON_MESSAGE) {
    unsafe {
        let s = snap();
        let icon = make_icon(color(s.pending.or(s.active)), color(s.active));
        let mut n = base_nid();
        n.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        n.uCallbackMessage = WM_TRAY;
        n.hIcon = icon;
        copy_w(&mut n.szTip, &tooltip(&s));
        Shell_NotifyIconW(op, &n);
        let old = ICON_G.swap(icon as isize, Ordering::Relaxed);
        if old != 0 {
            DestroyIcon(old as HICON);
        }
    }
}

fn notify(title: &str, msg: &str) {
    unsafe {
        let mut n = base_nid();
        n.uFlags = NIF_INFO;
        n.dwInfoFlags = NIIF_INFO;
        copy_w(&mut n.szInfoTitle, title);
        copy_w(&mut n.szInfo, msg);
        Shell_NotifyIconW(NIM_MODIFY, &n);
    }
}

fn ask(title: &str, msg: &str) -> bool {
    unsafe {
        let (t, m) = (w(title), w(msg));
        MessageBoxW(hwnd(), m.as_ptr(), t.as_ptr(), MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND) == IDYES
    }
}

unsafe fn menu_item(m: HMENU, flags: u32, id: usize, text: &str) {
    let t = w(text);
    AppendMenuW(m, flags, id, if text.is_empty() { null() } else { t.as_ptr() });
}

unsafe fn show_menu() {
    refresh();
    update_tray(NIM_MODIFY);
    let s = snap();
    let chk = |b: bool| if b { MF_CHECKED } else { MF_UNCHECKED };
    let target = s.pending.or(s.active);

    let m = CreatePopupMenu();
    menu_item(m, MF_STRING | MF_GRAYED, 0, &format!(
        "Active: {}   |   {}",
        s.active.map(|m| m.name()).unwrap_or("unknown"),
        if s.on_ac { "plugged in" } else { "battery" }
    ));
    if let Some(p) = s.pending {
        menu_item(m, MF_STRING | MF_GRAYED, 0, &format!("Pending: {} - restart to apply", p.name()));
    }
    menu_item(m, MF_SEPARATOR, 0, "");
    menu_item(m, MF_STRING | chk(target == Some(Mode::Ultimate)), 1, "Ultimate  (RTX 4070 direct, gaming)");
    menu_item(m, MF_STRING | chk(target == Some(Mode::Optimus)), 2, "Optimus  (hybrid, battery)");
    menu_item(m, MF_SEPARATOR, 0, "");
    menu_item(m, MF_STRING | MF_GRAYED, 0, &format!(
        "Fans: CPU {}\u{00B0}C   |   {} / {} rpm", s.cpu_temp, s.cpu_fan, s.gpu_fan
    ));
    for (code, name) in PERF_MODES {
        menu_item(m, MF_STRING | chk(s.perf == Some(code)), 10 + code as usize, name);
    }
    menu_item(m, MF_SEPARATOR, 0, "");
    menu_item(m, MF_STRING | chk(!s.boost_off), 7, "CPU boost  (untick = ~10-15\u{00B0}C cooler)");
    menu_item(m, MF_SEPARATOR, 0, "");
    menu_item(m, MF_STRING | chk(s.auto), 3, "Auto: plugged in = Ultimate, battery = Optimus");
    menu_item(m, MF_STRING | chk(autostart_on()), 4, "Start with Windows");
    menu_item(m, MF_SEPARATOR, 0, "");
    menu_item(m, MF_STRING | if s.pending.is_some() { 0 } else { MF_GRAYED }, 5, "Restart now to apply");
    menu_item(m, MF_STRING, 6, "Exit");

    let mut pt: POINT = zeroed();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd());
    let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd(), null());
    PostMessageW(hwnd(), WM_NULL, 0, 0);
    DestroyMenu(m);

    match cmd {
        1 | 2 => {
            let mode = if cmd == 1 { Mode::Ultimate } else { Mode::Optimus };
            if !apply(mode) {
                notify("MUX switch failed", "Firmware refused the change. Close Armoury Crate and try again.");
            } else if snap().pending.is_some()
                && ask("MuxTray", &format!("{} mode is set.\n\nRestart now to apply it?", mode.name()))
            {
                restart();
            }
        }
        3 => {
            let on = {
                let mut st = ST.lock().unwrap();
                st.auto = !st.auto;
                st.auto
            };
            save_cfg();
            update_tray(NIM_MODIFY);
            if on {
                auto_eval();
            }
        }
        4 => set_autostart(!autostart_on()),
        7 => {
            let off = !snap().boost_off;
            if write_boost(if off { 0 } else { BOOST_ON_VALUE }) {
                ST.lock().unwrap().boost_off = off;
                save_cfg();
                update_tray(NIM_MODIFY);
                notify(
                    if off { "CPU boost: OFF" } else { "CPU boost: ON" },
                    if off { "Cooler and quieter, slightly lower peak clocks." } else { "Full boost clocks restored." },
                );
            } else {
                notify("CPU boost change failed", "Windows refused the power-plan change.");
            }
        }
        10..=12 => {
            let v = (cmd - 10) as u8;
            if set_perf(v) {
                notify(&format!("Fan mode: {}", perf_name(v)), "Applied.");
            } else {
                notify("Fan mode failed", "Firmware refused the change.");
            }
        }
        5 => {
            if ask("MuxTray", "Restart now? Save your work first.") {
                restart();
            }
        }
        6 => {
            DestroyWindow(hwnd());
        }
        _ => {}
    }
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            let ev = (lp as u32) & 0xFFFF;
            if ev == WM_RBUTTONUP || ev == WM_LBUTTONUP {
                show_menu();
            }
            0
        }
        WM_TIMER => {
            if wp == T_AUTO {
                KillTimer(h, T_AUTO);
                auto_eval();
            } else {
                refresh();
                enforce_boost();
                update_tray(NIM_MODIFY);
            }
            0
        }
        WM_POWERBROADCAST => {
            if wp == PBT_APMPOWERSTATUSCHANGE {
                refresh();
                // firmware may reset the fan mode on plug/unplug: re-apply ours
                if let Some(p) = snap().perf {
                    acpi(DEVS, DEV_PERF, p as u32);
                }
                update_tray(NIM_MODIFY);
                if snap().auto {
                    // wait 10 s so a quick plug/unplug doesn't flip it
                    SetTimer(h, T_AUTO, 10_000, None);
                }
            }
            1
        }
        WM_DESTROY => {
            let n = base_nid();
            Shell_NotifyIconW(NIM_DELETE, &n);
            PostQuitMessage(0);
            0
        }
        _ if msg != 0 && msg == TASKBAR_MSG.load(Ordering::Relaxed) => {
            update_tray(NIM_ADD); // Explorer restarted
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

fn main() {
    unsafe {
        let mx = w("Local\\MuxTraySingleInstance");
        CreateMutexW(null(), 0, mx.as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        if dev_get(DEV_MUX).is_none() {
            let (t, m) = (w("MuxTray"), w("ASUS MUX control not found.\n\nIs ASUS System Control Interface installed?"));
            MessageBoxW(null_mut(), m.as_ptr(), t.as_ptr(), MB_OK | MB_ICONERROR);
            return;
        }
        load_cfg();
        TASKBAR_MSG.store(RegisterWindowMessageW(w("TaskbarCreated").as_ptr()), Ordering::Relaxed);

        let hinst = GetModuleHandleW(null());
        let cls = w("MuxTrayWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: cls.as_ptr(),
            ..zeroed()
        };
        RegisterClassW(&wc);
        // real (hidden) top-level window so we receive power broadcasts
        let h = CreateWindowExW(
            0, cls.as_ptr(), cls.as_ptr(), WS_OVERLAPPED, 0, 0, 0, 0,
            null_mut(), null_mut(), hinst, null(),
        );
        HWND_G.store(h as isize, Ordering::Relaxed);

        if let Some(p) = snap().perf {
            acpi(DEVS, DEV_PERF, p as u32); // restore last chosen fan mode
        }
        enforce_boost();
        refresh();
        update_tray(NIM_ADD);
        SetTimer(h, T_REFRESH, 5_000, None);
        if snap().auto {
            SetTimer(h, T_AUTO, 10_000, None);
        }

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
