//! Output-fill helpers and the scene/output coordinate maps.

use smithay::{
	backend::renderer::utils::RendererSurfaceStateUserData,
	desktop::{Window, find_popup_root_surface},
	output::Scale as OutputScale,
	reexports::wayland_server::protocol::wl_surface::WlSurface,
	utils::{Logical, Point, Rectangle, Size},
	wayland::{
		compositor::{get_parent, with_states},
		fractional_scale::with_fractional_scale,
		shell::xdg::SurfaceCachedState,
	},
};

use crate::scaling::OutputFill;

use crate::shell::FerriscopeState;

/// The `wl_surface` backing a window, whether Wayland or X11.
pub(in crate::shell) fn window_wl_surface(window: &Window) -> Option<WlSurface> {
	if let Some(toplevel) = window.toplevel() {
		Some(toplevel.wl_surface().clone())
	} else {
		window.x11_surface().and_then(|surface| surface.wl_surface())
	}
}

/// The union of two half-open output-space rects `(x0, y0, x1, y1)`.
pub(in crate::shell) fn union_rect(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
	(a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))
}

/// Map an output-space pointer position into an overlay's surface-local
/// (content) space for the pointer hit-test.
///
/// The overlay is drawn through its own centred content-to-output fit
/// (`OutputFill`), independent of the role holder, so the input region must be
/// hit-tested in the content space that fit maps from. With no fit (the content
/// already fills the output) the overlay is placed at its scene location and
/// the point is simply relative to the window origin.
pub(in crate::shell) fn overlay_pointer_point(
	pos: Point<f64, Logical>,
	fill: Option<OutputFill>,
	location: Point<i32, Logical>,
) -> Point<f64, Logical> {
	match fill {
		Some(fill) => {
			let (cx, cy) = fill.output_to_content(pos.x, pos.y);
			Point::from((cx, cy))
		},
		None => pos - location.to_f64(),
	}
}

/// Walk a surface to its root, bounded so a malformed parent chain cannot loop.
pub(in crate::shell) fn root_surface(surface: &WlSurface) -> WlSurface {
	let mut root = surface.clone();
	for _ in 0..128 {
		match get_parent(&root) {
			Some(parent) => root = parent,
			None => break,
		}
	}
	root
}

/// `scale`, or 1.0 when it is not a number from 1.0 to 5.0.
fn usable_scale(scale: f64) -> f64 {
	if (1.0..=5.0).contains(&scale) { scale } else { 1.0 }
}

/// `output` in the logical pixels of a client that draws at `scale`.
fn scaled_size(output: Size<i32, Logical>, scale: f64) -> Size<i32, Logical> {
	let side = |value: i32| ((f64::from(value) / scale).round() as i32).max(1);
	Size::from((side(output.w), side(output.h)))
}

impl FerriscopeState {
	/// The output's own size at the output origin — the true output size, not
	/// the bounding box of mapped windows.
	///
	/// `config.width`/`config.height` follow the output's current mode (see
	/// [`Self::set_display_mode`]), so those are exact. Used for classification and as the target of
	/// the output-fill transform.
	pub(in crate::shell) fn output_rect(&self) -> Rectangle<i32, Logical> {
		Rectangle::from_size(Size::from((self.config.width as i32, self.config.height as i32)))
	}

	/// How large Wayland windows draw their content ([`crate::CompositorConfig::scale`]).
	pub(in crate::shell) fn wayland_scale(&self) -> f64 {
		usable_scale(self.config.scale)
	}

	/// The size a Wayland toplevel is configured to: the output in the client's logical pixels.
	///
	/// The client draws at [`Self::wayland_scale`], so its buffer has the size of the output, and
	/// the output-fill transform puts it there pixel for pixel and maps input back.
	pub(in crate::shell) fn toplevel_size(&self) -> Size<i32, Logical> {
		scaled_size(self.output_rect().size, self.wayland_scale())
	}

	/// Tell `surface` to draw at `scale`, if its client asked for a fractional scale.
	pub(in crate::shell) fn set_surface_scale(surface: &WlSurface, scale: f64) {
		with_states(surface, |states| {
			with_fractional_scale(states, |fractional| fractional.set_preferred_scale(scale));
		});
	}

