# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [v0.8.2] - 2026-12-31

### Fixed

- Show the title bar of GTK 3 applications such as Lutris: a Wayland window is only told that it is fullscreen if it asks for it, and is maximized otherwise.

## [v0.8.1] - 2026-12-28

### Fixed

- Fix Steam games that do not start when Steam's performance overlay is on and `mangohud` is not installed.

## [v0.8.0] - 2026-12-27

### Added

- Scale the popups and dialogs of Wayland apps, and the cursor that an embedder draws itself, with `CompositorConfig::scale`.

### Changed

- Tell apps that know only whole scales, such as GTK 3, the next whole scale, so their windows are scaled down instead of up and stay sharper.

### Fixed

- Draw the popups of a window that is smaller than the output at the window's scale and place.
- Fix a dropped frame of a client that uses `wp_fifo_v1`, when two of its commits arrived together with the frame tick.

## [v0.7.0] - 2026-12-27

### Added

- Add `CompositorConfig::scale` (`--scale`): scale Wayland apps at the full resolution of the output (`wp_fractional_scale_v1`). It is meant for nested desktops such as KDE Plasma, because KWin takes its scale only from its host. (#10, @Arecsu)

## [v0.6.3] - 2026-12-24

### Fixed

- Work around an NVIDIA driver bug that crashed an app with more than one Vulkan instance when one of them was destroyed. The EA app closed that way as soon as it showed a notification.

## [v0.6.2] - 2026-12-24

### Fixed

- Draw a window that has its own shadow (GTK apps such as Lutris) at the corner of the output, without a black edge at the left and top and without cutting off its right and bottom.

## [v0.6.1] - 2026-12-24

### Fixed

- Scroll at a normal speed in a nested KDE Plasma session, and in other apps that do not use the wheel's discrete step: a notch is now 15 `wl_pointer.axis` units, as in the desktop compositors. (hgaiser/moonshine#307)

## [v0.6.0] - 2026-12-20

### Added

- Add `CompositorHandles::mode` (`ModeSender`, `DisplayMode`): change the output's size and refresh rate while the compositor runs.
- Add `CompositorHandles::clipboard` (`ClipboardSender`) and `CompositorHandles::copies` (`ClipboardReceiver`): put text or a PNG on the session's clipboard, and get what the session's apps copy.
- Add `CompositorHandles::cursor` (`CursorControl`) and `CompositorHandles::cursor_updates` (`CursorReceiver`, `CursorUpdate`): leave the cursor out of the frames and get its image, position and the rectangle an app confines it to, for an embedder that draws it itself.
- Add `CompositorHandles::pacing` (`PacingSender`, `FramePacing`): set the interval and phase of the frame callbacks, to time the clients' frames to a remote display.
- Add `InputEvent::KeyboardLayout`: set the keyboard layout while the compositor runs. Steam's `GAMESCOPE_KEYBOARD_LAYOUT` still goes over it.
- Add `CompositorHandles::focus` (`FocusReceiver`): learn when an app window takes the focus and when none has it.
- Add `CompositorHandles::text_fields` (`TextFieldReceiver`) and `InputEvent::TextFieldReports`: learn when a native Wayland app's text field takes the keyboard focus (`zwp_text_input_v3`), for an embedder that shows its own keyboard.
- Add `CompositorConfig::display_luminance` (`DisplayLuminance`) and `InputEvent::DisplayLuminance`: report the luminance of the viewer's display to apps as the target of the preferred HDR description, and change it during a session.
- Add `PenEvent::rotation`: pass the pen's barrel roll to apps as the tablet rotation axis.
- Add `CompositorHandles::second_screen` (`SecondScreen`) and `InputEvent::SecondScreenPointerMotion`: open a second output beside the first. The windows an app puts on it are drawn into frames of their own.

### Fixed

- Share the clipboard between X11 and Wayland apps: a copy in one can be pasted in the other.
- Deliver frames while no window or overlay exists, so a consumer does not time out before the app opens its first window. (#5, @brongan)
- Show games under Wine's Wayland driver with correct colours and HDR: the WSI layer keeps the pass-through colour space on native Wayland surfaces. (#7, @Gunnm92)
- Free the video memory of destroyed client buffers while a fullscreen game is passed through. (#8, @dylandhall)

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
