//! A second output beside the first, for an embedder that streams a second screen of the
//! session (see [`crate::SecondScreen`]).
//!
//! The output is a second `wl_output` at the first's right edge, so Xwayland lists a second
//! monitor and an app can put a window on it: an X11 window whose centre lies on it, or a
//! Wayland toplevel that asks to be fullscreen on it. Those windows are left out of the focus
//! pass, which keeps showing the app's main window on the first output, and are drawn here, in
//! their stacking order, into a pool of their own. The topmost of them that starts at the
//! output's corner is scaled to fill it, as the first output's fullscreen window is. The
//! output is SDR and has no cursor; its frames come on the session's frame-callback tick
//! when something committed since the last one, and at least once a second.

use std::{
	collections::HashSet,
	os::fd::OwnedFd,
	time::{Duration, Instant},
};

use smithay::{
	backend::{
		allocator::{
			Allocator,
			dmabuf::{AsDmabuf, Dmabuf},
		},
		renderer::{
			Bind,
			element::{
				Kind, Wrap,
				surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
				utils::{Relocate, RelocateRenderElement, RescaleRenderElement},
			},
			vulkan::VulkanRenderer,
		},
	},
	desktop::{Window, WindowSurfaceType},
	output::{Mode as OutputMode, Output, PhysicalProperties, Scale as OutputScale, Subpixel},
	reexports::{
		calloop::{self, Interest, Mode, PostAction, RegistrationToken, generic::Generic},
		wayland_protocols::xdg::shell::server::xdg_toplevel,
		wayland_server::backend::GlobalId,
	},
	utils::{Logical, Physical, Point, Size, Transform},
	wayland::shell::xdg::ToplevelSurface,
};

use crate::{
	colour_meta::ColourMetadata,
	delivery::{FrameSender, OfferOutcome},
	focus::{WindowId, WindowKind, WindowMeta},
	frame::{DmaBufFrame, Frame, FrameData, FrameInfo, Release, ReleaseGuard, ReleaseSender},
	scaling::OutputFill,
};

use crate::shell::{
	FerriscopeState,
	render::{
		damage::FrameDamage,
		elements::{FrameRenderElements, render_into},
		hdr_shader::SdrOnHdr,
		pool::{ReleaseCheck, classify_release, encode_handle, export_acquire_fence, pick_free_slot},
	},
};

/// How many buffers the second output renders into.
const SLOTS: usize = 3;

/// The longest the output goes without a frame, so a still screen keeps its stream alive.
const IDLE_FRAME: Duration = Duration::from_secs(1);

/// What the embedder asks of the second output.
pub(crate) enum Request {
	/// Show the output at `width` x `height`, its frames going to `frames`.
	Open {
		width: u32,
		height: u32,
		frames: FrameSender,
	},
	/// Take the output away.
	Close,
}

/// The second output, while it is open.
pub(in crate::shell) struct SecondOutput {
	output: Output,
	global: GlobalId,
	size: Size<i32, Physical>,
	/// Its top left corner, at the first output's right edge.
	origin: Point<i32, Logical>,
	slots: Vec<Option<Dmabuf>>,
	delivered: Vec<Option<u64>>,
	fences: Vec<Option<RegistrationToken>>,
	next_generation: u64,
	damage: FrameDamage,
	frames: FrameSender,
	releases: ReleaseSender,
	release_source: RegistrationToken,
	/// Something committed since the last frame.
	dirty: bool,
	last_frame: Option<Instant>,
	sequence: u64,
	/// Wayland toplevels that asked to be fullscreen on this output.
	xdg: HashSet<WindowId>,
}

impl SecondOutput {
	/// Whether the window of `meta` is on this output.
	pub(in crate::shell) fn holds(&self, meta: &WindowMeta) -> bool {
		match meta.kind {
			WindowKind::Xdg => self.xdg.contains(&meta.id),
			_ => holds_geometry(self.origin, self.size, meta.geometry),
		}
	}
}

impl FerriscopeState {
	/// Apply a request of the embedder.
	pub(in crate::shell) fn second_output_request(&mut self, request: Request) {
		match request {
			Request::Open { width, height, frames } => self.open_second_output(width, height, frames),
			Request::Close => self.close_second_output(),
		}
	}

