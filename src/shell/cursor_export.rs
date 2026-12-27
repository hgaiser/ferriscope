//! The cursor for an embedder that draws it itself: while it asks
//! ([`CursorControl`](crate::CursorControl)), the cursor is left out of the frames, and its
//! image, hotspot, visibility and position go to it as [`CursorUpdate`]s.

use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::reexports::wayland_server::protocol::wl_shm;
use smithay::wayland::shm::with_buffer_contents;

use super::FerriscopeState;
use crate::compositor::{CursorImageData, CursorUpdate};

/// The largest cursor image that is exported; larger ones go as
/// [`CursorUpdate::Default`].
const MAX_EDGE: i32 = 1024;

/// What was last reported, so that only changes go out.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Reported {
	shape: Option<Shape>,
	position: Option<(i32, i32, bool)>,
	clip: Option<Option<(i32, i32, i32, i32)>>,
}

/// The cursor's look.
#[derive(Clone, Debug, PartialEq)]
enum Shape {
	Hidden,
	Default,
	Image(CursorImageData),
}

impl FerriscopeState {
	/// Start or stop handing the cursor to the embedder. Starting reports the
	/// current state at once.
	pub(crate) fn set_cursor_separate(&mut self, separate: bool) {
		if self.cursor_separate == separate {
			if separate {
				// A new request: report everything again.
				self.cursor_reported = Reported::default();
				self.report_cursor();
			}
			return;
		}
		tracing::debug!(separate, "cursor export");
		self.cursor_separate = separate;
		self.cursor_reported = Reported::default();
		// The cursor leaves or rejoins the frames.
		self.scheduler.commit(std::time::Instant::now());
		self.report_cursor();
	}

	/// Report what changed since the last report, while the cursor is separate.
	pub(crate) fn report_cursor(&mut self) {
		if !self.cursor_separate {
			return;
		}
		let Some(updates) = self.cursor_updates.clone() else {
			return;
		};
		let shape = self.cursor_shape();
		let visible = !matches!(shape, Shape::Hidden);
		if self.cursor_reported.shape.as_ref() != Some(&shape) {
			let update = match &shape {
				Shape::Hidden => CursorUpdate::Hidden,
				Shape::Default => CursorUpdate::Default,
				Shape::Image(image) => CursorUpdate::Image(image.clone()),
			};
			let _ = updates.send(update);
			self.cursor_reported.shape = Some(shape);
		}
		let clip = self.cursor_clip();
		if self.cursor_reported.clip != Some(clip) {
			let _ = updates.send(CursorUpdate::Clip(clip));
			self.cursor_reported.clip = Some(clip);
		}
		let location = self.cursor.location;
		let position = (location.x.round() as i32, location.y.round() as i32, visible);
		if self.cursor_reported.position != Some(position) {
			let _ = updates.send(CursorUpdate::Position {
				x: position.0,
				y: position.1,
				visible,
			});
			self.cursor_reported.position = Some(position);
		}
	}

	/// After pointer motion input: an app that holds the pointer (it did not move under a lock or
	/// a confinement) gets its position reported again.
	pub(crate) fn report_cursor_after_motion(&mut self, before: (i32, i32)) {
		let location = self.cursor.location;
		if self.capture.is_active() && (location.x.round() as i32, location.y.round() as i32) == before {
			self.cursor_reported.position = None;
		}
		self.report_cursor();
	}

	/// Where the pointer may go, when an app confines or locks it to less than the output.
	fn cursor_clip(&self) -> Option<(i32, i32, i32, i32)> {
		let at = |point: smithay::utils::Point<f64, smithay::utils::Logical>| {
			(point.x.round() as i32, point.y.round() as i32)
		};
		let (left, top, right, bottom) = if self.capture.is_locked() {
			let (x, y) = at(self.cursor.location);
			(x, y, x, y)
		} else if self.capture.is_confined() {
			let (left, top) = at(self.clamp_to_capture((-1e9, -1e9).into()));
			let (right, bottom) = at(self.clamp_to_capture((1e9, 1e9).into()));
			(left, top, right, bottom)
		} else {
			return None;
		};
		let output = self.output_rect().size;
		let whole = left <= 0 && top <= 0 && right >= output.w - 1 && bottom >= output.h - 1;
		(!whole && left <= right && top <= bottom).then_some((left, top, right, bottom))
	}