	/// The scene position of a window's surface.
	///
	/// A window's place in the space is its geometry's corner. A client that
	/// draws its own shadow (GTK) has its surface start left of and above that.
	pub(in crate::shell) fn surface_origin(&self, window: &Window) -> Option<Point<i32, Logical>> {
		Some(self.space.element_location(window)? - window.geometry().loc)
	}

	/// The committed content size of the role holder, in logical pixels.
	///
	/// The committed buffer is the actual content a client presents; for
	/// Proton/Wine the outer window can be larger than the game's render
	/// surface, so the window geometry is not a reliable content size. Falls
	/// back to the window geometry before the first buffer is committed.
	pub(in crate::shell) fn role_source_size(&self) -> Option<Size<i32, Logical>> {
		self.window_content_size(self.focus.fullscreen()?)
	}

	/// The size of `window` without its shadow: the geometry a Wayland window
	/// set, else its [`Self::window_source_size`].
	fn window_content_size(&self, window: &Window) -> Option<Size<i32, Logical>> {
		let has_geometry = window.toplevel().is_some_and(|toplevel| {
			with_states(toplevel.wl_surface(), |states| {
				let mut state = states.cached_state.get::<SurfaceCachedState>();
				state.current().geometry.is_some()
			})
		});
		if has_geometry {
			Some(window.geometry().size)
		} else {
			self.window_source_size(window)
		}
	}

	/// The committed content size of `window`, in logical pixels.
	///
	/// This is the surface size, the viewport destination when the client set
	/// one, because that is the size the surface is drawn and hit-tested at; the
	/// buffer size would mis-scale a viewported surface. The committed buffer is
	/// the actual content a client presents; for
	/// Proton/Wine the outer window can be larger than the game's render
	/// surface, so the window geometry is not a reliable content size. Falls
	/// back to the window geometry before the first buffer is committed. Used
	/// for the role holder's output fill and for an overlay's own
	/// content-to-output fill while it is active.
	pub(in crate::shell) fn window_source_size(&self, window: &Window) -> Option<Size<i32, Logical>> {
		let surface = self.window_content_surface(window)?;
		let buffer = with_states(&surface, |states| {
			states
				.data_map
				.get::<RendererSurfaceStateUserData>()
				.and_then(|data| data.lock().unwrap().surface_size())
		});
		buffer.or_else(|| Some(window.geometry().size))
	}

	/// The transform that scales the role holder's content to fill the output,
	/// or [`None`] when it already fills it.
	///
	/// The role holder is always a [`SurfaceKind::Toplevel`] (it enters the role
	/// through `map_toplevel`), so `should_fill_output` holds by construction and
	/// the (X11-round-tripping) Steam classification is not needed here.
	pub(in crate::shell) fn output_fill(&self) -> Option<OutputFill> {
		let source = self.role_source_size()?;
		let scale = self.wayland_scale();
		// A scaled toplevel drew the output's pixels, but its logical size is rounded: a fit would
		// resample it by a fraction of a pixel.
		if scale != 1.0 && source == self.toplevel_size() {
			return Some(OutputFill {
				scale,
				offset: (0.0, 0.0),
			});
		}
		OutputFill::for_source(self.output_rect().size, source)
	}

	/// The transform a window in the scene is drawn and hit-tested through, about its place in the
	/// scene: the role holder's output fill, and [`Self::wayland_scale`] for the Wayland windows
	/// over it (dialogs). A window's popups go with it.
	pub(in crate::shell) fn window_fill(&self, window: &Window) -> Option<OutputFill> {
		if self.focus.fullscreen() == Some(window) {
			return self.output_fill();
		}
		let scale = self.wayland_scale();
		(scale != 1.0 && window.toplevel().is_some()).then_some(OutputFill {
			scale,
			offset: (0.0, 0.0),
		})
	}