	fn open_second_output(&mut self, width: u32, height: u32, frames: FrameSender) {
		self.close_second_output();
		let valid = |side: u32| side > 0 && side <= 16384 && side.is_multiple_of(2);
		if !valid(width) || !valid(height) {
			tracing::warn!(width, height, "ignoring a second output the compositor cannot use");
			return;
		}
		let size = Size::<i32, Physical>::from((width as i32, height as i32));
		let origin = Point::<i32, Logical>::from((self.output_rect().size.w, 0));
		let output = Output::new(
			"ferriscope-1".to_string(),
			PhysicalProperties {
				size: Size::<i32, smithay::utils::Raw>::from((0, 0)),
				subpixel: Subpixel::Unknown,
				make: "ferriscope".into(),
				model: "headless".into(),
				serial_number: "1".into(),
			},
		);
		let global = output.create_global::<Self>(&self.display_handle);
		let mode = OutputMode {
			size,
			refresh: (self.config.rate * 1000.0).round() as i32,
		};
		output.set_preferred(mode);
		output.change_current_state(
			Some(mode),
			Some(Transform::Normal),
			Some(OutputScale::Integer(1)),
			Some(origin),
		);
		let (releases, channel) = ReleaseSender::channel();
		let release_source = match self
			.loop_handle
			.insert_source(channel, |event, _, state: &mut Self| match event {
				calloop::channel::Event::Msg(release) => state.second_output_release(release),
				calloop::channel::Event::Closed => {},
			}) {
			Ok(token) => token,
			Err(e) => {
				tracing::error!("insert the second output's release channel: {e:?}");
				self.display_handle.remove_global::<Self>(global);
				return;
			},
		};
		tracing::info!(width, height, x = origin.x, "second output opened");
		self.second_output = Some(SecondOutput {
			output,
			global,
			size,
			origin,
			slots: vec![None; SLOTS],
			delivered: vec![None; SLOTS],
			fences: vec![None; SLOTS],
			next_generation: 1,
			damage: FrameDamage::new(size, SLOTS),
			frames,
			releases,
			release_source,
			dirty: true,
			last_frame: None,
			sequence: 0,
			xdg: HashSet::new(),
		});
		self.mark_focus_dirty();
	}

	fn close_second_output(&mut self) {
		// Its X11 windows move onto the first output, where the app finds them again; its
		// Wayland toplevels are the focus pass's again.
		let moved: Vec<(smithay::xwayland::X11Surface, smithay::utils::Rectangle<i32, Logical>)> =
			match &self.second_output {
				Some(second) => self
					.windows
					.x11_metas()
					.into_iter()
					.filter(|meta| second.holds(meta))
					.filter_map(|meta| {
						let surface = self.windows.window(meta.id)?.x11_surface()?.clone();
						let geometry = smithay::utils::Rectangle::new(
							Point::from((meta.geometry.x - second.origin.x, meta.geometry.y - second.origin.y)),
							Size::from((meta.geometry.w, meta.geometry.h)),
						);
						Some((surface, geometry))
					})
					.collect(),
				None => return,
			};
		for (surface, geometry) in moved {
			if let Err(e) = surface.configure(geometry) {
				tracing::debug!("move a window off the second output: {e:?}");
			}
		}
		let Some(second) = self.second_output.take() else {
			return;
		};
		self.loop_handle.remove(second.release_source);
		for token in second.fences.into_iter().flatten() {
			self.loop_handle.remove(token);
		}
		self.display_handle.remove_global::<Self>(second.global);
		// Its windows go back to the focus pass.
		self.mark_focus_dirty();
		tracing::info!("second output closed");
	}

