//! A headless, single-application Wayland compositor whose output is an encoder.
//! It hosts one fullscreen application (a native or Proton game, or the Steam UI),
//! composites its output, and hands frames to a consumer, such as a video encoder,
//! as DMA-BUFs. It is a Rust port of
//! [gamescope](https://github.com/ValveSoftware/gamescope) on
//! [smithay](https://github.com/Smithay/smithay). It is a derivative work of
//! gamescope and is BSD-2-Clause licensed, as gamescope is.
//!
//! There is no display, no modeset and no scanout, and no vblank. The session rate
//! (`CompositorConfig::rate`) is the only clock in the path.
//!
//! # Crates
//!
//! | Crate | Contents |
//! |---|---|
//! | `ferriscope` | The library (compositor, frame delivery, focus, Steam, Wayland and X11 handlers) and the thin `ferriscope` binary (command line and logging). Embedders use `default-features = false` to skip the binary's dependencies. |
//! | `ferriscope-wsi` | The Vulkan WSI layer `VK_LAYER_FERRISCOPE_wsi` (x86_64). |
//!
//! # Features
//!
//! - **Event-driven delivery.** A frame is composited when the scene changes, a
//!   pool slot is free and a delivery token is available. Commits and frame drops
//!   wake the loop directly.
//! - **Explicit sync and slot return.** `linux-drm-syncobj-v1` is advertised.
//!   Pooled DMA-BUF slots are returned when the consumer drops its frame, with a
//!   generation so a late return cannot free a reused slot.
//! - **Focus.** A stateless port of gamescope's focus pass over a per-window metadata
//!   cache. With `CompositorConfig::steam` Steam chooses the base layer
//!   (Steam-controlled focus).
//! - **Output fill.** Clients keep their resolution and are scaled, aspect preserved
//!   and centred, to fill the output.
//! - **HDR.** With `CompositorConfig::hdr`, `wp_color_management_v1` and
//!   `frog_color_management_v1` are advertised, and the WSI layer offers its own
//!   HDR surface formats (not the driver's) and reports the colour space and
//!   metadata, as in gamescope. A nested compositor's HDR plane subsurface that
//!   covers its window counts as the window's content. The pool follows the
//!   focused content: 10-bit PQ (`Abgr2101010`) or FP16 scRGB
//!   (`Abgr16161616f`). SDR cursor and overlays are converted in a GLES shader.
//! - **WSI.** `ferriscope_swapchain_v1` (native) and gamescope's
//!   `gamescope_xwayland` / `gamescope_swapchain_factory_v2` (compatibility) cover
//!   override surfaces, swapchain feedback, HDR metadata and present mode.
//! - **Presentation and FIFO.** `wp_presentation` (answered at hand-off) and `wp_fifo_v1`.
//! - **Input.** XKB keyboard, pointer, scroll, touch with gamescope's click modes,
//!   pen input (`zwp_tablet_v2`, a ferriscope extension: gamescope has no tablet
//!   support), the Steam on-screen keyboard (`gamescope_input_method`) and hotkeys
//!   (`gamescope_action_binding`). The cursor hides after `cursor_hide_time`.
//! - **Steam integration.** Off by default (`CompositorConfig::steam`). When on, the
//!   focused app is published to the X root for Steam, and the `GAMESCOPE_FPS_LIMIT`
//!   frame-callback throttle is honoured. Xwayland starts with
//!   `-force-xrandr-emulation`.
//!
//! # Build and test
//!
//! ```sh
//! cargo build --workspace
//! cargo test --workspace                  # unit tests, no GPU needed
//! ```
//!
//! The integration suite needs a GPU, Xwayland and the DRM render node. It is
//! `#[ignore]`d, so run it explicitly:
//!
//! ```sh
//! cargo test -p ferriscope --no-fail-fast -- --ignored
//! ```
//!
//! Tests run one at a time: `.cargo/config.toml` sets `RUST_TEST_THREADS=1`.
//! Do not pass a higher `--test-threads`. In one test process, parallel tests
//! break each other:
//!
//! - Each GPU test makes its own Vulkan instance. When two tests make and
//!   destroy instances at the same time, the Vulkan loader crashes or
//!   deadlocks: one thread unloads the driver while another still reads its
//!   extensions.
//! - Each integration test runs a whole compositor. Two compositors in one
//!   process disturb each other's timing; for example, the cursor in
//!   `cursor_composited` does not hide in time.
//!
//! Minimum Rust version 1.95.
//!
//! # Install the WSI layer
//!
//! ```sh
//! tools/install-wsi.sh --prefix /usr         # run as yourself; sudo is used only to install
//! ```
//!
//! # Library use
//!
//! ```rust,no_run
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use ferriscope::{ChannelOutput, Compositor, CompositorConfig, FrameOutput};
//!
//! let config = CompositorConfig {
//!     width: 1920,
//!     height: 1080,
//!     rate: 60.0,
//!     command: Some(vec!["vkcube".into()]),
//!     output: FrameOutput::Channel(ChannelOutput::default()),
//!     ..CompositorConfig::default()
//! };
//! let (compositor, handles) = Compositor::launch(config)?;
//! let ready = handles.ready.recv().expect("compositor ready");
//! // frames: handles.frames; input: handles.input.
//! # Ok(())
//! # }
//! ```
//!
//! `Compositor::launch` runs the compositor on its own thread and returns the
//! producer handle and the consumer endpoints (`CompositorHandles`).
//! `ferriscope::run(config)` is the standalone form. Frames are composited to
//! RGB, except that a lone opaque, output-sized client DMA-BUF with nothing drawn
//! over it is handed over as-is (zero-copy passthrough). `handles.frames` keeps
//! only the newest undelivered one.
//! The `test-support` feature (CPU PPM recorder, control socket) is enabled by the
//! binary and the tests; embedders leave it off.
//!
//! An embedder that runs compositors one after another in one process creates
//! one `VulkanInstance` and gives each compositor a clone through
//! `CompositorConfig::vulkan_instance`. Then the Vulkan driver stays loaded
//! between runs; without it, NVIDIA's driver fails after about 26 runs.
//!
//! # Running the binary
//!
//! ```sh
//! cargo run -p ferriscope -- --width 1280 --height 720 --xwayland -- vkcube
//! ```
//!
//! `--help` lists the flags (`--steam`, `--hdr`, `--record-dir`, ...).
//!
//! # Module map
//!
//! | Concern | Module |
//! |-----------------------------|--------------------|
//! | In-process library boundary | `compositor` |
//! | Launch configuration | `config` |
//! | Frame delivery policy | `delivery` |
//! | Frame contract | `frame` |
//! | Frame sink contract | `sink` |
//! | CPU recorders, text control socket (`test-support`) | `recorder`, `control` |
//! | Wayland server + shell | `shell` |
//! | Seat / input control stream | `seat` |
//! | Focus selection (gamescope port) + pointer capture | `focus` |
//! | Output fill scaling | `scaling` |
//! | gamescope action bindings (hotkeys) | `action_binding` |
//! | gamescope WSI protocols (override surfaces) | `swapchain` |
//! | Cursor position and client cursor images | `cursor` |
//! | Second X connection: Steam atoms in, focus contract out | `overlay` |
//! | Optional `--steam` mode | `steam` |
//! | Touch click modes | `touch` |
//! | Layer surfaces (`zwlr_layer_shell_v1`) as external overlays | `shell::layer` |
//! | Pen input via `zwp_tablet_v2` (ferriscope extension) | `shell::pen` |
//! | Steam on-screen keyboard (`gamescope_input_method`) | `ime` |
//! | Colour / HDR metadata | `colour_meta` |
//! | Colour management protocols (`wp_color_management_v1`, frog) | `colour_management` |
//! | HDR content classification (swapchain + protocols) | `hdr` |
//! | Output mode changes while running | `shell::mode` |
//! | Clipboard, and the X11 / Wayland clipboard bridge | `shell::clipboard` |
//! | Cursor apart from the frames, for an embedder that draws it | `shell::cursor_export` |
//! | Apps' focused text field (`zwp_text_input_v3`) | `text_field` |
//! | Second output for a second screen | `shell::second_output` |
//!
//! # Copyright
//! Gamescope's copyright (Valve Corporation and contributors)
//! applies to the derived code.

