//! GPU integration tests for the colour management protocols.
//!
//! `wp_color_management_v1` and gamescope's `frog_color_management_v1` are how
//! DXVK, vkd3d-proton (through Mesa's Wayland WSI) and mpv declare a surface's
//! colour space. These tests drive the protocol as such a client would and
//! check what the compositor advertises, accepts and rejects. What the
//! declaration does to the frames is covered by `hdr_output`.
//!
//! They are `#[ignore]`d: they need a render node. Run them alone:
//!
//! ```text
//! cargo test -p ferriscope --test colour_management -- --ignored --test-threads=1 --nocapture
//! ```

use std::{
	os::unix::net::UnixStream,
	path::{Path, PathBuf},
	time::Duration,
};

use ferriscope::{Compositor, CompositorConfig, CompositorHandles, DisplayLuminance, Ready};
use wayland_client::{
	Connection, Dispatch, QueueHandle, WEnum, delegate_noop,
	globals::{GlobalList, GlobalListContents, registry_queue_init},
	protocol::{wl_compositor, wl_output, wl_registry, wl_surface},
};
use wayland_protocols::wp::color_management::v1::client::{
	wp_color_management_output_v1, wp_color_management_surface_feedback_v1, wp_color_management_surface_v1,
	wp_color_manager_v1::{self, Feature, Primaries, RenderIntent, TransferFunction, WpColorManagerV1},
	wp_image_description_creator_params_v1::{self, WpImageDescriptionCreatorParamsV1},
	wp_image_description_info_v1::{self, WpImageDescriptionInfoV1},
	wp_image_description_v1::{self, WpImageDescriptionV1},
};

mod frog {
	#![allow(
		dead_code,
		non_camel_case_types,
		unused_unsafe,
		unused_variables,
		non_upper_case_globals,
		non_snake_case,
		unused_imports,
		missing_docs
	)]
	#![allow(clippy::all)]

	use wayland_client::{self, protocol::*};

	pub mod __interfaces {
		use wayland_client::protocol::__interfaces::*;
		wayland_scanner::generate_interfaces!("protocol/frog-color-management-v1.xml");
	}
	use self::__interfaces::*;

	wayland_scanner::generate_client_code!("protocol/frog-color-management-v1.xml");
}

use frog::{frog_color_managed_surface, frog_color_management_factory_v1};

const READY_TIMEOUT: Duration = Duration::from_secs(30);

struct Session {
	compositor: Option<Compositor>,
	handles: CompositorHandles,
	ready: Ready,
	record_dir: PathBuf,
}

impl Session {
	fn start(hdr: bool) -> Self {
		Self::start_for(hdr, None)
	}

	/// A session whose output is shown on a display of `display_luminance`.
	fn start_for(hdr: bool, display_luminance: Option<DisplayLuminance>) -> Self {
		let nanos = std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.map(|d| d.as_nanos())
			.unwrap_or(0);
		let record_dir = std::env::temp_dir().join(format!("ferriscope-colour-{}-{nanos}", std::process::id()));
		let config = CompositorConfig {
			width: 320,
			height: 240,
			hdr,
			display_luminance,
			output: ferriscope::FrameOutput::Recorder(ferriscope::RecorderOutput {
				dir: Some(record_dir.clone()),
				max_frames: Some(1),
				..ferriscope::RecorderOutput::default()
			}),
			..CompositorConfig::default()
		};
		let (compositor, handles) = Compositor::launch(config).expect("launch compositor");
		let ready = handles.ready.recv_timeout(READY_TIMEOUT).expect("ready handshake");
		Self {
			compositor: Some(compositor),
			handles,
			ready,
			record_dir,
		}
	}

	fn client(&self) -> Client {
		let runtime_dir = std::env::var("XDG_RUNTIME_DIR").expect("XDG_RUNTIME_DIR is set");
		let stream = UnixStream::connect(Path::new(&runtime_dir).join(&self.ready.wayland_display))
			.expect("connect to the compositor socket");
		Client::new(Connection::from_socket(stream).expect("wayland connection"))
	}
}

impl Drop for Session {
	fn drop(&mut self) {
		if let Some(compositor) = self.compositor.take() {
			let _ = compositor.stop();
		}
		let _ = std::fs::remove_dir_all(&self.record_dir);
	}
}