	/// The first output changed its size: the second moves to its new right edge, and its X11
	/// windows move with it.
	pub(in crate::shell) fn move_second_output(&mut self) {
		let width = self.output_rect().size.w;
		let Some(second) = &self.second_output else {
			return;
		};
		let origin = Point::<i32, Logical>::from((width, 0));
		let (dx, dy) = (origin.x - second.origin.x, origin.y - second.origin.y);
		let moved: Vec<(WindowId, smithay::xwayland::X11Surface, crate::focus::Geometry)> = self
			.windows
			.x11_metas()
			.into_iter()
			.filter(|meta| second.holds(meta))
			.filter_map(|meta| {
				let surface = self.windows.window(meta.id)?.x11_surface()?.clone();
				let geometry = crate::focus::Geometry {
					x: meta.geometry.x + dx,
					y: meta.geometry.y + dy,
					..meta.geometry
				};
				Some((meta.id, surface, geometry))
			})
			.collect();
		for (id, surface, geometry) in moved {
			let rectangle = smithay::utils::Rectangle::new(
				Point::from((geometry.x, geometry.y)),
				Size::from((geometry.w, geometry.h)),
			);
			if let Err(e) = surface.configure(rectangle) {
				tracing::debug!("move a window with the second output: {e:?}");
				continue;
			}
			// The window is on the moved output at once, before X confirms the move.
			if let Some(managed) = self.windows.get_mut(id) {
				managed.meta.geometry = geometry;
			}
		}
		if let Some(second) = &mut self.second_output {
			second.origin = origin;
			second
				.output
				.change_current_state(None, None, None, Some(second.origin));
			second.dirty = true;
		}
		self.mark_focus_dirty();
	}

	/// Whether the window of `meta` is on the second output.
	pub(in crate::shell) fn on_second_output(&self, meta: &WindowMeta) -> bool {
		self.second_output.as_ref().is_some_and(|second| second.holds(meta))
	}

	/// A Wayland toplevel asked to be fullscreen on `output`: whether that is the second output,
	/// which then holds it.
	pub(in crate::shell) fn fullscreen_on_second_output(
		&mut self,
		surface: &ToplevelSurface,
		output: &smithay::reexports::wayland_server::protocol::wl_output::WlOutput,
	) -> bool {
		let Some(second) = &mut self.second_output else {
			return false;
		};
		if !second.output.owns(output) {
			return false;
		}
		let root = crate::shell::geometry::root_surface(surface.wl_surface());
		let Some(id) = self.windows.id_of_root_surface(&root) else {
			return false;
		};
		second.xdg.insert(id);
		second.dirty = true;
		let size = Size::<i32, Logical>::from((second.size.w, second.size.h));
		surface.with_pending_state(|state| {
			state.states.set(xdg_toplevel::State::Fullscreen);
			state.size = Some(size);
		});
		// The second output is not scaled.
		Self::set_surface_scale(surface.wl_surface(), 1.0);
		surface.send_configure();
		self.mark_focus_dirty();
		true
	}

	/// Something committed: the second output draws a new frame at the next tick.
	pub(in crate::shell) fn second_output_commit(&mut self) {
		if let Some(second) = &mut self.second_output {
			second.dirty = true;
		}
	}

	/// The windows on the second output, topmost first, with their top left corner on it.
	fn second_output_windows(&self) -> Vec<(Window, Point<i32, Logical>)> {
		let Some(second) = &self.second_output else {
			return Vec::new();
		};
		// X11 windows topmost first, then Wayland toplevels, newest on top.
		let x11 = self.windows.x11_metas();
		let mut xdg = self.windows.xdg_metas();
		xdg.reverse();
		xdg.into_iter()
			.chain(x11)
			.filter(|meta| second.holds(meta))
			.filter_map(|meta| {
				let window = self.windows.window(meta.id)?.clone();
				let location = match meta.kind {
					WindowKind::Xdg => Point::from((0, 0)),
					_ => Point::from((meta.geometry.x - second.origin.x, meta.geometry.y - second.origin.y)),
				};
				Some((window, location))
			})
			.collect()
	}

	/// The fill of the window that fills the second output: the topmost one at its corner.
	fn second_output_fill(&self, windows: &[(Window, Point<i32, Logical>)]) -> Option<(Window, Option<OutputFill>)> {
		let second = self.second_output.as_ref()?;
		let (window, _) = windows.iter().find(|(_, location)| *location == Point::from((0, 0)))?;
		let size = self.window_source_size(window)?;
		let output = Size::<i32, Logical>::from((second.size.w, second.size.h));
		Some((window.clone(), OutputFill::for_source(output, size)))
	}