	/// Output pixels per pixel of the window that `surface` or its popup belongs to.
	pub(in crate::shell) fn surface_scale(&self, surface: &WlSurface) -> f64 {
		let root = root_surface(surface);
		let root = self
			.popups
			.find_popup(&root)
			.and_then(|popup| find_popup_root_surface(&popup).ok())
			.unwrap_or(root);
		self.window_for_wl_surface(&root)
			.and_then(|window| self.window_fill(&window))
			.map_or(1.0, |fill| fill.scale)
	}

	/// The output's scale as clients see it: the next whole number, for those that do not know
	/// `wp_fractional_scale_v1` (GTK 3), so their buffer is scaled down instead of up. The
	/// output's logical size stays its size in pixels, which Xwayland takes for its screen.
	pub(in crate::shell) fn advertised_scale(scale: f64) -> OutputScale {
		OutputScale::Custom {
			advertised_integer: usable_scale(scale).ceil() as i32,
			fractional: 1.0,
		}
	}

	/// The corner of the role holder's geometry in scene coordinates.
	pub(in crate::shell) fn role_origin(&self) -> Point<f64, Logical> {
		self.focus
			.fullscreen()
			.and_then(|window| self.space.element_location(window))
			.map(|location| location.to_f64())
			.unwrap_or_default()
	}

	/// Map an output-space point into the role holder's scene space, inverting
	/// the output-fill transform.
	///
	/// A no-op when the role holder already fills the output, so unscaled
	/// sessions are unchanged.
	pub(in crate::shell) fn output_to_scene(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
		match self.output_fill() {
			Some(fill) => {
				let (x, y) = fill.output_to_content(pos.x, pos.y);
				let origin = self.role_origin();
				Point::from((x + origin.x, y + origin.y))
			},
			None => pos,
		}
	}

	/// Map a role-holder scene-space point back into output space.
	pub(in crate::shell) fn scene_to_output(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
		match self.output_fill() {
			Some(fill) => {
				let origin = self.role_origin();
				let (x, y) = fill.content_to_output(pos.x - origin.x, pos.y - origin.y);
				Point::from((x, y))
			},
			None => pos,
		}
	}

	/// The window whose root surface is `surface`, if any.
	pub(in crate::shell) fn window_for_wl_surface(&self, surface: &WlSurface) -> Option<Window> {
		let root = root_surface(surface);
		self.space
			.elements()
			.find(|window| window_wl_surface(window).as_ref() == Some(&root))
			.cloned()
	}

	/// The scene position of the surface of the window `surface` belongs to.
	pub(in crate::shell) fn window_origin_for_surface(&self, surface: &WlSurface) -> Option<Point<f64, Logical>> {
		let window = self.window_for_wl_surface(surface)?;
		self.surface_origin(&window).map(|origin| origin.to_f64())
	}

	/// The output-space centre of the window `surface` belongs to.
	pub(in crate::shell) fn window_center_for_surface(&self, surface: &WlSurface) -> Option<Point<f64, Logical>> {
		let window = self.window_for_wl_surface(surface)?;
		let location = self.space.element_location(&window)?.to_f64();
		let size = window.geometry().size;
		Some(location + Point::from((f64::from(size.w) / 2.0, f64::from(size.h) / 2.0)))
	}

	/// A window's rendered content rect in output space, half-open
	/// (`x0..x1`, `y0..y1`).
	///
	/// Steam overlays are always fit to the output, and the windows in the scene are drawn through
	/// their [`Self::window_fill`].
	pub(in crate::shell) fn rendered_window_rect(&self, window: &Window) -> (f64, f64, f64, f64) {
		let output = self.output_rect().size;
		let overlay = self.overlays.iter().find(|overlay| &overlay.window == window);
		let transformed = if overlay.is_some_and(|overlay| overlay.role != crate::shell::OverlayLayer::External) {
			let source = self.window_source_size(window).unwrap_or_default();
			let Some(fill) = OutputFill::for_source(output, source) else {
				// Identity fill for this window: it fills the output.
				return (0.0, 0.0, f64::from(output.w), f64::from(output.h));
			};
			Some((fill, source))
		} else {
			self.window_fill(window).zip(self.window_content_size(window))
		};
		if let Some((fill, source)) = transformed {
			let (x0, y0) = fill.content_to_output(0.0, 0.0);
			let (x1, y1) = fill.content_to_output(f64::from(source.w), f64::from(source.h));
			// A scaled window's rounded size can end a fraction past the output.
			return (x0, y0, x1.min(f64::from(output.w)), y1.min(f64::from(output.h)));
		}
		let location = match overlay {
			Some(overlay) => overlay.location.to_f64(),
			None => self
				.space
				.element_location(window)
				.map(|p| p.to_f64())
				.unwrap_or_default(),
		};
		let size = self
			.window_content_size(window)
			.unwrap_or_else(|| window.geometry().size);
		(
			location.x,
			location.y,
			location.x + f64::from(size.w),
			location.y + f64::from(size.h),
		)
	}