/// What the client heard.
#[derive(Default)]
struct Heard {
	features: Vec<WEnum<Feature>>,
	transfer_functions: Vec<WEnum<TransferFunction>>,
	primaries: Vec<WEnum<Primaries>>,
	manager_done: bool,
	ready: Vec<u32>,
	failed: Vec<String>,
	info: Vec<String>,
	info_done: bool,
	frog_preferred: Option<(WEnum<frog_color_managed_surface::TransferFunction>, u32, u32)>,
	frog_max_frame_average: Option<u32>,
	/// Identities from `preferred_changed` and `preferred_changed2`.
	preferred_changed: Vec<u64>,
	output_changed: usize,
	frog_preferred_count: usize,
}

struct State {
	heard: Heard,
}

struct Client {
	_conn: Connection,
	queue: wayland_client::EventQueue<State>,
	state: State,
	globals: GlobalList,
	compositor: wl_compositor::WlCompositor,
}

impl Client {
	fn new(conn: Connection) -> Self {
		let (globals, mut queue) = registry_queue_init::<State>(&conn).expect("registry");
		let qh = queue.handle();
		let compositor = globals.bind(&qh, 1..=4, ()).expect("wl_compositor");
		let mut state = State {
			heard: Heard::default(),
		};
		queue.roundtrip(&mut state).expect("roundtrip");
		Self {
			_conn: conn,
			queue,
			state,
			globals,
			compositor,
		}
	}

	fn qh(&self) -> QueueHandle<State> {
		self.queue.handle()
	}

	fn roundtrip(&mut self) -> Result<usize, wayland_client::DispatchError> {
		self.queue.roundtrip(&mut self.state)
	}

	fn manager(&mut self) -> WpColorManagerV1 {
		let qh = self.qh();
		let manager: WpColorManagerV1 = self.globals.bind(&qh, 1..=3, ()).expect("wp_color_manager_v1");
		self.roundtrip().expect("roundtrip");
		manager
	}

	fn surface(&self) -> wl_surface::WlSurface {
		self.compositor.create_surface(&self.qh(), ())
	}
}

/// The protocol error code the compositor killed the connection with.
fn protocol_error_code(result: Result<usize, wayland_client::DispatchError>) -> u32 {
	match result {
		Err(wayland_client::DispatchError::Backend(wayland_client::backend::WaylandError::Protocol(error))) => {
			error.code
		},
		other => panic!("expected a protocol error, got {other:?}"),
	}
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
	fn event(
		_: &mut Self,
		_: &wl_registry::WlRegistry,
		_: wl_registry::Event,
		_: &GlobalListContents,
		_: &Connection,
		_: &QueueHandle<Self>,
	) {
	}
}

impl Dispatch<WpColorManagerV1, ()> for State {
	fn event(
		state: &mut Self,
		_: &WpColorManagerV1,
		event: wp_color_manager_v1::Event,
		_: &(),
		_: &Connection,
		_: &QueueHandle<Self>,
	) {
		match event {
			wp_color_manager_v1::Event::SupportedFeature { feature } => state.heard.features.push(feature),
			wp_color_manager_v1::Event::SupportedTfNamed { tf } => state.heard.transfer_functions.push(tf),
			wp_color_manager_v1::Event::SupportedPrimariesNamed { primaries } => state.heard.primaries.push(primaries),
			wp_color_manager_v1::Event::Done => state.heard.manager_done = true,
			_ => {},
		}
	}
}

impl Dispatch<WpImageDescriptionV1, ()> for State {
	fn event(
		state: &mut Self,
		_: &WpImageDescriptionV1,
		event: wp_image_description_v1::Event,
		_: &(),
		_: &Connection,
		_: &QueueHandle<Self>,
	) {
		match event {
			wp_image_description_v1::Event::Ready { identity } => state.heard.ready.push(identity),
			wp_image_description_v1::Event::Ready2 {
				identity_hi,
				identity_lo,
			} => state.heard.ready.push(identity_lo.max(identity_hi)),
			wp_image_description_v1::Event::Failed { msg, .. } => state.heard.failed.push(msg),
			_ => {},
		}
	}
}