	/// Draw and deliver the second output's frame, if one is due. Runs on the frame-callback tick.
	pub(in crate::shell) fn service_second_output(&mut self, now: Instant) {
		let Some(second) = &self.second_output else {
			return;
		};
		let due = second.dirty
			|| second
				.last_frame
				.is_none_or(|last| now.duration_since(last) >= IDLE_FRAME);
		if !due {
			return;
		}
		let Some(slot) = pick_free_slot(&second.delivered) else {
			return;
		};
		if let Err(e) = self.render_second_output(slot, now) {
			tracing::warn!("second output: {e}");
		}
	}

	fn render_second_output(&mut self, slot: usize, now: Instant) -> crate::error::Result<()> {
		use crate::error::Error;

		let windows = self.second_output_windows();
		let fill = self.second_output_fill(&windows);
		let mut elements: Vec<FrameRenderElements> = Vec::new();
		for (window, location) in &windows {
			let Some(surface) = self.window_content_surface(window) else {
				continue;
			};
			let location = Point::<i32, Physical>::from((location.x, location.y));
			let surface_elements = render_elements_from_surface_tree::<
				VulkanRenderer,
				Wrap<WaylandSurfaceRenderElement<VulkanRenderer>>,
			>(&mut self.renderer, &surface, location, 1.0, 1.0, Kind::Unspecified);
			match &fill {
				Some((filled, Some(fill))) if filled == window => {
					let target =
						Point::<i32, Physical>::from((fill.offset.0.round() as i32, fill.offset.1.round() as i32));
					elements.extend(surface_elements.into_iter().map(|element| {
						let rescaled = RescaleRenderElement::from_element(element, location, (fill.scale, fill.scale));
						let relocated =
							RelocateRenderElement::from_element(rescaled, target - location, Relocate::Relative);
						FrameRenderElements::ScaledOverlay(SdrOnHdr::new(relocated, None))
					}));
				},
				_ => elements.extend(
					surface_elements
						.into_iter()
						.map(|element| FrameRenderElements::Layer(SdrOnHdr::new(element, None))),
				),
			}
		}

		let second = self.second_output.as_mut().expect("checked by the caller");
		if second.slots[slot].is_none() {
			let format = &self.sdr_format;
			let buffer = self
				.allocator
				.create_buffer(
					second.size.w as u32,
					second.size.h as u32,
					format.code,
					&format.modifiers,
				)
				.map_err(|e| Error::Gpu(format!("allocate the second output's buffer: {e}")))?;
			second.slots[slot] = Some(
				buffer
					.export()
					.map_err(|e| Error::Gpu(format!("export the second output's buffer: {e:?}")))?,
			);
			second.damage.ages.invalidate(slot);
		}
		let dmabuf = second.slots[slot].clone().expect("allocated above");
		let sync = {
			let mut target_buffer = dmabuf.clone();
			let mut target = Bind::bind(&mut self.renderer, &mut target_buffer)
				.map_err(|e| Error::Render(format!("bind the second output's buffer: {e:?}")))?;
			render_into(&mut self.renderer, &mut target, &elements, &mut second.damage, slot)?
		};
		drop(elements);
		self.hold_frame_buffers(&sync);
		let acquire_fence = export_acquire_fence(&mut self.renderer, &sync)?;
		let second = self.second_output.as_mut().expect("checked by the caller");
		let generation = second.next_generation;
		second.next_generation = second.next_generation.wrapping_add(1);
		let buffer_id = encode_handle(slot, generation);
		let frame = Frame {
			info: FrameInfo {
				sequence: second.sequence,
				captured_at: now,
				width: second.size.w as u32,
				height: second.size.h as u32,
				colour: ColourMetadata::sdr(),
			},
			data: FrameData::DmaBuf(DmaBufFrame {
				buffer_id,
				dmabuf,
				acquire_fence,
				release: Some(ReleaseGuard::new(second.releases.clone(), buffer_id)),
			}),
		};
		second.delivered[slot] = Some(generation);
		match second.frames.offer(frame) {
			Ok(OfferOutcome::Enqueued | OfferOutcome::Replaced) => {
				second.sequence += 1;
				second.dirty = false;
				second.last_frame = Some(now);
				Ok(())
			},
			Err(_) => {
				// The embedder dropped its end: the output goes.
				self.close_second_output();
				Ok(())
			},
		}
	}

