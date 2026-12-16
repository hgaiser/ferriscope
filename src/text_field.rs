//! The apps' text fields (`zwp_text_input_v3`), for an embedder that shows its own keyboard.
//!
//! Native Wayland apps (GTK, Qt, Firefox, SDL3, Chromium with Wayland IME) enable a text input
//! when one of their text fields takes the keyboard focus and disable it when the field lets it
//! go. While the embedder asks for reports ([`InputEvent::TextFieldReports`]) the compositor acts
//! as the seat's input method, so those requests count without an input method client, and
//! each change goes to [`TextFieldReceiver`]:
//!
//! - an enable gives [`TextFieldChange::Raised`] with the field's content type, as the app sent
//!   it in the same commit;
//! - a disable, the text input's destruction or a move of the keyboard focus to another surface
//!   gives [`TextFieldChange::Lowered`].
//!
//! Only the content type of the enabling commit is known: later content type changes and the
//! surrounding text go to an input method client, and there is none. X11 apps (through
//! Xwayland) do not use the protocol and give no reports. Typed text still goes in as
//! [`InputEvent::Text`].
//!
//! [`InputEvent::TextFieldReports`]: crate::InputEvent::TextFieldReports
//! [`InputEvent::Text`]: crate::InputEvent::Text

use std::sync::mpsc;

use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::{
	ContentHint, ContentPurpose,
};

/// What a text field takes, from its `content_type` purpose.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextPurpose {
	/// Any text.
	#[default]
	Normal,
	/// Letters only.
	Alpha,
	/// Digits only.
	Digits,
	/// A number, with its sign and decimal point.
	Number,
	/// A phone number.
	Phone,
	/// A URL.
	Url,
	/// An email address.
	Email,
	/// A name.
	Name,
	/// A password.
	Password,
	/// A PIN, digits that stay hidden.
	Pin,
	/// A date.
	Date,
	/// A time.
	Time,
	/// A date and a time.
	Datetime,
	/// A terminal.
	Terminal,
}

/// The focused text field, as its app describes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextField {
	/// What it takes.
	pub purpose: TextPurpose,
	/// It takes more than one line.
	pub multiline: bool,
	/// Its text is hidden or sensitive (the `hidden_text` or `sensitive_data` hint).
	pub sensitive: bool,
	/// The app wants lower case (the `lowercase` hint).
	pub lowercase: bool,
}

impl TextField {
	/// The field from the content type of the enabling commit; `None` (the app sent none) is
	/// the protocol's default: normal text, no hints.
	pub(crate) fn from_content_type(content_type: Option<(ContentHint, ContentPurpose)>) -> Self {
		let Some((hint, purpose)) = content_type else {
			return Self::default();
		};
		let purpose = match purpose {
			ContentPurpose::Alpha => TextPurpose::Alpha,
			ContentPurpose::Digits => TextPurpose::Digits,
			ContentPurpose::Number => TextPurpose::Number,
			ContentPurpose::Phone => TextPurpose::Phone,
			ContentPurpose::Url => TextPurpose::Url,
			ContentPurpose::Email => TextPurpose::Email,
			ContentPurpose::Name => TextPurpose::Name,
			ContentPurpose::Password => TextPurpose::Password,
			ContentPurpose::Pin => TextPurpose::Pin,
			ContentPurpose::Date => TextPurpose::Date,
			ContentPurpose::Time => TextPurpose::Time,
			ContentPurpose::Datetime => TextPurpose::Datetime,
			ContentPurpose::Terminal => TextPurpose::Terminal,
			_ => TextPurpose::Normal,
		};
		Self {
			purpose,
			multiline: hint.contains(ContentHint::Multiline),
			sensitive: hint.intersects(ContentHint::HiddenText | ContentHint::SensitiveData),
			lowercase: hint.contains(ContentHint::Lowercase),
		}
	}
}

/// A change of the focused text field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextFieldChange {
	/// A text field took the keyboard focus: show a keyboard for it.
	Raised(TextField),
	/// No text field has the keyboard focus any more: hide the keyboard.
	Lowered,
}

/// The changes of the focused text field, while the embedder asks for them
/// ([`InputEvent::TextFieldReports`]).
///
/// [`InputEvent::TextFieldReports`]: crate::InputEvent::TextFieldReports
pub struct TextFieldReceiver(pub(crate) mpsc::Receiver<TextFieldChange>);

impl TextFieldReceiver {
	/// Wait for the next change. `None` once the compositor has shut down.
	pub fn recv(&self) -> Option<TextFieldChange> {
		self.0.recv().ok()
	}

	/// The next change, if there is one.
	pub fn try_recv(&self) -> Option<TextFieldChange> {
		self.0.try_recv().ok()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn no_content_type_is_plain_text() {
		assert_eq!(TextField::from_content_type(None), TextField::default());
	}

	#[test]
	fn a_password_is_sensitive_through_its_hint() {
		let field = TextField::from_content_type(Some((
			ContentHint::HiddenText | ContentHint::SensitiveData,
			ContentPurpose::Password,
		)));
		assert_eq!(field.purpose, TextPurpose::Password);
		assert!(field.sensitive);
	}

	#[test]
	fn hints_map_to_the_flags() {
		let prose = TextField::from_content_type(Some((
			ContentHint::Completion
				| ContentHint::Spellcheck
				| ContentHint::AutoCapitalization
				| ContentHint::Multiline,
			ContentPurpose::Normal,
		)));
		assert_eq!(
			prose,
			TextField {
				purpose: TextPurpose::Normal,
				multiline: true,
				sensitive: false,
				lowercase: false,
			}
		);
		let bare = TextField::from_content_type(Some((ContentHint::None, ContentPurpose::Url)));
		assert!(!bare.multiline && !bare.sensitive && !bare.lowercase);
		let lower = TextField::from_content_type(Some((ContentHint::Lowercase, ContentPurpose::Email)));
		assert!(lower.lowercase);
	}
}