impl Dispatch<WpImageDescriptionInfoV1, ()> for State {
	fn event(
		state: &mut Self,
		_: &WpImageDescriptionInfoV1,
		event: wp_image_description_info_v1::Event,
		_: &(),
		_: &Connection,
		_: &QueueHandle<Self>,
	) {
		match event {
			wp_image_description_info_v1::Event::TfNamed { tf } => state.heard.info.push(format!("tf {tf:?}")),
			wp_image_description_info_v1::Event::PrimariesNamed { primaries } => {
				state.heard.info.push(format!("primaries {primaries:?}"))
			},
			wp_image_description_info_v1::Event::Luminances {
				min_lum,
				max_lum,
				reference_lum,
			} => state
				.heard
				.info
				.push(format!("luminances {min_lum} {max_lum} {reference_lum}")),
			wp_image_description_info_v1::Event::TargetLuminance { min_lum, max_lum } => {
				state.heard.info.push(format!("target_luminance {min_lum} {max_lum}"))
			},
			wp_image_description_info_v1::Event::TargetMaxCll { max_cll } => {
				state.heard.info.push(format!("target_max_cll {max_cll}"))
			},
			wp_image_description_info_v1::Event::TargetMaxFall { max_fall } => {
				state.heard.info.push(format!("target_max_fall {max_fall}"))
			},
			wp_image_description_info_v1::Event::Done => state.heard.info_done = true,
			_ => {},
		}
	}
}

impl Dispatch<frog_color_managed_surface::FrogColorManagedSurface, ()> for State {
	fn event(
		state: &mut Self,
		_: &frog_color_managed_surface::FrogColorManagedSurface,
		event: frog_color_managed_surface::Event,
		_: &(),
		_: &Connection,
		_: &QueueHandle<Self>,
	) {
		let frog_color_managed_surface::Event::PreferredMetadata {
			transfer_function,
			max_luminance,
			min_luminance,
			max_full_frame_luminance,
			..
		} = event;
		state.heard.frog_preferred = Some((transfer_function, max_luminance, min_luminance));
		state.heard.frog_max_frame_average = Some(max_full_frame_luminance);
		state.heard.frog_preferred_count += 1;
	}
}

impl Dispatch<wp_color_management_surface_feedback_v1::WpColorManagementSurfaceFeedbackV1, ()> for State {
	fn event(
		state: &mut Self,
		_: &wp_color_management_surface_feedback_v1::WpColorManagementSurfaceFeedbackV1,
		event: wp_color_management_surface_feedback_v1::Event,
		_: &(),
		_: &Connection,
		_: &QueueHandle<Self>,
	) {
		match event {
			wp_color_management_surface_feedback_v1::Event::PreferredChanged { identity } => {
				state.heard.preferred_changed.push(u64::from(identity))
			},
			wp_color_management_surface_feedback_v1::Event::PreferredChanged2 {
				identity_hi,
				identity_lo,
			} => state
				.heard
				.preferred_changed
				.push((u64::from(identity_hi) << 32) | u64::from(identity_lo)),
			_ => {},
		}
	}
}

impl Dispatch<wp_color_management_output_v1::WpColorManagementOutputV1, ()> for State {
	fn event(
		state: &mut Self,
		_: &wp_color_management_output_v1::WpColorManagementOutputV1,
		event: wp_color_management_output_v1::Event,
		_: &(),
		_: &Connection,
		_: &QueueHandle<Self>,
	) {
		if let wp_color_management_output_v1::Event::ImageDescriptionChanged = event {
			state.heard.output_changed += 1;
		}
	}
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wl_output::WlOutput);
delegate_noop!(State: ignore wp_color_management_surface_v1::WpColorManagementSurfaceV1);
delegate_noop!(State: ignore WpImageDescriptionCreatorParamsV1);
delegate_noop!(State: ignore frog_color_management_factory_v1::FrogColorManagementFactoryV1);

/// A parametric creator with the given named transfer function and primaries.
fn creator(
	client: &mut Client,
	manager: &WpColorManagerV1,
	tf: TransferFunction,
	primaries: Primaries,
) -> WpImageDescriptionCreatorParamsV1 {
	let qh = client.qh();
	let creator = manager.create_parametric_creator(&qh, ());
	creator.set_tf_named(tf);
	creator.set_primaries_named(primaries);
	creator
}

