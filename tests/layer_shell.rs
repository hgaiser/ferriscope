//! GPU integration tests for `zwlr_layer_shell_v1`.
//!
//! A layer surface is gamescope's external overlay: it is drawn over the game
//! but never takes part in the focus election. A notification (no keyboard
//! interactivity) must therefore leave the keyboard and the pointer on the
//! game; a quick menu (exclusive keyboard interactivity) takes both while it is
//! mapped and gives them back when it goes.
//!
//! Each test is `#[ignore]`d: it needs a render node. Run one alone:
//!
//! ```text
//! timeout 120 cargo test -p ferriscope --test layer_shell -- --ignored --exact a_notification_layer_is_drawn_without_taking_focus --nocapture
//! ```

use std::{
	path::{Path, PathBuf},
	thread,
	time::{Duration, Instant},
};

use support::{ClientOptions, CommandKind, LAYER_COLOR, LAYER_SIZE, Target};

mod support;

/// Output width; matches the harness.
const WIDTH: usize = 320;
/// Output height.
const HEIGHT: usize = 240;
/// Stop writing after this many frames; bounds disk use on tmpfs.
const RECORD_LIMIT: u64 = 1500;
/// Budget for a client event or a recorded frame.
const TIMEOUT: Duration = Duration::from_secs(15);
/// Settle time before asserting that something did *not* happen.
const SETTLE: Duration = Duration::from_millis(700);
/// Poll slice while waiting on frames.
const POLL_SLICE: Duration = Duration::from_millis(50);

/// The layer colour as the recorder writes it (RGB).
const LAYER_RGB: [u8; 3] = [(LAYER_COLOR >> 16) as u8, (LAYER_COLOR >> 8) as u8, LAYER_COLOR as u8];

/// A point inside the layer surface, which is anchored to the top-right corner.
const IN_LAYER: (f64, f64) = (WIDTH as f64 - LAYER_SIZE.0 as f64 / 2.0, LAYER_SIZE.1 as f64 / 2.0);

/// A decoded PPM frame: dimensions and 8-bit RGB body.
struct Ppm {
	width: usize,
	rgb: Vec<u8>,
}

impl Ppm {
	fn pixel(&self, x: usize, y: usize) -> Option<[u8; 3]> {
		let offset = (y * self.width + x) * 3;
		self.rgb.get(offset..offset + 3)?.try_into().ok()
	}
}

/// Parse the `P6` frames the `FileRecorder` writes (`P6\n<w> <h>\n255\n<body>`).
fn parse_ppm(bytes: &[u8]) -> Option<Ppm> {
	let body = bytes.strip_prefix(b"P6\n")?;
	let dims_end = body.iter().position(|&b| b == b'\n')?;
	let mut dims = std::str::from_utf8(&body[..dims_end]).ok()?.split_whitespace();
	let width: usize = dims.next()?.parse().ok()?;
	let height: usize = dims.next()?.parse().ok()?;
	let rest = &body[dims_end + 1..];
	let maxval_end = rest.iter().position(|&b| b == b'\n')?;
	let rgb = &rest[maxval_end + 1..];
	(width == WIDTH && height == HEIGHT && rgb.len() >= width * height * 3).then(|| Ppm {
		width,
		rgb: rgb.to_vec(),
	})
}

/// The newest recorded frame, or `None`.
fn latest_frame(dir: &Path) -> Option<Ppm> {
	let latest = std::fs::read_dir(dir)
		.ok()?
		.flatten()
		.filter_map(|entry| {
			let name = entry.file_name();
			let digits = name.to_str()?.strip_prefix("frame_")?.strip_suffix(".ppm")?.to_owned();
			digits.parse::<u64>().ok()
		})
		.max()?;
	parse_ppm(&std::fs::read(dir.join(format!("frame_{latest:06}.ppm"))).ok()?)
}

/// Wait, bounded, for the newest frame to show (or not show) the layer colour
/// inside the layer surface's rectangle.
fn wait_for_layer_drawn(dir: &Path, drawn: bool) -> bool {
	let deadline = Instant::now() + TIMEOUT;
	loop {
		if let Some(frame) = latest_frame(dir)
			&& (frame.pixel(IN_LAYER.0 as usize, IN_LAYER.1 as usize) == Some(LAYER_RGB)) == drawn
		{
			return true;
		}
		if Instant::now() >= deadline {
			return false;
		}
		thread::sleep(POLL_SLICE);
	}
}

/// A unique frame-recording directory under the temp dir.
fn unique_record_dir() -> PathBuf {
	let nanos = std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.map(|d| d.as_nanos())
		.unwrap_or(0);
	std::env::temp_dir().join(format!("ferriscope-layer-shell-{}-{nanos}", std::process::id()))
}

