<h1 align="center">niri-GoldenGate</h1>
<p align="center">A fork of <a href="https://github.com/niri-wm/niri">niri</a> featuring a built-in 1:1 attempt at iOS 27 Liquid Glass.</p>
<p align="center">
    <a href="https://github.com/niri-wm/niri/blob/main/LICENSE"><img alt="License" src="https://img.shields.io/github/license/niri-wm/niri"></a>
</p>

## What is niri-GoldenGate?

**niri-GoldenGate** is a drop-in fork of the [niri](https://github.com/niri-wm/niri) scrollable-tiling Wayland compositor that adds a compositor-level **1:1 attempt at iOS 27 Liquid Glass** for any Wayland desktop shell, panel, launcher, or translucent window.

Because the effect lives inside the compositor rather than a specific toolkit, it works with **any** niri-compatible shell or app—including **Waybar**, **Quickshell** (DankMaterialShell, Noctalia, Caelestia, custom shells), **AGS / Astal**, **Fuzzel / Rofi**, **SwayNC**, and translucent terminals (**Alacritty**, **Kitty**, **Ghostty**, **Foot**).

### Highlights over upstream niri
- **Built-in iOS 27 Liquid Glass shader** rendered live behind windows and layer-shell surfaces (`ext-background-effect-v1` and `window-rule` / `layer-rule` `background-effect {}`), with live-reloadable KDL configuration and instant fallback to stock niri blur (`liquid-glass false`).
- **Universal rounded-pill recovery** from Wayland `ext-background-effect-v1` blur regions across Qt, GTK/Cairo, and Pixman clients, with cached per-surface pill extraction.
- **Reliable blur region commits** using Smithay's double-buffered transaction state so dmabuf-blocked frames never leave lingering glass/blur artifacts behind closed popups or launchers.
- **Optional fade-in blur and progressive blur** configurable globally in `blur {}` or per-rule in `background-effect {}`.

## Building & Installing

`niri-GoldenGate` installs as a drop-in `niri` binary (all existing configs, `niri-session`, `niri.service`, and `niri msg` commands continue to work unchanged).

### From source (Cargo)
```bash
cargo build --release
sudo install -m 755 target/release/niri /usr/local/bin/niri
```

*(Requires the same build dependencies as upstream niri: Rust 1.85+, `clang`, `pkg-config`, `wayland`, `libxkbcommon`, `libinput`, `libdisplay-info`, `mesa`/`libgbm`, `seatd`, `pango`, `cairo`, `dbus`, `pipewire`, `systemd`.)*

### Nix Flake
```bash
nix build
```

## Quick Configuration

Liquid Glass is enabled by default for any surface using blur. Customize it in `~/.config/niri/config.kdl` (see [`docs/examples/liquid-glass.kdl`](docs/examples/liquid-glass.kdl) for full shell recipes):

```kdl
blur {
    passes 3
    offset 3.0
    noise 0.015
    saturation 1.35

    liquid-glass true
    glass-tint 0.38          // 0.0 (clear) .. 1.0 (frosted)
    glass-refraction 1.0     // edge refraction strength (0.0 disables)
    glass-rims true          // glass edge highlights
    glass-dark-mode true     // false for light mode
    fade-in-blur true
    fade-in-blur-duration 340
}

// Example: live glass behind translucent terminals
window-rule {
    match app-id=r#"^(Alacritty|kitty|com\.mitchellh\.ghostty|org\.wezfurlong\.wezterm|foot)$"#
    background-effect {
        blur true
        xray false
    }
}

// Example: live glass behind Waybar, Fuzzel, SwayNC, or Quickshell bars
layer-rule {
    match namespace=r#"^(waybar|launcher|swaync-control-center|swaync-notification-window)$"#
    background-effect {
        blur true
        xray false
    }
}
```

> **Tip for desktop shells:** Make your bar/popup backgrounds transparent (or very low alpha) so the compositor glass shows through cleanly. For shells that already publish `ext-background-effect-v1` blur regions (e.g. Quickshell / DMS / Noctalia), only `xray false` is needed on their `layer-rule`.

To fall back to stock niri blur globally or on a specific rule, set `liquid-glass false`.

---

## Upstream niri

Everything below applies directly from upstream [niri-wm/niri](https://github.com/niri-wm/niri):

<p align="center">
    <a href="https://niri-wm.github.io/niri/Getting-Started.html">Getting Started</a> | <a href="https://niri-wm.github.io/niri/Configuration%3A-Introduction.html">Configuration</a> | <a href="https://github.com/niri-wm/niri/discussions/325">Setup&nbsp;Showcase</a>
</p>

<img width="1280" height="720" alt="niri with a few windows open" src="https://github.com/user-attachments/assets/dea5909e-1859-4aaa-9d88-d37f9663e00b" />

## About

Windows are arranged in columns on an infinite strip going to the right.
Opening a new window never causes existing windows to resize.

Every monitor has its own separate window strip.
Windows can never "overflow" onto an adjacent monitor.

Workspaces are dynamic and arranged vertically.
Every monitor has an independent set of workspaces, and there's always one empty workspace present all the way down.

The workspace arrangement is preserved across disconnecting and connecting monitors where it makes sense.
When a monitor disconnects, its workspaces will move to another monitor, but upon reconnection they will move back to the original monitor.

## Features

- Built from the ground up for scrollable tiling
- [Dynamic workspaces](https://niri-wm.github.io/niri/Workspaces.html) like in GNOME
- An [Overview](https://github.com/user-attachments/assets/379a5d1f-acdb-4c11-b36c-e85fd91f0995) that zooms out workspaces and windows
- Built-in screenshot UI
- Monitor and window screencasting through xdg-desktop-portal-gnome
    - You can [block out](https://niri-wm.github.io/niri/Configuration%3A-Window-Rules.html#block-out-from) sensitive windows from screencasts
    - [Dynamic cast target](https://niri-wm.github.io/niri/Screencasting.html#dynamic-screencast-target) that can change what it shows on the go
- [Touchpad](https://github.com/niri-wm/niri/assets/1794388/946a910e-9bec-4cd1-a923-4a9421707515) and [mouse](https://github.com/niri-wm/niri/assets/1794388/8464e65d-4bf2-44fa-8c8e-5883355bd000) gestures
- Group windows into [tabs](https://niri-wm.github.io/niri/Tabs.html)
- Configurable layout: gaps, borders, struts, window sizes
- [Gradient borders](https://niri-wm.github.io/niri/Configuration%3A-Layout.html#gradients) with Oklab and Oklch support
- [Background blur](https://niri-wm.github.io/niri/Window-Effects.html) for windows and layer-shell surfaces
- [Animations](https://github.com/niri-wm/niri/assets/1794388/ce178da2-af9e-4c51-876f-8709c241d95e) with support for [custom shaders](https://github.com/niri-wm/niri/assets/1794388/27a238d6-0a22-4692-b794-30dc7a626fad)
- Live-reloading config
- Works with [screen readers](https://niri-wm.github.io/niri/Accessibility.html)

## Video Demo

https://github.com/niri-wm/niri/assets/1794388/bce834b0-f205-434e-a027-b373495f9729

Also check out this video from Brodie Robertson that showcases a lot of the niri functionality: [Niri Is My New Favorite Wayland Compositor](https://youtu.be/DeYx2exm04M)

## Status

Niri is stable for day-to-day use and does most things expected of a Wayland compositor.
Many people are daily-driving niri, and are happy to help in our [Matrix channel].

Give it a try!
Follow the instructions on the [Getting Started](https://niri-wm.github.io/niri/Getting-Started.html) page.
Grab a desktop shell like [DankMaterialShell] or [Noctalia] (or build a more traditional setup): niri by itself is not a complete desktop environment.
Also check out [awesome-niri], a list of niri-related links and projects.

Here are some points you may have questions about:

- **Multi-monitor**: yes, a core part of the design from the very start. Mixed DPI works.
- **Fractional scaling**: yes, plus all niri UI stays pixel-perfect.
- **NVIDIA**: seems to work fine.
- **Floating windows**: yes, starting from niri 25.01.
- **Input devices**: niri supports tablets, touchpads, and touchscreens.
You can map the tablet to a specific monitor, or use [OpenTabletDriver].
We have touchpad gestures, but no touchscreen gestures yet.
- **Wlr protocols**: yes, we have most of the important ones like layer-shell, gamma-control, screencopy.
You can check on [wayland.app](https://wayland.app) at the bottom of each protocol's page.
- **Performance**: while I run niri on beefy machines, I try to stay conscious of performance.
I've seen someone use it fine on an Eee PC 900 from 2008, of all things.
- **Xwayland**: [integrated](https://niri-wm.github.io/niri/Xwayland.html#using-xwayland-satellite) via xwayland-satellite starting from niri 25.08.

## Media

[niri: Making a Wayland compositor in Rust](https://youtu.be/Kmz8ODolnDg?list=PLRdS-n5seLRqrmWDQY4KDqtRMfIwU0U3T) · *December 2024*

My talk from the 2024 Moscow RustCon about niri, and how I do randomized property testing and profiling, and measure input latency.
The talk is in Russian, but I prepared full English subtitles that you can find in YouTube's subtitle language selector.

[An interview with Ivan, the developer behind Niri](https://www.trommelspeicher.de/podcast/special_the_developer_behind_niri) · *June 2025*

An interview by a German tech podcast Das Triumvirat (in English).
We talk about niri development and history, and my experience building and maintaining niri.

[A tour of the niri scrolling-tiling Wayland compositor](https://lwn.net/Articles/1025866/) · *July 2025*

An LWN article with a nice overview and introduction to niri.

## Contributing

If you'd like to help with niri, there are plenty of both coding- and non-coding-related ways to do so.
See [CONTRIBUTING.md](https://github.com/niri-wm/niri/blob/main/CONTRIBUTING.md) for an overview.

## Inspiration

Niri is heavily inspired by [PaperWM] which implements scrollable tiling on top of GNOME Shell.

One of the reasons that prompted me to try writing my own compositor is being able to properly separate the monitors.
Being a GNOME Shell extension, PaperWM has to work against Shell's global window coordinate space to prevent windows from overflowing.

## Tile Scrollably Elsewhere

Here are some other projects which implement a similar workflow:

- [PaperWM]: scrollable tiling on top of GNOME Shell.
- [karousel]: scrollable tiling on top of KDE.
- [scroll](https://github.com/dawsers/scroll) and [papersway]: scrollable tiling on top of sway/i3.
- Hyprland has a built-in [scrolling layout](https://wiki.hypr.land/Configuring/Scrolling-Layout/).
- [Paneru] and [PaperWM.spoon]: scrollable tiling on top of macOS.

## Contact

Our main communication channel is a Matrix chat, feel free to join and ask a question: https://matrix.to/#/#niri:matrix.org

We also have a community Discord server: https://discord.gg/vT8Sfjy7sx

[PaperWM]: https://github.com/paperwm/PaperWM
[waybar]: https://github.com/Alexays/Waybar
[fuzzel]: https://codeberg.org/dnkl/fuzzel
[awesome-niri]: https://github.com/niri-wm/awesome-niri
[karousel]: https://github.com/peterfajdiga/karousel
[papersway]: https://spwhitton.name/tech/code/papersway/
[Paneru]: https://github.com/karinushka/paneru
[PaperWM.spoon]: https://github.com/mogenson/PaperWM.spoon
[Matrix channel]: https://matrix.to/#/#niri:matrix.org
[OpenTabletDriver]: https://opentabletdriver.net/
[DankMaterialShell]: https://danklinux.com/
[Noctalia]: https://noctalia.dev/