#[test]
#[ignore = "requires GPU"]
fn hdr_encodings_are_advertised_only_when_hdr_is_enabled() {
	for hdr in [false, true] {
		let session = Session::start(hdr);
		let mut client = session.client();
		let _manager = client.manager();
		let heard = &client.state.heard;
		assert!(heard.manager_done, "the manager sent no done event");
		assert!(heard.features.contains(&WEnum::Value(Feature::Parametric)));
		assert!(
			heard
				.features
				.contains(&WEnum::Value(Feature::SetMasteringDisplayPrimaries))
		);
		assert!(
			heard
				.transfer_functions
				.contains(&WEnum::Value(TransferFunction::Gamma22))
		);
		assert!(heard.primaries.contains(&WEnum::Value(Primaries::Srgb)));
		assert_eq!(
			heard
				.transfer_functions
				.contains(&WEnum::Value(TransferFunction::St2084Pq)),
			hdr
		);
		assert_eq!(
			heard
				.transfer_functions
				.contains(&WEnum::Value(TransferFunction::ExtLinear)),
			hdr
		);
		assert_eq!(heard.primaries.contains(&WEnum::Value(Primaries::Bt2020)), hdr);
		assert_eq!(heard.features.contains(&WEnum::Value(Feature::WindowsScrgb)), hdr);
	}
}

#[test]
#[ignore = "requires GPU"]
fn parametric_descriptions_become_ready_or_fail_as_unsupported() {
	let session = Session::start(true);
	let mut client = session.client();
	let manager = client.manager();
	let qh = client.qh();

	// HDR10: PQ on BT.2020, with mastering metadata.
	let hdr10 = creator(&mut client, &manager, TransferFunction::St2084Pq, Primaries::Bt2020);
	hdr10.set_mastering_display_primaries(708_000, 292_000, 170_000, 797_000, 131_000, 46_000, 312_700, 329_000);
	hdr10.set_mastering_luminance(50, 1000);
	hdr10.set_max_cll(900);
	hdr10.set_max_fall(300);
	let _hdr10 = hdr10.create(&qh, ());
	// scRGB: extended linear on sRGB primaries.
	let scrgb = creator(&mut client, &manager, TransferFunction::ExtLinear, Primaries::Srgb);
	let _scrgb = scrgb.create(&qh, ());
	client.roundtrip().expect("roundtrip");
	assert_eq!(client.state.heard.ready.len(), 2);
	assert!(client.state.heard.failed.is_empty());

	// PQ on sRGB primaries cannot be carried.
	let odd = creator(&mut client, &manager, TransferFunction::St2084Pq, Primaries::Srgb);
	let _odd = odd.create(&qh, ());
	client.roundtrip().expect("roundtrip");
	assert_eq!(client.state.heard.ready.len(), 2);
	assert_eq!(client.state.heard.failed.len(), 1);

	// The predefined Windows descriptions are ready at once.
	let _scrgb = manager.create_windows_scrgb(&qh, ());
	let _bt2100 = manager.create_windows_bt2100(&qh, ());
	client.roundtrip().expect("roundtrip");
	assert_eq!(client.state.heard.ready.len(), 4);
}

#[test]
#[ignore = "requires GPU"]
fn an_incomplete_parameter_set_is_a_protocol_error() {
	let session = Session::start(true);
	let mut client = session.client();
	let manager = client.manager();
	let qh = client.qh();
	let creator = manager.create_parametric_creator(&qh, ());
	creator.set_tf_named(TransferFunction::St2084Pq);
	let _description = creator.create(&qh, ());
	let code = protocol_error_code(client.roundtrip());
	assert_eq!(
		code,
		wp_image_description_creator_params_v1::Error::IncompleteSet as u32
	);
}

#[test]
#[ignore = "requires GPU"]
fn setting_a_parameter_twice_is_a_protocol_error() {
	let session = Session::start(true);
	let mut client = session.client();
	let manager = client.manager();
	let creator = creator(&mut client, &manager, TransferFunction::St2084Pq, Primaries::Bt2020);
	creator.set_max_cll(1000);
	creator.set_max_cll(1000);
	let code = protocol_error_code(client.roundtrip());
	assert_eq!(code, wp_image_description_creator_params_v1::Error::AlreadySet as u32);
}