	/// A frame of the second output came back.
	fn second_output_release(&mut self, release: Release) {
		let Some(second) = &mut self.second_output else {
			return;
		};
		let ReleaseCheck::Apply(slot) = classify_release(release.buffer_id, &second.delivered) else {
			return;
		};
		if second.fences[slot].is_some() {
			return;
		}
		match release.fence {
			None => second.delivered[slot] = None,
			Some(fence) => self.watch_second_output_fence(slot, fence),
		}
	}

	fn watch_second_output_fence(&mut self, slot: usize, fence: OwnedFd) {
		let source = Generic::new(fence, Interest::READ, Mode::Level);
		let inserted = self.loop_handle.insert_source(source, move |_, _, state: &mut Self| {
			if let Some(second) = &mut state.second_output {
				second.fences[slot] = None;
				second.delivered[slot] = None;
			}
			Ok(PostAction::Remove)
		});
		match inserted {
			Ok(token) => {
				if let Some(second) = &mut self.second_output {
					second.fences[slot] = Some(token);
				}
			},
			Err(e) => tracing::error!("watch the second output's release fence: {e:?}"),
		}
	}

	/// Move the pointer to (`x`, `y`) on the second output, onto the window there.
	pub(in crate::shell) fn second_output_pointer(&mut self, x: f64, y: f64) {
		let Some(origin) = self.second_output.as_ref().map(|second| second.origin) else {
			return;
		};
		let windows = self.second_output_windows();
		let fill = self.second_output_fill(&windows);
		let mut target = None;
		for (window, location) in &windows {
			// The point in the window's own space.
			let local = match &fill {
				Some((filled, Some(fill))) if filled == window => {
					let (cx, cy) = fill.output_to_content(x, y);
					Point::<f64, Logical>::from((cx, cy))
				},
				_ => Point::<f64, Logical>::from((x - f64::from(location.x), y - f64::from(location.y))),
			};
			if let Some((surface, offset)) = window.surface_under(local, WindowSurfaceType::ALL) {
				// Global coordinates: the window's corner on the second output.
				let corner =
					Point::<f64, Logical>::from((f64::from(origin.x + location.x), f64::from(origin.y + location.y)));
				target = Some(((surface, corner + offset.to_f64()), corner + local));
				break;
			}
		}
		let Some((under, location)) = target else {
			return;
		};
		if let Some(pointer) = self.seat.get_pointer() {
			self.deliver_motion(&pointer, Some(under), location);
			pointer.frame(self);
		}
	}
}

/// Whether a window of `geometry` is on the output at `origin` of `size`: whether its centre is.
fn holds_geometry(origin: Point<i32, Logical>, size: Size<i32, Physical>, geometry: crate::focus::Geometry) -> bool {
	let (x, y) = (geometry.x + geometry.w / 2, geometry.y + geometry.h / 2);
	geometry.w > 0 && geometry.h > 0 && x >= origin.x && x < origin.x + size.w && y >= origin.y && y < origin.y + size.h
}

#[cfg(test)]
mod tests {
	use smithay::utils::{Point, Size};

	use crate::focus::Geometry;

	#[test]
	fn a_window_is_on_the_output_that_holds_its_centre() {
		let holds = |x, y, w, h| {
			super::holds_geometry(Point::from((1920, 0)), Size::from((1280, 720)), Geometry { x, y, w, h })
		};
		// A window fullscreen on the second monitor, at the first's right edge.
		assert!(holds(1920, 0, 1280, 720));
		// The first monitor's window, and one that only overlaps the edge.
		assert!(!holds(0, 0, 1920, 1080));
		assert!(!holds(1800, 0, 200, 200));
		// An empty window is on no output.
		assert!(!holds(2000, 0, 0, 0));
	}
}
