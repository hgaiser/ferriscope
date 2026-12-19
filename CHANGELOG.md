# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Add `CompositorHandles::second_screen` (`SecondScreen`) and `InputEvent::SecondScreenPointerMotion`: open a second output at the first's right edge, for a second screen of the session. Apps see a second monitor; an X11 window whose centre is on it, or a Wayland toplevel fullscreen on it, is drawn there instead of on the first output, into frames of its own (SDR, without the cursor). When it closes, its X11 windows move back onto the first output.
- Add `PenEvent::rotation`: the stylus's rotation about its own axis (barrel roll), sent to apps as the `zwp_tablet_tool_v2` rotation axis; the tools now announce the rotation capability. The control socket's `pen` command takes `rotation=<degrees>`.
- Add `CompositorHandles::mode` (`ModeSender`, `DisplayMode`): change the output's size and refresh rate while the compositor runs.
- Add `CompositorHandles::cursor` (`CursorControl`) and `CompositorHandles::cursor_updates` (`CursorReceiver`, `CursorUpdate`): leave the cursor out of the frames and get its image, visibility and position, for an embedder that draws it itself. `CursorUpdate::Clip` gives the rectangle an app confines or locks the pointer to, and a position goes again when an app holds the pointer against motion input.
- Add `CompositorHandles::pacing` (`PacingSender`, `FramePacing`): set the interval of the frame callbacks (within 5% of the refresh rate) and move their phase, to time the clients' frames to a remote display.
- Add `CompositorHandles::focus` (`FocusReceiver`): learn when an app window takes the focus and when none has it, for example to cover a stream until the app's window is up.
- Add `InputEvent::KeyboardLayout`: set the keyboard layout while the compositor runs, for a remote device that types with another layout. Steam's `GAMESCOPE_KEYBOARD_LAYOUT` still goes over it.
- Add `CompositorHandles::clipboard` (`ClipboardSender`) and `CompositorHandles::copies` (`ClipboardReceiver`): put text or a PNG on the session's clipboard, and get what the session's apps copy.
- Add `CompositorHandles::text_fields` (`TextFieldReceiver`, `TextFieldChange`, `TextField`) and `InputEvent::TextFieldReports`: learn when a native Wayland app's text field takes the keyboard focus (`zwp_text_input_v3`), with what it takes, and when no field has it any more, for an embedder that shows its own keyboard.
- Add `CompositorConfig::display_luminance` (`DisplayLuminance`): the luminance of the display the frames are shown on, reported to apps as the target of the preferred HDR description (`target_luminance`, `target_max_cll`, `target_max_fall`, and frog's `preferred_metadata`). `InputEvent::DisplayLuminance` changes it while the compositor runs: apps get `preferred_changed`, `image_description_changed` and a new `preferred_metadata`.

### Fixed

- Share the clipboard between X11 and Wayland apps: a copy in one can be pasted in the other.

## [v0.5.1] - 2026-12-07

### Fixed

- Stop ending Windows games under Wine's Wayland driver when they switch to HDR: the Vulkan driver and Wine may now each have a colour management object on the same surface, and the description set last applies. (#6)

## [v0.5.0] - 2026-12-05

### Added

- Host Steam's performance overlay as gamescope does: with `--mangoapp` (`CompositorConfig::mangoapp`, needs `steam` and `xwayland`) ferriscope starts `mangoapp`, so the Quick Access Menu's "Performance Overlay" control works and shows the focused window's frame rate. `mangoapp_dir` sets the folder of the config file Steam rewrites; the hosted application must see it at the same path.

## [v0.4.0] - 2026-12-02

### Added

- Serve `zwlr_layer_shell_v1`, as gamescope does: notifications, quick menus and overlays are drawn over the game without taking its focus. Only a layer surface that asks for exclusive keyboard interactivity takes the keyboard and the pointer.

### Fixed

- Give focus to the later of two native Wayland toplevels, as gamescope does, so a game that a Wayland launcher such as Heronite starts no longer stays behind it. (hgaiser/moonshine#291)

## [v0.3.0] - 2026-12-01

### Added

- Serve `wp_color_management_v1` and `frog_color_management_v1` again when HDR is on, so native Wayland clients, such as a nested gamescope, can show HDR. An HDR subsurface that covers its window counts as the window's content, because gamescope presents its planes in subsurfaces.

### Fixed

- Hide the driver's own HDR colour spaces in the WSI layer and offer only the layer's, with `A2B10G10R10` first. With colour management served, NVIDIA's Wayland WSI offered `A2R10G10B10` HDR10 first, and games made for DXGI, such as Indiana Jones and the Great Circle, showed black frames in HDR.

## [v0.2.2] - 2026-11-21

### Fixed

- Give a window the Steam app id in its client's `SteamAppId` environment variable when its cgroup and parent processes name none. A wrapper in a game's Steam launch options, such as `gamescope -- %command%`, runs outside the game's scope and reaper, so its window had no app id, and Steam-controlled focus kept Steam's loading screen in front of the game.

## [v0.2.1] - 2026-11-21

### Fixed

- Own the X11 system tray selection (`_NET_SYSTEM_TRAY_S0`) and keep the windows docked in it out of the focus election, as gamescope does. Before, Wine found no tray and showed notification icons, such as the Ubisoft Connect icon, in a small window of its own at the top-left of the output, which could also take the mouse focus from the game. (hgaiser/moonshine#277)

## [v0.2.0] - 2026-11-20

### Added

- Add `VulkanInstance` and `CompositorConfig::vulkan_instance`, so an embedder that runs compositors one after another in one process can give them one Vulkan instance. Each compositor still creates its own renderer (device). Without a shared instance, the Vulkan loader unloads the driver after each compositor and loads it again for the next one, and NVIDIA's driver fails `vkCreateInstance` with `VK_ERROR_INCOMPATIBLE_DRIVER` after about 26 reloads (`libnvidia-tls.so` uses static TLS, which glibc does not give back).

### Changed

- **Breaking:** `CompositorConfig` has a new public field, `vulkan_instance`. Code that builds it with struct-update syntax (`..CompositorConfig::default()`) is not affected.

## [v0.1.1] - 2026-11-17

### Fixed

- Fix the first pen contact freezing the compositor (a deadlock in smithay's tablet grab), by updating ferriscope-smithay to v0.7.3.
- Draw cursors and other shm buffers that a client keeps at an offset in a shared pool (such as a `wayland-cursor` theme) from their own pixels, by updating ferriscope-smithay to v0.7.3.

### Changed

- Run tests one at a time (`.cargo/config.toml`): parallel GPU tests crash or deadlock the Vulkan loader, and parallel compositors disturb each other.

## [v0.1.0] - 2026-11-14

### Added

- Initial implementation.