/// A layer surface without keyboard interactivity, such as a notification, is
/// drawn over the game at the size and corner it asked for, while the keyboard
/// and the pointer stay on the game, even with the pointer over it.
#[test]
#[ignore = "requires GPU"]
fn a_notification_layer_is_drawn_without_taking_focus() {
	let record_dir = unique_record_dir();
	let mut started =
		support::start_with_record(ClientOptions::default(), Some(record_dir.clone()), Some(RECORD_LIMIT));
	let game = started.client.surface_id(Target::Parent).expect("game surface id");
	assert!(
		support::wait_log(&started.client, TIMEOUT, |log| log.keyboard_enter.contains(&game)),
		"the game never received keyboard focus"
	);

	assert!(
		started.client.command(CommandKind::CreateLayer { exclusive: false }),
		"the create-layer command was not serviced"
	);
	let layer = started.client.surface_id(Target::Layer).expect("layer surface id");
	assert_eq!(
		started.client.snapshot().layer_configures.first(),
		Some(&(LAYER_SIZE.0 as u32, LAYER_SIZE.1 as u32)),
		"the layer surface was not configured at the size it asked for"
	);
	assert!(
		wait_for_layer_drawn(&record_dir, true),
		"the layer surface was not drawn in its top-right corner ({})",
		record_dir.display()
	);

	// The pointer over the layer surface still reaches the game.
	support::send_line(
		&mut started.control,
		&format!("motion-abs {} {}\n", IN_LAYER.0, IN_LAYER.1),
	);
	assert!(
		support::wait_log(&started.client, TIMEOUT, |log| log
			.pointer_motion
			.last()
			.is_some_and(|&(x, y)| (x - IN_LAYER.0).abs() <= 1.0 && (y - IN_LAYER.1).abs() <= 1.0)),
		"the pointer over the layer surface did not reach the game: {:?}",
		started.client.snapshot().pointer_motion
	);
	thread::sleep(SETTLE);
	let log = started.client.snapshot();
	assert!(
		!log.pointer_enter.contains(&layer),
		"the layer surface took the pointer: {:?}",
		log.pointer_enter
	);
	assert!(
		!log.keyboard_enter.contains(&layer) && !log.keyboard_leave.contains(&game),
		"the layer surface took the keyboard: enter={:?} leave={:?}",
		log.keyboard_enter,
		log.keyboard_leave
	);

	assert!(
		started.client.command(CommandKind::DestroyLayer),
		"the destroy-layer command was not serviced"
	);
	assert!(
		wait_for_layer_drawn(&record_dir, false),
		"the layer surface was still drawn after it was destroyed"
	);

	started.client.shutdown();
	assert!(started.guard.stop(), "compositor stopped cleanly");
	let _ = std::fs::remove_dir_all(&record_dir);
}

/// A layer surface that asks for exclusive keyboard interactivity, such as a
/// launcher's quick menu, takes the keyboard and the pointer while it is mapped
/// and gives both back to the game when it goes.
#[test]
#[ignore = "requires GPU"]
fn an_exclusive_layer_takes_the_keyboard_and_gives_it_back() {
	let mut started = support::start(ClientOptions::default());
	let game = started.client.surface_id(Target::Parent).expect("game surface id");
	assert!(
		support::wait_log(&started.client, TIMEOUT, |log| log.keyboard_enter.contains(&game)),
		"the game never received keyboard focus"
	);

	assert!(
		started.client.command(CommandKind::CreateLayer { exclusive: true }),
		"the create-layer command was not serviced"
	);
	let layer = started.client.surface_id(Target::Layer).expect("layer surface id");
	assert!(
		support::wait_log(&started.client, TIMEOUT, |log| log.keyboard_enter.contains(&layer)
			&& log.keyboard_leave.contains(&game)),
		"the exclusive layer surface did not take the keyboard: enter={:?} leave={:?}",
		started.client.snapshot().keyboard_enter,
		started.client.snapshot().keyboard_leave
	);
	support::send_line(
		&mut started.control,
		&format!("motion-abs {} {}\n", IN_LAYER.0, IN_LAYER.1),
	);
	assert!(
		support::wait_log(&started.client, TIMEOUT, |log| log.pointer_enter.last() == Some(&layer)),
		"the pointer over the exclusive layer surface did not reach it: {:?}",
		started.client.snapshot().pointer_enter
	);

	assert!(
		started.client.command(CommandKind::DestroyLayer),
		"the destroy-layer command was not serviced"
	);
	assert!(
		support::wait_log(&started.client, TIMEOUT, |log| log
			.keyboard_enter
			.iter()
			.filter(|&&id| id == game)
			.count()
			>= 2),
		"the keyboard did not go back to the game: {:?}",
		started.client.snapshot().keyboard_enter
	);

	started.client.shutdown();
	assert!(started.guard.stop(), "compositor stopped cleanly");
}
