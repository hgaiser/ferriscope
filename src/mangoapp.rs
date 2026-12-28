//! Steam's performance overlay: `mangoapp`, hosted as gamescope hosts it.
//!
//! Steam's Quick Access Menu has a "Performance Overlay" control. When the
//! session says that it draws the overlay (`STEAM_USE_MANGOAPP`), Steam switches
//! it by rewriting the file named by `MANGOHUD_CONFIGFILE`. Otherwise Steam
//! starts every game through `mangohud` while the overlay is on. The overlay
//! itself is `mangoapp`, a separate X11 client that reads that file and draws a
//! window. gamescope starts it with `--mangoapp` (`main.cpp:667`,
//! `steamcompmgr.cpp:9971`) and creates the file with `no_display` in it, so the
//! overlay starts hidden.
//!
//! [`Mangoapp`] does the same: it writes the file, starts `mangoapp` on the
//! session's X display and stops it on drop.
//!
//! `mangoapp` draws through GLFW, which picks Wayland when it finds a Wayland
//! socket and then fails on its own X11 calls (`Glfw Error 65550: X11:
//! Platform not initialized`). The process therefore gets a `WAYLAND_DISPLAY`
//! that names no socket.

use std::{
	ffi::CString,
	fs, mem,
	path::{Path, PathBuf},
	process::{Child, Command, Stdio},
	time::{Duration, Instant},
};

/// The program gamescope starts for the overlay.
const PROGRAM: &str = "mangoapp";

/// What the file holds at start: the overlay hidden, until Steam rewrites it.
const INITIAL_CONFIG: &str = "no_display\n";

/// The frame statistics message `mangoapp` reads from its System V queue
/// (`mangoapp.cpp`, `mangoapp_msg_v1`). Fields are only ever added at the end.
#[repr(C, packed)]
struct StatsMessage {
	/// The queue's message type: 1 is the stream of the one overlay.
	msg_type: libc::c_long,
	version: u32,
	pid: u32,
	app_frametime_ns: u64,
	fsr_upscale: u8,
	fsr_sharpness: u8,
	visible_frametime_ns: u64,
	latency_ns: u64,
	output_width: u32,
	output_height: u32,
	display_refresh: u16,
	/// `bAppWantsHDR:1, bSteamFocused:1`.
	flags: u8,
	engine_name: [u8; 40],
	upscaler: u8,
	wanted_upscaler: u8,
	scanout_refresh_mhz: u32,
}

/// "Not measured" in a field of [`StatsMessage`].
const UNSET: u64 = u64::MAX;

/// `mangoapp` and the config file Steam rewrites.
#[derive(Debug)]
pub(crate) struct Mangoapp {
	/// `None` when it cannot be started, for example because it is not installed.
	child: Option<Child>,
	config_file: PathBuf,
	/// The queue `mangoapp` reads, `None` when it cannot be opened.
	queue: Option<libc::c_int>,
	/// The application's window, and when it last committed a buffer.
	last_commit: Option<(u64, Instant)>,
}

impl Mangoapp {
	/// Write the config file in `config_dir` and start `mangoapp` on X display
	/// `display_number`. `None` (and a warning) when the file cannot be written.
	///
	/// Without `mangoapp`, Steam is still told that it exists, as gamescope
	/// does: with its overlay on, Steam otherwise starts every game through
	/// `mangohud`, and none starts when that is not installed either.
	pub(crate) fn start(config_dir: &Path, display_number: u32) -> Option<Self> {
		let config_file = config_dir.join(format!("ferriscope-mangoapp-{}.conf", std::process::id()));
		if let Err(e) = fs::write(&config_file, INITIAL_CONFIG) {
			tracing::warn!(path = %config_file.display(), "mangoapp config file: {e}; no performance overlay");
			return None;
		}
		let mut command = Command::new(PROGRAM);
		command
			.env("DISPLAY", format!(":{display_number}"))
			.env("MANGOHUD_CONFIGFILE", &config_file)
			// Names no socket, so GLFW takes X11 (see the module docs).
			.env("WAYLAND_DISPLAY", "/nonexistent")
			.env("XDG_RUNTIME_DIR", "/nonexistent")
			// Steam's overlay hook would take mangoapp's own window for the game.
			.env_remove("LD_PRELOAD")
			.stdin(Stdio::null())
			.stdout(Stdio::null())
			.stderr(Stdio::inherit());
		let child = match command.spawn() {
			Ok(child) => {
				tracing::info!(pid = child.id(), config = %config_file.display(), "started mangoapp");
				Some(child)
			},
			Err(e) => {
				tracing::warn!("start {PROGRAM}: {e}; no performance overlay");
				None
			},
		};
		Some(Self {
			// Nobody reads the queue without `mangoapp`.
			queue: child.as_ref().and_then(|_| open_queue()),
			child,
			config_file,
			last_commit: None,
		})
	}

