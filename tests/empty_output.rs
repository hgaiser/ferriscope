//! GPU integration test for an output with no window.
//!
//! ```text
//! cargo test -p ferriscope --test empty_output -- --ignored
//! ```

use std::time::Duration;

use ferriscope::{Compositor, CompositorConfig};

const TIMEOUT: Duration = Duration::from_secs(5);

#[test]
#[ignore = "requires a GPU render node"]
fn an_output_with_no_window_delivers_frames() {
	let config = CompositorConfig {
		width: 320,
		height: 240,
		xwayland: false,
		..CompositorConfig::default()
	};
	let (compositor, handles) = Compositor::launch(config).expect("launch compositor");
	let first = handles.frames.recv_timeout(TIMEOUT).expect("first frame");
	assert_eq!(first.info.sequence, 0);
	drop(first);
	let second = handles.frames.recv_timeout(TIMEOUT).expect("keepalive frame");
	assert_eq!(second.info.sequence, 1);
	drop(second);
	compositor.stop().expect("stop compositor");
}
