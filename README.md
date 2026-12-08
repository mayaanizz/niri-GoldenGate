# niri-GoldenGate

A fork of **[niri](https://github.com/niri-wm/niri)** (`v26.04`) featuring a built-in **1:1 attempt at iOS 27 Liquid Glass** at the compositor level.

Because the effect runs directly inside the Wayland compositor rather than a toolkit or shell theme, it applies seamlessly to windows, bars, docks, launchers, notifications, and popups across **any** niri-compatible desktop shell—including **Waybar**, **Quickshell** (DankMaterialShell, Noctalia, Caelestia, custom shells), **AGS / Astal**, **Fuzzel / Rofi**, **SwayNC**, and translucent terminals (**Alacritty**, **Kitty**, **Ghostty**, **Foot**).

---

## Preview

<!-- Drop screenshots into docs/assets/ using the filenames below to populate the showcase. -->

![Desktop Overview — niri-GoldenGate Liquid Glass](docs/assets/showcase-desktop.png)

| Shell Bar & Popups | App Launcher / Overlay |
| :---: | :---: |
| ![Bar & Popups](docs/assets/showcase-bar-popups.png) | ![Launcher & Overlay](docs/assets/showcase-launcher.png) |

| Translucent Terminal | Light vs. Dark Glass |
| :---: | :---: |
| ![Translucent Terminal](docs/assets/showcase-terminal.png) | ![Light vs. Dark Mode](docs/assets/showcase-light-dark.png) |

---

## Warnings

> [!WARNING]
> - **Tested on upstream `niri v26.04`:** Newer upstream commits may conflict until this fork is rebased. If using the Nix flake, keep the pinned source revision intact unless updating the patchset to match.
> - **Partial AI assistance:** Parts of this fork (shader prototyping, Rust integration, and test scaffolding) were written with partial AI assistance alongside manual tuning, live visual inspection, and compositor debugging. Expect occasional rough edges—please open an issue if you encounter visual glitches or unexpected behavior.

> [!NOTE]
> - **Live (`xray false`) vs. backdrop (`xray true`):** Live desktop glass (`xray false`) is more GPU-intensive than wallpaper-only `xray true` and shares upstream niri's experimental non-xray limitations (blur briefly hides during tiled window drags and open/close animations). Avoid enabling `blur true` globally on opaque browser/Electron windows—match translucent terminals and shell layers specifically.
> - **Transparent shell backgrounds:** For Waybar, Quickshell, AGS, Fuzzel, SwayNC, etc., configure transparent or low-alpha backgrounds so the compositor glass shows through cleanly.
> - **Upgrading an active session:** When installing over a running `niri` binary, log out or switch to a TTY before restarting `niri`.

---

## Core Components

- **Shader:**
  - [`src/render_helpers/shaders/liquid_glass.frag`](src/render_helpers/shaders/liquid_glass.frag) — OpenGL ES fragment shader implementing the iOS 27 Liquid Glass look, with optional fade-in and progressive blur.
- **Rust Rendering Pipeline:**
  - [`src/render_helpers/background_effect.rs`](src/render_helpers/background_effect.rs) — Defines `LiquidGlassOptions`, fade-in timing, and background-effect integration.
  - [`src/render_helpers/blur.rs`](src/render_helpers/blur.rs) & [`src/render_helpers/effect_buffer.rs`](src/render_helpers/effect_buffer.rs) — Multi-level blur pyramid passed to the glass shader.
  - [`src/render_helpers/framebuffer_effect.rs`](src/render_helpers/framebuffer_effect.rs), [`src/render_helpers/xray.rs`](src/render_helpers/xray.rs), & [`src/render_helpers/shader_element.rs`](src/render_helpers/shader_element.rs) — Uniform binding and clamped multi-texture rendering for live (`xray false`) and backdrop (`xray true`) glass surfaces, with instant fallback to stock niri blur when `liquid-glass false`.
  - [`src/render_helpers/shaders/mod.rs`](src/render_helpers/shaders/mod.rs) — Shader compilation and uniform registration.
- **Universal Region & Commit Reliability:**
  - [`src/utils/region.rs`](src/utils/region.rs) — Splits Wayland `ext-background-effect-v1` blur regions into cached pill/card components and analytically recovers per-corner radii across Qt, Cairo, and Pixman clients.
  - [`src/handlers/background_effect.rs`](src/handlers/background_effect.rs) — Tracks blur region dirty state inside Smithay's double-buffered `CachedState` so dmabuf-blocked frames never leave lingering glass behind closed popups or launchers.
- **Configuration & Examples:**
  - [`niri-config/src/appearance.rs`](niri-config/src/appearance.rs) — Live-reloadable KDL options in `blur {}` and per-rule `background-effect {}`.
  - [`docs/examples/liquid-glass.kdl`](docs/examples/liquid-glass.kdl) — Ready-to-use shell & terminal rules.
  - [`docs/examples/apple-animations.kdl`](docs/examples/apple-animations.kdl) — Optional smooth spring animation presets.

---

## Installation & Usage

`niri-GoldenGate` builds a drop-in `niri` binary—your existing `niri-session`, systemd unit, IPC scripts, and desktop shell configs work unchanged.

### Method 1: Nix / NixOS (Flakes)

- **Quick try-out (no install):**
  ```bash
  nix run github:mayaanizz/niri-GoldenGate       # Run directly (nested window if already in Wayland)
  nix shell github:mayaanizz/niri-GoldenGate     # Drop niri-GoldenGate into a shell
  nix develop github:mayaanizz/niri-GoldenGate   # Dev shell with Rust + niri build dependencies
  nix build github:mayaanizz/niri-GoldenGate     # Build locally (output at ./result)
  ```

- **NixOS (`flake.nix`):**
  ```nix
  {
    inputs.niri-goldengate.url = "github:mayaanizz/niri-GoldenGate";

    outputs = { nixpkgs, niri-goldengate, ... }: {
      nixosConfigurations.your-hostname = nixpkgs.lib.nixosSystem {
        modules = [
          {
            programs.niri = {
              enable = true;
              package = niri-goldengate.packages."x86_64-linux".default;
            };
            # Or apply the drop-in overlay to replace pkgs.niri globally:
            # nixpkgs.overlays = [ niri-goldengate.overlays.default ];
          }
        ];
      };
    };
  }
  ```

### Method 2: Building from Source (Arch, Fedora, Debian, etc.)

1. Install niri's standard build dependencies (Rust 1.85+, `clang`, `pkg-config`, `wayland`, `libxkbcommon`, `libinput`, `libdisplay-info`, `mesa`/`libgbm`, `seatd`, `pango`, `cairo`, `dbus`, `pipewire`, `systemd`).
2. Clone and build:
   ```bash
   git clone https://github.com/mayaanizz/niri-GoldenGate.git
   cd niri-GoldenGate
   cargo build --release
   sudo install -m 755 target/release/niri /usr/local/bin/niri
   ```
   *(If upgrading over an active session, log out or switch to a TTY before restarting niri so the new binary takes effect.)*

---

## Configuration (`config.kdl`)

Liquid Glass is enabled by default whenever blur is active on a window or layer surface. All options can be set globally under `blur {}` and overridden per window or layer under `background-effect {}`:

| Option | Default | Description |
| :--- | :--- | :--- |
| `liquid-glass` | `true` | Enable Liquid Glass (`false` falls back to stock niri blur). |
| `glass-tint` | `0.38` | `0.0` (clear) to `1.0` (frosted). |
| `glass-refraction` | `1.0` | Edge refraction strength (`0.0` disables refraction). |
| `glass-rims` | `true` | Enable glass edge highlights. |
| `glass-dark-mode` | `true` | `true` for dark mode, `false` for light mode. |
| `fade-in-blur` | `true` | Smoothly fade blur and refraction in when surfaces appear. |
| `fade-in-blur-duration` | `340` | Fade-in duration in milliseconds (`40`–`2000`). |
| `progressive-blur` | `false` | Enable variable-intensity blur across the surface. |
| `progressive-blur-direction` | `"top"` | `"top"`, `"bottom"`, `"left"`, `"right"`, or `"edges"`. |
| `progressive-blur-strength` | `0.85` | Span of the progressive blur gradient (`0.15`–`1.0`). |

### Example `config.kdl`

```kdl
blur {
    passes 3
    offset 3.0
    noise 0.015
    saturation 1.35

    liquid-glass true
    glass-tint 0.38
    glass-refraction 1.0
    glass-rims true
    glass-dark-mode true
    fade-in-blur true
    fade-in-blur-duration 340
}

// Translucent terminals
window-rule {
    match app-id=r#"^(Alacritty|kitty|com\.mitchellh\.ghostty|org\.wezfurlong\.wezterm|foot)$"#
    background-effect {
        blur true
        xray false
    }
}

// Waybar, Fuzzel, Rofi, SwayNC (use transparent/low-alpha CSS backgrounds)
layer-rule {
    match namespace=r#"^(waybar|launcher|rofi|swaync-control-center|swaync-notification-window)$"#
    background-effect {
        blur true
        xray false
    }
}

// Quickshell-based shells (DankMaterialShell, Noctalia, Caelestia, custom shells)
layer-rule {
    match namespace=r#"^(dms:.*|noctalia.*|quickshell.*)$"#
    background-effect {
        xray false
    }
}
```

See [`docs/examples/liquid-glass.kdl`](docs/examples/liquid-glass.kdl) for the full template, [`docs/wiki/Window-Effects.md`](docs/wiki/Window-Effects.md) and [`docs/wiki/Configuration:-Miscellaneous.md`](docs/wiki/Configuration:-Miscellaneous.md#blur) for detailed config docs, and [`docs/examples/apple-animations.kdl`](docs/examples/apple-animations.kdl) for optional smooth spring animations.

---

## Upstream & License

Based on **[niri-wm/niri](https://github.com/niri-wm/niri)** (`v26.04`) and licensed under **GPL-3.0-or-later** ([`LICENSE`](LICENSE)). For general compositor usage, tiling, keybinds, and IPC, see the [upstream niri wiki](https://niri-wm.github.io/niri/Getting-Started.html).
