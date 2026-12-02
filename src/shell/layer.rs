//! `wlr_layer_shell_v1`: notification daemons, a launcher's quick menu, a
//! performance overlay.
//!
//! gamescope makes every layer surface an external overlay
//! (`wlserver.cpp:2220`, `isExternalOverlay`): it never takes part in the focus
//! election, and it is painted over the base layer and its override, under the
//! Steam overlay, the notification and the cursor (`steamcompmgr.cpp:3447`).
//! ferriscope does the same. Layer surfaces stay out of the window table, so
//! [`crate::focus::pick`] never sees them, and a notification never takes the
//! base layer from the game.
//!
//! Two deliberate differences from gamescope:
//!
//! - **Geometry.** A layer surface gets the size and position its anchors, size
//!   and margins ask for ([`LayerMap::arrange`]). gamescope configures every
//!   layer surface to the output size, which suits a performance overlay but
//!   would turn a notification into a full-output surface.
//! - **Input.** gamescope gives an external overlay no input. ferriscope gives
//!   the keyboard and the pointer to the topmost Overlay or Top layer surface
//!   that asks for exclusive keyboard interactivity, while it is mapped. Every
//!   other layer surface, such as a notification, is input-transparent, so it
//!   cannot take the keyboard from the game or break its pointer lock.
//!
//! Only the Overlay and Top layers are drawn: the base layer covers the output,
//! so the Bottom and Background layers would be hidden behind it. They are still
//! configured and get frame callbacks, so their clients keep running.
//!
//! [`LayerMap::arrange`]: smithay::desktop::LayerMap::arrange

use std::time::Instant;

use smithay::{
	desktop::{LayerSurface as MappedLayer, WindowSurfaceType, layer_map_for_output},
	reexports::wayland_server::protocol::{wl_output::WlOutput, wl_surface::WlSurface},
	utils::{Logical, Point},
	wayland::{
		compositor::with_states,
		shell::wlr_layer::{
			KeyboardInteractivity, Layer, LayerSurface, LayerSurfaceData, WlrLayerShellHandler, WlrLayerShellState,
		},
	},
};

use crate::shell::FerriscopeState;

/// The layers drawn over the base layer, topmost first.
const DRAWN_LAYERS: [Layer; 2] = [Layer::Overlay, Layer::Top];

impl WlrLayerShellHandler for FerriscopeState {
	fn shell_state(&mut self) -> &mut WlrLayerShellState {
		&mut self.layer_shell_state
	}

	fn new_layer_surface(&mut self, surface: LayerSurface, _output: Option<WlOutput>, layer: Layer, namespace: String) {
		tracing::debug!(namespace, ?layer, "layer surface created");
		// The first configure goes out on the surface's initial commit
		// (`commit_layer`), once the client has set its size and anchors.
		if let Err(e) = layer_map_for_output(&self.output).map_layer(&MappedLayer::new(surface, namespace)) {
			tracing::warn!("map layer surface: {e:?}");
		}
	}

	fn layer_destroyed(&mut self, surface: LayerSurface) {
		let mut map = layer_map_for_output(&self.output);
		let mapped = map.layers().find(|mapped| mapped.layer_surface() == &surface).cloned();
		if let Some(mapped) = mapped {
			tracing::debug!(namespace = mapped.namespace(), "layer surface destroyed");
			map.unmap_layer(&mapped);
		}
		drop(map);
		// Redraw without it, and give the keyboard back if it held it.
		self.scheduler.commit(Instant::now());
		self.sync_layer_keyboard();
	}
}

impl FerriscopeState {
	/// A commit to a layer surface: place it, send its first configure, and
	/// move the keyboard if its claim on it changed. Anything else is ignored.
	pub(in crate::shell) fn commit_layer(&mut self, surface: &WlSurface) {
		let mut map = layer_map_for_output(&self.output);
		let Some(mapped) = map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL).cloned() else {
			return;
		};
		map.arrange();
		drop(map);
		let initial_configure_sent = with_states(surface, |states| {
			states
				.data_map
				.get::<LayerSurfaceData>()
				.map(|data| data.lock().unwrap().initial_configure_sent)
		})
		.unwrap_or(true);
		if !initial_configure_sent {
			mapped.layer_surface().send_configure();
		}
		self.sync_layer_keyboard();
	}

	/// The topmost mapped Overlay or Top layer surface that asks for exclusive
	/// keyboard interactivity: it holds the keyboard and the pointer.
	pub(in crate::shell) fn exclusive_layer(&self) -> Option<WlSurface> {
		let map = layer_map_for_output(&self.output);
		DRAWN_LAYERS.into_iter().find_map(|layer| {
			map.layers_on(layer)
				.rev()
				.find(|mapped| {
					mapped.cached_state().keyboard_interactivity == KeyboardInteractivity::Exclusive
						&& has_buffer(mapped.wl_surface())
				})
				.map(|mapped| mapped.wl_surface().clone())
		})
	}

	/// Run a focus pass when the exclusive layer surface changed, so the
	/// keyboard follows it.
	fn sync_layer_keyboard(&mut self) {
		if self.exclusive_layer().as_ref() != self.focus.layer_keyboard() {
			self.mark_focus_dirty();
		}
	}

	/// The layer surfaces drawn over the base layer, topmost first, each with
	/// its output location. A surface without a buffer puts no pixels in the
	/// frame and is left out.
	pub(in crate::shell) fn drawn_layers(&self) -> Vec<(MappedLayer, Point<i32, Logical>)> {
		let map = layer_map_for_output(&self.output);
		DRAWN_LAYERS
			.into_iter()
			.flat_map(|layer| map.layers_on(layer).rev())
			.filter(|mapped| has_buffer(mapped.wl_surface()))
			.filter_map(|mapped| Some((mapped.clone(), map.layer_geometry(mapped)?.loc)))
			.collect()
	}

	/// Every layer surface, drawn or not, for frame callbacks.
	pub(in crate::shell) fn all_layers(&self) -> Vec<MappedLayer> {
		layer_map_for_output(&self.output).layers().cloned().collect()
	}

	/// The exclusive layer surface's surface under `pos`, in output
	/// coordinates. Other layer surfaces never take the pointer.
	pub(in crate::shell) fn exclusive_layer_under(
		&self,
		pos: Point<f64, Logical>,
	) -> Option<(WlSurface, Point<f64, Logical>)> {
		let surface = self.focus.layer_keyboard()?;
		let map = layer_map_for_output(&self.output);
		let mapped = map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)?;
		let origin = map.layer_geometry(mapped)?.loc;
		let (under, location) = mapped.surface_under(pos - origin.to_f64(), WindowSurfaceType::ALL)?;
		Some((under, (location + origin).to_f64()))
	}
}

/// Whether `surface` has a buffer attached, so it is mapped and draws.
fn has_buffer(surface: &WlSurface) -> bool {
	smithay::backend::renderer::utils::with_renderer_surface_state(surface, |state| state.buffer().is_some())
		.unwrap_or(false)
}
