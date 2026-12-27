//! Changes to the output's mode while the compositor runs (see
//! [`crate::ModeSender`]).

use std::time::Instant;

use smithay::output::{Mode as OutputMode, Scale as OutputScale};
use smithay::utils::{Point, Rectangle, Size, Transform};

use crate::compositor::DisplayMode;
use crate::shell::FerriscopeState;
use crate::shell::render::damage::FrameDamage;

/// The largest width or height a mode may have.
const MAX_SIDE: u32 = 16384;

/// Whether the compositor can use `mode`.
fn valid(mode: &DisplayMode) -> bool {
	let side = |value: u32| value > 0 && value <= MAX_SIDE && value.is_multiple_of(2);
	side(mode.width) && side(mode.height) && mode.rate.is_finite() && (1.0..=1000.0).contains(&mode.rate)
}

impl FerriscopeState {
	/// Switch the output to `mode`.
	///
	/// A new size is a new `wl_output` mode (Xwayland follows it), new pool
	/// buffers and a full redraw, and a configure for every Wayland toplevel and
	/// for every X11 window that filled the old output. A new rate changes the
	/// scheduler's interval.
	pub(in crate::shell) fn set_display_mode(&mut self, mode: DisplayMode) {
		if !valid(&mode) {
			tracing::warn!(?mode, "ignoring a display mode the compositor cannot use");
			return;
		}
		let now = Instant::now();
		let old = self.output_rect();
		let resized = (mode.width, mode.height) != (self.config.width, self.config.height);
		let new_rate = mode.rate != self.config.rate;
		if !resized && !new_rate {
			return;
		}
		tracing::info!(
			width = mode.width,
			height = mode.height,
			rate = mode.rate,
			"changing the display mode"
		);

		if new_rate {
			self.config.rate = mode.rate;
			self.scheduler.set_rate(mode.rate, now);
		}

		let previous = self.output.current_mode();
		let output_mode = OutputMode {
			size: Size::from((mode.width as i32, mode.height as i32)),
			refresh: (mode.rate * 1000.0).round() as i32,
		};
		self.output.change_current_state(
			Some(output_mode),
			Some(Transform::Normal),
			Some(OutputScale::Integer(1)),
			None,
		);
		self.output.set_preferred(output_mode);
		if let Some(previous) = previous.filter(|previous| *previous != output_mode) {
			self.output.delete_mode(previous);
		}

		if resized {
			self.config.width = mode.width;
			self.config.height = mode.height;
			self.resize_frames();
			self.fit_windows_to_output(old);
			self.move_second_output();
			let output = self.output_rect();
			let location = self.cursor.location;
			self.cursor.location = Point::from((
				location.x.clamp(0.0, f64::from(output.size.w - 1)),
				location.y.clamp(0.0, f64::from(output.size.h - 1)),
			));
			self.mark_focus_dirty();
		}

		// A new scene, so a frame in the new mode goes out even when nothing
		// else changes.
		self.scheduler.commit(now);
	}

	/// Render at the new output size: new damage tracking and new pool buffers.
	/// A frame the consumer holds keeps its buffer until it is released.
	fn resize_frames(&mut self) {
		self.frame_size = Size::from((self.config.width as i32, self.config.height as i32));
		self.damage = FrameDamage::new(
			Size::from((self.frame_size.w, self.frame_size.h)),
			self.pool.slots.len(),
		);
		self.reset_pool_buffers();
		#[cfg(feature = "test-support")]
		{
			self.frame_target = None;
		}
	}

	/// Configure the windows that were sized to the output `old` to the new
	/// output: every Wayland toplevel (each is configured to the output size when
	/// it maps), and X11 windows that filled the old output. Other X11 windows,
	/// such as a game at its own resolution, keep their size and are scaled.
	fn fit_windows_to_output(&mut self, old: Rectangle<i32, smithay::utils::Logical>) {
		let target = self.output_rect();
		let toplevel_size = self.toplevel_size();
		// The second output's windows keep its size.
		let held: Vec<smithay::desktop::Window> = self
			.windows
			.x11_metas()
			.into_iter()
			.chain(self.windows.xdg_metas())
			.filter(|meta| self.on_second_output(meta))
			.filter_map(|meta| self.windows.window(meta.id).cloned())
			.collect();
		for window in self.windows.windows().filter(|window| !held.contains(window)) {
			if let Some(toplevel) = window.toplevel() {
				toplevel.with_pending_state(|state| state.size = Some(toplevel_size));
				toplevel.send_pending_configure();
			} else if let Some(surface) = window.x11_surface() {
				if surface.is_override_redirect() {
					continue;
				}
				let current = surface.last_configure();
				if current.loc == old.loc
					&& current.size == old.size
					&& let Err(e) = surface.configure(target)
				{
					tracing::debug!("resizing an X11 window to the output failed: {e:?}");
				}
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn mode(width: u32, height: u32, rate: f64) -> DisplayMode {
		DisplayMode { width, height, rate }
	}

	#[test]
	fn only_usable_modes_are_valid() {
		assert!(valid(&mode(1920, 1080, 59.94)));
		assert!(!valid(&mode(0, 1080, 60.0)));
		assert!(!valid(&mode(1921, 1080, 60.0)));
		assert!(!valid(&mode(1920, MAX_SIDE + 2, 60.0)));
		assert!(!valid(&mode(1920, 1080, 0.5)));
		assert!(!valid(&mode(1920, 1080, f64::NAN)));
	}
}