/// Under Wine's Wayland driver, the Vulkan driver and Wine bind the manager
/// each on their own and can both have an object for one surface (issue #6).
#[test]
#[ignore = "requires GPU"]
fn objects_for_one_surface_from_two_manager_bindings_are_allowed() {
	let session = Session::start(true);
	let mut client = session.client();
	let driver = client.manager();
	let wine = client.manager();
	let qh = client.qh();
	let surface = client.surface();
	let sdr = driver.get_surface(&surface, &qh, ());
	let srgb = creator(&mut client, &driver, TransferFunction::Gamma22, Primaries::Srgb).create(&qh, ());
	sdr.set_image_description(&srgb, RenderIntent::Perceptual);
	let hdr = wine.get_surface(&surface, &qh, ());
	let pq = creator(&mut client, &wine, TransferFunction::St2084Pq, Primaries::Bt2020).create(&qh, ());
	hdr.set_image_description(&pq, RenderIntent::Perceptual);
	surface.commit();
	client.roundtrip().expect("two bindings may each have an object");
	sdr.destroy();
	surface.commit();
	client.roundtrip().expect("roundtrip");
	let _again = driver.get_surface(&surface, &qh, ());
	client.roundtrip().expect("a destroyed object frees its binding");
}

#[test]
#[ignore = "requires GPU"]
fn a_second_colour_management_object_for_a_surface_is_a_protocol_error() {
	let session = Session::start(true);
	let mut client = session.client();
	let manager = client.manager();
	let qh = client.qh();
	let surface = client.surface();
	let _first = manager.get_surface(&surface, &qh, ());
	client.roundtrip().expect("the first object is fine");
	let _second = manager.get_surface(&surface, &qh, ());
	let code = protocol_error_code(client.roundtrip());
	assert_eq!(code, wp_color_manager_v1::Error::SurfaceExists as u32);
}

#[test]
#[ignore = "requires GPU"]
fn an_unsupported_render_intent_is_a_protocol_error() {
	let session = Session::start(true);
	let mut client = session.client();
	let manager = client.manager();
	let qh = client.qh();
	let surface = client.surface();
	let colour_surface = manager.get_surface(&surface, &qh, ());
	let description = creator(&mut client, &manager, TransferFunction::St2084Pq, Primaries::Bt2020).create(&qh, ());
	colour_surface.set_image_description(&description, RenderIntent::Saturation);
	let code = protocol_error_code(client.roundtrip());
	assert_eq!(code, wp_color_management_surface_v1::Error::RenderIntent as u32);
}

#[test]
#[ignore = "requires GPU"]
fn the_preferred_description_follows_the_session() {
	for hdr in [false, true] {
		let session = Session::start(hdr);
		let mut client = session.client();
		let manager = client.manager();
		let qh = client.qh();
		let surface = client.surface();
		let feedback = manager.get_surface_feedback(&surface, &qh, ());
		let preferred = feedback.get_preferred(&qh, ());
		let _info = preferred.get_information(&qh, ());
		client.roundtrip().expect("roundtrip");
		assert_eq!(client.state.heard.ready.len(), 1);
		assert!(client.state.heard.info_done);
		let info = &client.state.heard.info;
		let (tf, primaries) = if hdr {
			("tf Value(St2084Pq)", "primaries Value(Bt2020)")
		} else {
			("tf Value(Gamma22)", "primaries Value(Srgb)")
		};
		assert!(info.iter().any(|line| line == tf), "{info:?}");
		assert!(info.iter().any(|line| line == primaries), "{info:?}");
	}
}

#[test]
#[ignore = "requires GPU"]
fn information_is_refused_for_a_client_created_description() {
	let session = Session::start(true);
	let mut client = session.client();
	let manager = client.manager();
	let qh = client.qh();
	let description = creator(&mut client, &manager, TransferFunction::St2084Pq, Primaries::Bt2020).create(&qh, ());
	let _info = description.get_information(&qh, ());
	let code = protocol_error_code(client.roundtrip());
	assert_eq!(code, wp_image_description_v1::Error::NoInformation as u32);
}

