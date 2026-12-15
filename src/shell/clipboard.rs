//! The clipboard: what the embedder puts on it, what the session's apps copy, and the bridge
//! between the Wayland and the X11 clipboards.
//!
//! The clipboard has one owner at a time:
//!
//! - The embedder ([`ClipboardSender`](crate::ClipboardSender)): the compositor offers its data
//!   to Wayland clients and, through the X11 window manager, to X clients.
//! - A Wayland client: the compositor reads text or a PNG from it for the embedder, and offers
//!   its types to X clients, reading from the Wayland client when one pastes.
//! - An X client: the same, the other way around.
//!
//! Only the clipboard selection is handled; the primary selection stays as it was.

use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};

use smithay::wayland::selection::SelectionTarget;
use smithay::wayland::selection::data_device::{request_data_device_client_selection, set_data_device_selection};

use super::FerriscopeState;
use crate::compositor::ClipboardData;

/// The most the compositor reads from an app's copy for the embedder.
const MAX_COPY_BYTES: usize = 16 * 1024 * 1024;

/// The MIME type of UTF-8 text that this side uses.
pub(crate) const TEXT: &str = "text/plain;charset=utf-8";

/// The MIME type of a PNG image.
pub(crate) const PNG: &str = "image/png";

/// Who the compositor's own clipboard offer stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardOwner {
	/// The embedder's data.
	Host,
	/// An X client's: a Wayland client that pastes reads from the X11 window manager.
	X11,
}

/// The MIME types under which data of `mime_type` is offered: text goes by the names Wayland and
/// X11 clients look for.
fn offered_types(mime_type: &str) -> Vec<String> {
	match mime_type {
		TEXT => [TEXT, "text/plain", "UTF8_STRING", "STRING", "TEXT"]
			.map(String::from)
			.to_vec(),
		other => vec![other.to_string()],
	}
}

/// Which of an app's offered types the embedder gets: text first, then a PNG. `None` when it
/// offers neither.
fn wanted_type(offered: &[String]) -> Option<(String, &'static str)> {
	for (names, kind) in [
		(&[TEXT, "UTF8_STRING", "text/plain", "STRING"][..], TEXT),
		(&[PNG][..], PNG),
	] {
		if let Some(name) = names.iter().find(|name| offered.iter().any(|o| o == *name)) {
			return Some((name.to_string(), kind));
		}
	}
	None
}

/// A pipe: (read end, write end).
fn pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
	let mut fds = [0; 2];
	// SAFETY: `fds` has room for the two descriptors pipe2 writes.
	if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
		return Err(std::io::Error::last_os_error());
	}
	// SAFETY: pipe2 succeeded, so both are open descriptors that nothing else owns.
	Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

impl FerriscopeState {
	/// Puts the embedder's data on the clipboard, for Wayland and X clients.
	pub(crate) fn set_host_clipboard(&mut self, data: ClipboardData) {
		let types = offered_types(&data.mime_type);
		tracing::debug!(mime_type = %data.mime_type, bytes = data.data.len(), "host clipboard");
		self.host_clipboard = Some(data);
		set_data_device_selection(&self.display_handle, &self.seat, types.clone(), ClipboardOwner::Host);
		if let Some(xwm) = self.xwm.as_mut()
			&& let Err(e) = xwm.new_selection(SelectionTarget::Clipboard, Some(types))
		{
			tracing::warn!("x11 clipboard offer: {e:?}");
		}
	}

	/// Writes the embedder's data to a client that pastes it.
	pub(crate) fn send_host_clipboard(&self, fd: OwnedFd) {
		let Some(data) = self.host_clipboard.as_ref().map(|data| data.data.clone()) else {
			return;
		};
		// A slow reader must not stall the compositor.
		std::thread::spawn(move || {
			let _ = std::fs::File::from(fd).write_all(&data);
		});
	}

	/// A Wayland client copied: offer its types to X clients, and read it for the embedder.
	pub(crate) fn wayland_copied(&mut self, offered: Vec<String>) {
		self.host_clipboard = None;
		if let Some(xwm) = self.xwm.as_mut()
			&& let Err(e) = xwm.new_selection(SelectionTarget::Clipboard, Some(offered.clone()))
		{
			tracing::warn!("x11 clipboard offer: {e:?}");
		}
		let Some((name, kind)) = wanted_type(&offered) else {
			return;
		};
		let Ok((read, write)) = pipe() else {
			return;
		};
		match request_data_device_client_selection(&self.seat, name, write) {
			Ok(()) => self.read_copy(read, kind),
			Err(e) => tracing::debug!("read wayland clipboard: {e:?}"),
		}
	}

	/// An X client copied: offer its types to Wayland clients, and read it for the embedder.
	pub(crate) fn x11_copied(&mut self, offered: Vec<String>) {
		self.host_clipboard = None;
		set_data_device_selection(&self.display_handle, &self.seat, offered.clone(), ClipboardOwner::X11);
		let Some((name, kind)) = wanted_type(&offered) else {
			return;
		};
		let Ok((read, write)) = pipe() else {
			return;
		};
		if let Some(xwm) = self.xwm.as_mut() {
			match xwm.send_selection(SelectionTarget::Clipboard, name, write) {
				Ok(()) => self.read_copy(read, kind),
				Err(e) => tracing::debug!("read x11 clipboard: {e:?}"),
			}
		}
	}

	/// Reads a copy on its own thread and gives it to the embedder as `mime_type`.
	fn read_copy(&self, read: OwnedFd, mime_type: &'static str) {
		let Some(copies) = self.copies.clone() else {
			return;
		};
		std::thread::spawn(move || {
			let mut data = Vec::new();
			let file = std::fs::File::from(read);
			if file.take(MAX_COPY_BYTES as u64 + 1).read_to_end(&mut data).is_err() || data.len() > MAX_COPY_BYTES {
				return;
			}
			if mime_type == TEXT && std::str::from_utf8(&data).is_err() {
				return;
			}
			let _ = copies.send(ClipboardData {
				mime_type: mime_type.to_string(),
				data,
			});
		});
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn text_is_wanted_before_an_image() {
		let offered = vec![PNG.to_string(), "UTF8_STRING".to_string()];
		assert_eq!(wanted_type(&offered), Some(("UTF8_STRING".to_string(), TEXT)));
		assert_eq!(wanted_type(&[PNG.to_string()]), Some((PNG.to_string(), PNG)));
		assert_eq!(wanted_type(&["text/html".to_string()]), None);
	}

	#[test]
	fn text_is_offered_under_every_name() {
		let types = offered_types(TEXT);
		assert!(types.iter().any(|t| t == "UTF8_STRING"));
		assert!(types.iter().any(|t| t == "text/plain"));
		assert_eq!(offered_types(PNG), vec![PNG.to_string()]);
	}

	#[test]
	fn a_pipe_carries_bytes() {
		let (read, write) = pipe().unwrap();
		std::fs::File::from(write).write_all(b"abc").unwrap();
		let mut out = String::new();
		std::fs::File::from(read).read_to_string(&mut out).unwrap();
		assert_eq!(out, "abc");
	}
}