	/// Report a buffer window `window` committed at `now`. The gap to its
	/// previous commit is its frame time: the overlay's frame rate counter
	/// reads `visible_frametime_ns`, which gamescope fills the same way. A gap
	/// across two windows (focus moved) is no frame time and is dropped.
	/// `mangoapp` draws nothing, and shows no window, until it has received a
	/// message that carries one.
	pub(crate) fn app_commit(&mut self, window: u64, now: Instant, width: u32, height: u32, refresh_hz: f64) {
		let previous = self.last_commit.replace((window, now));
		if let Some((_, last)) = previous.filter(|(last_window, _)| *last_window == window) {
			self.send(now.saturating_duration_since(last), width, height, refresh_hz);
		}
	}

	fn send(&self, app_frametime: Duration, width: u32, height: u32, refresh_hz: f64) {
		let Some(queue) = self.queue else {
			return;
		};
		let mut engine_name = [0u8; 40];
		let name = b"ferriscope";
		engine_name[..name.len()].copy_from_slice(name);
		let refresh_hz = refresh_hz.round().clamp(0.0, f64::from(u16::MAX)) as u16;
		let to_ns = |d: Duration| d.as_nanos().min(u128::from(u64::MAX - 1)) as u64;
		let message = StatsMessage {
			msg_type: 1,
			version: 1,
			pid: 0,
			app_frametime_ns: to_ns(app_frametime),
			fsr_upscale: 0,
			fsr_sharpness: 0,
			visible_frametime_ns: to_ns(app_frametime),
			latency_ns: UNSET,
			output_width: width,
			output_height: height,
			display_refresh: refresh_hz,
			flags: 0,
			engine_name,
			upscaler: 0,
			wanted_upscaler: 0,
			scanout_refresh_mhz: u32::from(refresh_hz) * 1000,
		};
		// SAFETY: `message` is a live `#[repr(C)]` value that starts with the
		// message type `msgsnd` requires; the size excludes that field.
		// IPC_NOWAIT: a queue nobody drains drops the message and never blocks.
		unsafe {
			libc::msgsnd(
				queue,
				std::ptr::from_ref(&message).cast(),
				mem::size_of::<StatsMessage>() - mem::size_of::<libc::c_long>(),
				libc::IPC_NOWAIT,
			);
		}
	}

	/// What Steam needs in its environment to use the overlay.
	pub(crate) fn env(&self) -> Vec<(String, String)> {
		env(&self.config_file)
	}
}

impl Drop for Mangoapp {
	fn drop(&mut self) {
		if let Some(child) = &mut self.child {
			let _ = child.kill();
			let _ = child.wait();
		}
		let _ = fs::remove_file(&self.config_file);
	}
}

/// The queue `mangoapp` reads, created if needed. Its key is `ftok("mangoapp",
/// 65)`, the path relative to the working directory, as in `mangoapp` itself.
fn open_queue() -> Option<libc::c_int> {
	let path = CString::new(PROGRAM).ok()?;
	// SAFETY: `path` is a valid NUL-terminated string.
	let key = unsafe { libc::ftok(path.as_ptr(), 65) };
	// SAFETY: plain system call.
	let queue = unsafe { libc::msgget(key, 0o666 | libc::IPC_CREAT) };
	if queue < 0 {
		tracing::warn!(
			"mangoapp statistics queue: {}; the overlay shows no frame data",
			std::io::Error::last_os_error()
		);
		return None;
	}
	Some(queue)
}

/// The variables gamescope sets for Steam in `steamMode` (`main.cpp:620-651`)
/// that concern the overlay, and the config file Steam rewrites.
fn env(config_file: &Path) -> Vec<(String, String)> {
	vec![
		("STEAM_USE_MANGOAPP".to_string(), "1".to_string()),
		("STEAM_MANGOAPP_PRESETS_SUPPORTED".to_string(), "1".to_string()),
		("STEAM_MANGOAPP_HORIZONTAL_SUPPORTED".to_string(), "1".to_string()),
		// mangoapp sets `GAMESCOPE_EXTERNAL_OVERLAY` itself.
		("STEAM_DISABLE_MANGOAPP_ATOM_WORKAROUND".to_string(), "1".to_string()),
		(
			"MANGOHUD_CONFIGFILE".to_string(),
			config_file.to_string_lossy().into_owned(),
		),
	]
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_environment_names_the_config_file_and_the_overlay_support() {
		let env = env(Path::new("/run/user/1000/x.conf"));
		for key in [
			"STEAM_USE_MANGOAPP",
			"STEAM_MANGOAPP_PRESETS_SUPPORTED",
			"STEAM_MANGOAPP_HORIZONTAL_SUPPORTED",
			"STEAM_DISABLE_MANGOAPP_ATOM_WORKAROUND",
		] {
			assert!(env.contains(&(key.to_string(), "1".to_string())), "{key}");
		}
		assert!(env.contains(&("MANGOHUD_CONFIGFILE".to_string(), "/run/user/1000/x.conf".to_string())));
	}
}