#[test]
#[ignore = "requires GPU"]
fn frog_surfaces_get_the_preferred_metadata() {
	for hdr in [false, true] {
		let session = Session::start(hdr);
		let mut client = session.client();
		let qh = client.qh();
		let factory: frog_color_management_factory_v1::FrogColorManagementFactoryV1 = client
			.globals
			.bind(&qh, 1..=1, ())
			.expect("frog_color_management_factory_v1");
		let surface = client.surface();
		let managed = factory.get_color_managed_surface(&surface, &qh, ());
		managed.set_known_transfer_function(frog_color_managed_surface::TransferFunction::St2084Pq);
		managed.set_known_container_color_volume(frog_color_managed_surface::Primaries::Rec2020);
		managed.set_hdr_metadata(
			34000, 16000, 13250, 34500, 7500, 3000, 15635, 16450, 1000, 50, 1000, 400,
		);
		surface.commit();
		client.roundtrip().expect("roundtrip");
		let (tf, max, min) = client.state.heard.frog_preferred.expect("preferred_metadata");
		if hdr {
			assert_eq!(tf, WEnum::Value(frog_color_managed_surface::TransferFunction::St2084Pq));
			assert_eq!((max, min), (1000, 50));
		} else {
			assert_eq!(tf, WEnum::Value(frog_color_managed_surface::TransferFunction::Gamma22));
		}
	}
}

/// A 600 cd/m2 display with a 0.05 cd/m2 black and a 240 cd/m2 full-frame level.
const DISPLAY: DisplayLuminance = DisplayLuminance {
	min: 500,
	max: 600,
	max_frame_average: 240,
};

/// The `target_*` lines of the preferred description, from the surface
/// feedback and from the output.
fn preferred_targets(display_luminance: Option<DisplayLuminance>, hdr: bool) -> [Vec<String>; 2] {
	let session = Session::start_for(hdr, display_luminance);
	let mut client = session.client();
	let manager = client.manager();
	let qh = client.qh();
	let surface = client.surface();
	let feedback = manager.get_surface_feedback(&surface, &qh, ());
	let _info = feedback.get_preferred(&qh, ()).get_information(&qh, ());
	client.roundtrip().expect("roundtrip");
	let from_feedback = std::mem::take(&mut client.state.heard.info);
	let output: wl_output::WlOutput = client.globals.bind(&qh, 1..=4, ()).expect("wl_output");
	let _info = manager
		.get_output(&output, &qh, ())
		.get_image_description(&qh, ())
		.get_information(&qh, ());
	client.roundtrip().expect("roundtrip");
	let from_output = std::mem::take(&mut client.state.heard.info);
	[from_feedback, from_output].map(|info| info.into_iter().filter(|line| line.starts_with("target_")).collect())
}

#[test]
#[ignore = "requires GPU"]
fn the_preferred_description_targets_the_display() {
	for targets in preferred_targets(Some(DISPLAY), true) {
		assert_eq!(
			targets,
			["target_luminance 500 600", "target_max_cll 600", "target_max_fall 240"]
		);
	}
	// Without a display: a generic 1000 cd/m2 one, with no light levels.
	for targets in preferred_targets(None, true) {
		assert_eq!(targets, ["target_luminance 50 1000"]);
	}
	// An SDR session stays sRGB.
	for targets in preferred_targets(Some(DISPLAY), false) {
		assert_eq!(targets, ["target_luminance 2000 80"]);
	}
}

#[test]
#[ignore = "requires GPU"]
fn frog_surfaces_get_the_display_as_preferred_metadata() {
	for (display_luminance, expected) in [(Some(DISPLAY), (600, 500, 240)), (None, (1000, 50, 400))] {
		let session = Session::start_for(true, display_luminance);
		let mut client = session.client();
		let qh = client.qh();
		let factory: frog_color_management_factory_v1::FrogColorManagementFactoryV1 = client
			.globals
			.bind(&qh, 1..=1, ())
			.expect("frog_color_management_factory_v1");
		let surface = client.surface();
		let _managed = factory.get_color_managed_surface(&surface, &qh, ());
		client.roundtrip().expect("roundtrip");
		let (_, max, min) = client.state.heard.frog_preferred.expect("preferred_metadata");
		let full_frame = client.state.heard.frog_max_frame_average.expect("preferred_metadata");
		assert_eq!((max, min, full_frame), expected);
	}
}

/// The targets of a new preferred description from `feedback` and `output`.
fn targets_now(
	client: &mut Client,
	feedback: &wp_color_management_surface_feedback_v1::WpColorManagementSurfaceFeedbackV1,
	output: &wp_color_management_output_v1::WpColorManagementOutputV1,
) -> [Vec<String>; 2] {
	let qh = client.qh();
	let mut targets = Vec::new();
	for description in [feedback.get_preferred(&qh, ()), output.get_image_description(&qh, ())] {
		let _info = description.get_information(&qh, ());
		client.roundtrip().expect("roundtrip");
		let info = std::mem::take(&mut client.state.heard.info);
		targets.push(info.into_iter().filter(|line| line.starts_with("target_")).collect());
	}
	targets.try_into().expect("two descriptions")
}

