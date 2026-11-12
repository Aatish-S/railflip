# RailFlip

Read and flip the GPU MUX on ASUS ROG laptops (built for the Strix G713PI) without Armoury Crate or G-Helper.

- `mux.ps1`: show the current mode, or switch with `-Ultimate` (RTX drives the screen directly) or `-Optimus` (hybrid, better battery). Add `-Restart` to reboot right away. A restart is always needed before the switch takes effect.
- `muxtray/`: a small Rust tray app (MuxTray) to watch and switch the MUX. Build it with `cargo build --release`.
- `gpulog.ps1`: logs GPU and hardware stats to `logs/*.csv`.

Close Armoury Crate and G-Helper first, so they don't overwrite the setting.
