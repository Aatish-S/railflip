# RailFlip

Read and flip the GPU MUX on ASUS ROG laptops without Armoury Crate or G-Helper.
It talks to the ASUS ACPI driver (`\\.\ATKACPI`) directly, the same way G-Helper does.

> **Use at your own risk.** This changes firmware settings on your laptop. It was built for and
> tested on one machine, a ROG Strix G713PI with an RTX 4070. Other models may behave differently.

## Requirements

- Windows, on an ASUS ROG laptop with **ASUS System Control Interface** installed
- Close Armoury Crate and G-Helper first, so they don't overwrite the setting

## Command line

```powershell
.\mux.ps1                      # show the current mode
.\mux.ps1 -Ultimate            # NVIDIA GPU drives the screen directly (gaming)
.\mux.ps1 -Optimus             # hybrid graphics (better battery)
.\mux.ps1 -Ultimate -Restart   # switch and reboot right away
```

A restart is always needed before a switch takes effect.

## Tray app (MuxTray)

A small Rust app that does the same from the system tray:

```powershell
cd muxtray
cargo build --release
```

Right-click the tray icon to:

- switch between Ultimate and Optimus, or switch automatically (plugged in or on battery)
- see the CPU temperature and fan speeds, and pick a fan mode
- turn CPU boost off for lower temperatures
- log temperatures, clocks and power to a `logs` folder every 5 seconds (on by default; untick to stop)
- start with Windows

`gpulog.ps1` is the older standalone version of the logger.

## Licence

MIT (`LICENSE`).