#[test]
#[ignore = "requires GPU"]
fn a_new_display_luminance_is_announced_and_preferred() {
	let session = Session::start_for(true, Some(DISPLAY));
	let mut client = session.client();
	let manager = client.manager();
	let qh = client.qh();
	let surface = client.surface();
	let feedback = manager.get_surface_feedback(&surface, &qh, ());
	let wl_output: wl_output::WlOutput = client.globals.bind(&qh, 1..=4, ()).expect("wl_output");
	let output = manager.get_output(&wl_output, &qh, ());
	let factory: frog_color_management_factory_v1::FrogColorManagementFactoryV1 = client
		.globals
		.bind(&qh, 1..=1, ())
		.expect("frog_color_management_factory_v1");
	let frog_surface = client.surface();
	let _managed = factory.get_color_managed_surface(&frog_surface, &qh, ());
	client.roundtrip().expect("roundtrip");
	assert_eq!(client.state.heard.frog_preferred_count, 1);
	let ready_before = client.state.heard.ready.len();
	let _ = targets_now(&mut client, &feedback, &output);
	let first = client.state.heard.ready[ready_before];
	assert_eq!(
		client.state.heard.ready[ready_before + 1],
		first,
		"the feedback and the output give the same preferred description"
	);

	let input = &session.handles.input;
	let send = |luminance| {
		input
			.send(ferriscope::InputEvent::DisplayLuminance(luminance))
			.expect("send")
	};
	// The same display again: nothing to tell.
	send(Some(DISPLAY));
	std::thread::sleep(Duration::from_millis(200));
	client.roundtrip().expect("roundtrip");
	assert!(client.state.heard.preferred_changed.is_empty());
	assert_eq!(client.state.heard.output_changed, 0);

	let brighter = DisplayLuminance {
		min: 100,
		max: 1500,
		max_frame_average: 600,
	};
	send(Some(brighter));
	std::thread::sleep(Duration::from_millis(200));
	client.roundtrip().expect("roundtrip");
	assert_eq!(client.state.heard.preferred_changed.len(), 1);
	assert_eq!(client.state.heard.output_changed, 1);
	assert_eq!(client.state.heard.frog_preferred_count, 2);
	assert_eq!(
		client.state.heard.frog_preferred.map(|(_, max, min)| (max, min)),
		Some((1500, 100))
	);
	assert_eq!(client.state.heard.frog_max_frame_average, Some(600));
	let ready_before = client.state.heard.ready.len();
	for targets in targets_now(&mut client, &feedback, &output) {
		assert_eq!(
			targets,
			[
				"target_luminance 100 1500",
				"target_max_cll 1500",
				"target_max_fall 600"
			]
		);
	}
	// The announced identity is the new preferred description's.
	let announced = client.state.heard.preferred_changed[0];
	assert_eq!(u64::from(client.state.heard.ready[ready_before]), announced);
	assert_ne!(u64::from(first), announced);

	// Back to a generic display.
	send(None);
	std::thread::sleep(Duration::from_millis(200));
	client.roundtrip().expect("roundtrip");
	assert_eq!(client.state.heard.preferred_changed.len(), 2);
	for targets in targets_now(&mut client, &feedback, &output) {
		assert_eq!(targets, ["target_luminance 50 1000"]);
	}
}

#[test]
#[ignore = "requires GPU"]
fn an_sdr_session_ignores_the_display_luminance() {
	let session = Session::start_for(false, None);
	let mut client = session.client();
	let manager = client.manager();
	let qh = client.qh();
	let surface = client.surface();
	let _feedback = manager.get_surface_feedback(&surface, &qh, ());
	client.roundtrip().expect("roundtrip");
	session
		.handles
		.input
		.send(ferriscope::InputEvent::DisplayLuminance(Some(DISPLAY)))
		.expect("send");
	std::thread::sleep(Duration::from_millis(200));
	client.roundtrip().expect("roundtrip");
	assert!(client.state.heard.preferred_changed.is_empty());
}