	/// A surface's committed content size in logical (surface-local) pixels,
	/// falling back to its window geometry before the first buffer commit.
	pub(in crate::shell) fn surface_logical_size(&self, surface: &WlSurface) -> Option<Size<i32, Logical>> {
		with_states(surface, |states| {
			states
				.data_map
				.get::<RendererSurfaceStateUserData>()
				.and_then(|data| data.lock().unwrap().surface_size())
		})
		.or_else(|| self.window_for_wl_surface(surface).map(|window| window.geometry().size))
	}
}

#[cfg(test)]
mod tests {

	use smithay::utils::{Logical, Point, Size};

	use super::*;
	use crate::scaling::OutputFill;

	#[test]
	fn a_scaled_toplevel_draws_the_whole_output() {
		// The client draws `logical * scale` pixels, rounded: that must be the output again.
		for (width, height) in [(2340, 1080), (2100, 1080), (1920, 1080), (3024, 1964), (2560, 1600)] {
			for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
				let logical = scaled_size(Size::from((width, height)), scale);
				let drawn = |side: i32| (f64::from(side) * scale).round() as i32;
				let off = (drawn(logical.w) - width).abs().max((drawn(logical.h) - height).abs());
				assert!(off <= 1, "{width}x{height} at {scale}: {logical:?} is off by {off}");
			}
		}
	}

	#[test]
	fn an_unusable_scale_is_one() {
		assert_eq!(usable_scale(1.5), 1.5);
		for scale in [0.0, 0.5, -1.0, 5.5, f64::NAN, f64::INFINITY] {
			assert_eq!(usable_scale(scale), 1.0, "{scale}");
		}
	}

	#[test]
	fn overlay_pointer_point_inverts_the_overlay_fit() {
		// A 60x60 overlay content on a 320x240 output is fit `4x`, centred at
		// x offset 40 (`steam_overlay_is_composited_over_a_scaled_role`). The
		// point (150, 120) is over the overlay's *drawn* area; it maps into the
		// 60x60 content it was rendered from.
		let fill = OutputFill::for_source(Size::from((320, 240)), Size::from((60, 60))).expect("fit");
		let point = Point::<f64, Logical>::from((150.0, 120.0));
		let local = overlay_pointer_point(point, Some(fill), Point::from((10, 10)));
		assert!(
			local.x >= 0.0 && local.x < 60.0 && local.y >= 0.0 && local.y < 60.0,
			"a point over the drawn overlay must map into its content: {local:?}"
		);
		// A raw hit-test relative to the window origin would fall outside the
		// 60x60 content and miss the overlay.
		let raw = point - Point::<f64, Logical>::from((10.0, 10.0));
		assert!(raw.x >= 60.0 || raw.y >= 60.0, "the raw point is {raw:?}");
	}

	#[test]
	fn overlay_pointer_point_without_a_fit_is_relative_to_the_window() {
		// With no fit the overlay keeps its scene placement: the point is
		// relative to the window origin.
		let point = Point::<f64, Logical>::from((250.0, 130.0));
		let local = overlay_pointer_point(point, None, Point::from((10, 10)));
		assert_eq!(local, Point::from((240.0, 120.0)));
	}
}