	/// The cursor's look now.
	fn cursor_shape(&self) -> Shape {
		if self.cursor_suspension.hidden() {
			return Shape::Hidden;
		}
		let Some(image) = self.cursor_state.image() else {
			// No client image (none set yet, or the client hid the cursor): the frames show no
			// cursor either.
			return Shape::Hidden;
		};
		let hotspot = image.hotspot;
		let drawn = with_renderer_surface_state(&image.surface, |state| {
			state.buffer().cloned().zip(state.surface_size())
		})
		.flatten();
		let Some((buffer, logical)) = drawn else {
			// The client has not attached a buffer yet: nothing is drawn.
			return Shape::Hidden;
		};
		let pixels = with_buffer_contents(&buffer, |ptr, length, data| {
			let (width, height, stride, offset) = (data.width, data.height, data.stride, data.offset);
			if !(1..=MAX_EDGE).contains(&width) || !(1..=MAX_EDGE).contains(&height) {
				return None;
			}
			let alpha = match data.format {
				wl_shm::Format::Argb8888 => true,
				wl_shm::Format::Xrgb8888 => false,
				_ => return None,
			};
			// Signs first, so the sizes below cannot wrap.
			if offset < 0 || stride < width * 4 {
				return None;
			}
			let end = offset as usize + stride as usize * (height as usize - 1) + width as usize * 4;
			if end > length {
				return None;
			}
			// SAFETY: smithay maps the pool for the closure, `length` bytes from `ptr`, and the
			// range was checked against it above.
			let pool = unsafe { std::slice::from_raw_parts(ptr, length) };
			let mut rgba = Vec::with_capacity((width * height * 4) as usize);
			for row in 0..height as usize {
				let start = offset as usize + row * stride as usize;
				rgba.extend(
					pool[start..start + width as usize * 4]
						.as_chunks::<4>()
						.0
						.iter()
						.flat_map(|&pixel| to_rgba(pixel, alpha)),
				);
			}
			Some(CursorImageData {
				width: width as u32,
				height: height as u32,
				// The hotspot is in surface pixels, and the image in buffer pixels.
				hotspot_x: (hotspot.x * width / logical.w.max(1)).clamp(0, width - 1) as u32,
				hotspot_y: (hotspot.y * height / logical.h.max(1)).clamp(0, height - 1) as u32,
				rgba,
			})
		});
		match pixels {
			Ok(Some(image)) => Shape::Image(image),
			// Not shared memory (a dmabuf cursor), or a format or size this does not read.
			_ => Shape::Default,
		}
	}
}

/// One pixel of a little-endian ARGB shared-memory buffer (B, G, R, A in memory, with
/// premultiplied alpha) as straight RGBA. Without `alpha` the pixel is opaque.
fn to_rgba([b, g, r, a]: [u8; 4], alpha: bool) -> [u8; 4] {
	let a = if alpha { a } else { 255 };
	let straight = |c: u8| match a {
		0 => 0,
		255 => c,
		a => ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8,
	};
	[straight(r), straight(g), straight(b), a]
}

#[cfg(test)]
mod tests {
	use super::to_rgba;

	#[test]
	fn pixels_lose_their_premultiplied_alpha() {
		assert_eq!(to_rgba([0x10, 0x20, 0x30, 0xff], true), [0x30, 0x20, 0x10, 0xff]);
		assert_eq!(to_rgba([0, 0, 0x80, 0x80], true), [0xff, 0, 0, 0x80]);
		assert_eq!(to_rgba([9, 9, 9, 0], true), [0, 0, 0, 0]);
		assert_eq!(to_rgba([1, 2, 3, 0], false), [3, 2, 1, 0xff]);
	}
}