#![deny(missing_docs)]

mod action_binding;
mod colour_management;
mod colour_meta;
mod compositor;
mod config;
#[cfg(feature = "test-support")]
mod control;
mod cursor;
mod delivery;
mod error;
mod focus;
mod frame;
mod hdr;
mod ime;
mod keyboard;
mod mangoapp;
mod overlay;
mod process;
#[cfg(feature = "test-support")]
mod recorder;
mod scaling;
mod seat;
mod shell;
mod sink;
mod steam;
mod swapchain;
mod text_field;
mod touch;
mod vulkan;

pub use colour_meta::{
	Chromaticity, ColourMetadata, ColourPrimaries, ColourRange, ContentLightLevel, MasteringDisplay,
	MatrixCoefficients, TransferFunction,
};
pub use compositor::{
	ClipboardData, ClipboardReceiver, ClipboardSender, Compositor, CompositorHandles, CursorControl, CursorImageData,
	CursorReceiver, CursorUpdate, DisplayMode, FocusReceiver, FramePacing, InputSender, ModeSender, PacingSender,
	Ready, SecondScreen, StopHandle, run,
};
#[cfg(feature = "test-support")]
pub use config::RecorderOutput;
pub use config::{ChannelOutput, CompositorConfig, DisplayLuminance, FrameOutput, SeatConfig};
pub use delivery::{FrameReceiver, RecvError, RecvTimeoutError, TryRecvError};
pub use error::{Error, Result};
pub use frame::{DmaBufFrame, Frame, FrameData, FrameInfo};
#[cfg(feature = "test-support")]
pub use frame::{PixelBuffer, PixelFormat};
pub use keyboard::KeyboardConfig;
pub use seat::{InputEvent, PenEvent, PenTool, pen_tilt};
#[cfg(feature = "test-support")]
pub use steam::display_id_to_server_id;
pub use text_field::{TextField, TextFieldChange, TextFieldReceiver, TextPurpose};
pub use touch::TouchClickMode;
pub use vulkan::VulkanInstance;

// Re-export the smithay buffer types exposed by the public frame API, so a
// consumer does not need to depend on the same smithay git revision. `Dmabuf`
// and `Format` (aka `DrmFormat`) are what `DmaBufFrame::dmabuf` uses; `Fourcc`
// and `Modifier` describe pixel format and layout.
pub use smithay::backend::allocator::dmabuf::Dmabuf;
pub use smithay::backend::allocator::{Format, Fourcc, Modifier};
