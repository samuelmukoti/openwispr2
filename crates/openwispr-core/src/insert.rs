//! Paste-and-restore text insertion (spec *Paste-and-restore insertion*,
//! Requirement 6, Edge Cases 7–10 and 25).
//!
//! The sequencing lives here, behind [`ClipboardPort`] and [`KeyboardPort`],
//! so it can be tested on Linux with fakes. The desktop crate only provides
//! thin adapters (Tauri clipboard, enigo keyboard).
//!
//! Paste sequence:
//! 1. Strip NUL and other C0 controls (except `\n`/`\t`), append the trailing
//!    space if enabled.
//! 2. Wait up to [`MODIFIER_WAIT_MS`] for the user to release
//!    Ctrl/Shift/Alt/Win; on timeout release them synthetically.
//! 3. Save the previous clipboard (text, image or unknown).
//! 4. Write the transcript and send the paste chord.
//! 5. Wait `restore_delay_ms`, then restore the previous clipboard only if it
//!    still holds the transcript. `clear()` is never called.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::InsertError;
use crate::traits::{InsertOutcome, Inserter};

/// Longest wait for the user's physical modifiers to be released.
pub const MODIFIER_WAIT_MS: u64 = 500;

/// Interval between modifier-state polls.
pub const MODIFIER_POLL_MS: u64 = 10;

/// Reason reported when input injection is blocked (UIPI / elevated target).
pub const BLOCKED_REASON: &str = "target window is elevated or blocked input";

/// An RGBA8 clipboard image. Core-owned; adapters convert to and from their
/// platform type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardImage {
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes, row-major RGBA.
    pub rgba: Vec<u8>,
}

/// System clipboard access.
pub trait ClipboardPort: Send + Sync {
    /// Fails for an empty clipboard and for non-text content.
    fn read_text(&self) -> Result<String, InsertError>;
    /// Fails when the clipboard doesn't hold an image.
    fn read_image(&self) -> Result<ClipboardImage, InsertError>;
    fn write_text(&self, text: &str) -> Result<(), InsertError>;
    fn write_image(&self, image: &ClipboardImage) -> Result<(), InsertError>;
    /// Part of the port for completeness. [`PasteInserter`] never calls it.
    fn clear(&self) -> Result<(), InsertError>;
}

/// Synthetic keyboard input.
pub trait KeyboardPort: Send + Sync {
    /// Sends the paste chord (Ctrl+V on Windows, via VK_V). Implementations
    /// must always release Ctrl, even on error. Returns
    /// [`InsertError::Blocked`] when injection is refused (UIPI).
    fn send_paste(&self) -> Result<(), InsertError>;
    /// Types `text` directly. Returns [`InsertError::Blocked`] when refused.
    fn type_text(&self, text: &str) -> Result<(), InsertError>;
    /// `true` while any of Ctrl/Shift/Alt/Win is physically held.
    fn modifiers_down(&self) -> bool;
    /// Sends key-up events for every modifier.
    fn release_all_modifiers(&self) -> Result<(), InsertError>;
}

/// Blocking sleep, injectable so tests don't wait on the wall clock.
pub trait Sleeper: Send + Sync {
    fn sleep(&self, duration: Duration);
}

/// [`Sleeper`] backed by [`std::thread::sleep`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ThreadSleeper;

impl Sleeper for ThreadSleeper {
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// How text reaches the target application (setting `insertion.method`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InsertionMethod {
    /// Clipboard + paste chord, then restore the previous clipboard.
    #[default]
    Paste,
    /// Synthetic typing. Slower, but never touches the clipboard.
    Type,
}

/// Insertion settings (`insertion` in the settings file).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InsertionOptions {
    pub method: InsertionMethod,
    pub restore_clipboard: bool,
    /// How long the target gets to read the clipboard before it is restored.
    pub restore_delay_ms: u64,
    pub append_trailing_space: bool,
}

impl Default for InsertionOptions {
    fn default() -> Self {
        Self {
            method: InsertionMethod::Paste,
            restore_clipboard: true,
            restore_delay_ms: 150,
            append_trailing_space: true,
        }
    }
}

/// Clipboard content saved before pasting.
enum Previous {
    Text(String),
    Image(ClipboardImage),
    /// Empty, or a format we can't read (files, rich formats).
    Unknown,
}

/// Removes NUL and other C0 control characters except `\n` and `\t`.
pub fn sanitize(text: &str) -> String {
    text.chars()
        .filter(|&c| !matches!(c, '\0'..='\u{1f}') || c == '\n' || c == '\t')
        .collect()
}

/// [`Inserter`] that pastes through the clipboard and restores it afterwards,
/// or types directly when [`InsertionMethod::Type`] is selected.
pub struct PasteInserter<C, K> {
    clipboard: C,
    keyboard: K,
    options: InsertionOptions,
    sleeper: Box<dyn Sleeper>,
}

impl<C: ClipboardPort, K: KeyboardPort> PasteInserter<C, K> {
    /// Creates an inserter that sleeps on the current thread.
    pub fn new(clipboard: C, keyboard: K, options: InsertionOptions) -> Self {
        Self::with_sleeper(clipboard, keyboard, options, ThreadSleeper)
    }

    /// Creates an inserter with a custom [`Sleeper`] (tests).
    pub fn with_sleeper(
        clipboard: C,
        keyboard: K,
        options: InsertionOptions,
        sleeper: impl Sleeper + 'static,
    ) -> Self {
        Self {
            clipboard,
            keyboard,
            options,
            sleeper: Box::new(sleeper),
        }
    }

    pub fn options(&self) -> &InsertionOptions {
        &self.options
    }

    /// Sanitized text plus the optional trailing space. Empty input stays
    /// empty so nothing is inserted.
    fn prepare(&self, text: &str) -> String {
        let mut text = sanitize(text);
        if self.options.append_trailing_space
            && !text.is_empty()
            && !text.ends_with(char::is_whitespace)
        {
            text.push(' ');
        }
        text
    }

    /// Waits for the user to release the hotkey's modifiers, otherwise Ctrl+V
    /// would arrive as e.g. Ctrl+Shift+V. Releases them on timeout.
    fn wait_for_modifiers(&self) {
        let mut waited = 0;
        while self.keyboard.modifiers_down() {
            if waited >= MODIFIER_WAIT_MS {
                tracing::warn!("modifiers still held after {MODIFIER_WAIT_MS} ms; releasing them");
                if let Err(err) = self.keyboard.release_all_modifiers() {
                    tracing::warn!(error = %err, "failed to release modifiers");
                }
                return;
            }
            self.sleeper.sleep(Duration::from_millis(MODIFIER_POLL_MS));
            waited += MODIFIER_POLL_MS;
        }
    }

    fn read_previous(&self) -> Previous {
        match self.clipboard.read_text() {
            Ok(text) => Previous::Text(text),
            Err(_) => self
                .clipboard
                .read_image()
                .map(Previous::Image)
                .unwrap_or(Previous::Unknown),
        }
    }

    fn paste(&self, text: &str) -> Result<InsertOutcome, InsertError> {
        let previous = self.read_previous();
        self.clipboard.write_text(text)?;
        match self.keyboard.send_paste() {
            Ok(()) => {}
            // The transcript stays on the clipboard for a manual Ctrl+V.
            Err(InsertError::Blocked) => return Ok(blocked()),
            Err(err) => return Err(err),
        }
        self.sleeper
            .sleep(Duration::from_millis(self.options.restore_delay_ms));
        if self.options.restore_clipboard {
            self.restore(previous, text);
        }
        Ok(InsertOutcome::Pasted)
    }

    /// Restores `previous` if the clipboard still holds `text`. The paste has
    /// already happened, so a failed restore is logged, not returned.
    fn restore(&self, previous: Previous, text: &str) {
        // If the user copied something during the delay, keep it.
        if self.clipboard.read_text().ok().as_deref() != Some(text) {
            return;
        }
        let result = match previous {
            Previous::Text(prev) => self.clipboard.write_text(&prev),
            Previous::Image(image) => self.clipboard.write_image(&image),
            // Can't tell "empty" from "unsupported format": leave the
            // transcript, never clear().
            Previous::Unknown => Ok(()),
        };
        if let Err(err) = result {
            tracing::warn!(error = %err, "failed to restore the previous clipboard");
        }
    }

    fn type_text(&self, text: &str) -> Result<InsertOutcome, InsertError> {
        match self.keyboard.type_text(text) {
            Ok(()) => Ok(InsertOutcome::Typed),
            // Typing never touches the clipboard, except to leave the text
            // there when injection is blocked so the user can paste it.
            Err(InsertError::Blocked) => {
                self.clipboard.write_text(text)?;
                Ok(blocked())
            }
            Err(err) => Err(err),
        }
    }
}

fn blocked() -> InsertOutcome {
    InsertOutcome::CopiedOnly {
        reason: BLOCKED_REASON.to_string(),
    }
}

impl<C: ClipboardPort, K: KeyboardPort> Inserter for PasteInserter<C, K> {
    fn insert(&self, text: &str) -> Result<InsertOutcome, InsertError> {
        let text = self.prepare(text);
        if text.is_empty() {
            return Ok(match self.options.method {
                InsertionMethod::Paste => InsertOutcome::Pasted,
                InsertionMethod::Type => InsertOutcome::Typed,
            });
        }
        self.wait_for_modifiers();
        match self.options.method {
            InsertionMethod::Paste => self.paste(&text),
            InsertionMethod::Type => self.type_text(&text),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Call {
        ReadText,
        ReadImage,
        WriteText(String),
        WriteImage(ClipboardImage),
        Clear,
        SendPaste,
        TypeText(String),
        ModifiersDown,
        ReleaseAllModifiers,
        Sleep(u64),
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Content {
        Empty,
        Text(String),
        Image(ClipboardImage),
        Files,
    }

    /// State shared by the fakes so they record one call order.
    struct World {
        calls: Vec<Call>,
        clipboard: Content,
        /// Number of `modifiers_down()` polls that still report `true`.
        modifier_polls: usize,
        keyboard_error: Option<InsertError>,
        /// Clipboard text the "user" copies during the first sleep that
        /// isn't a modifier poll.
        user_copy: Option<String>,
    }

    type Shared = Arc<Mutex<World>>;

    fn world(clipboard: Content) -> Shared {
        Arc::new(Mutex::new(World {
            calls: Vec::new(),
            clipboard,
            modifier_polls: 0,
            keyboard_error: None,
            user_copy: None,
        }))
    }

    struct FakeClipboard(Shared);

    impl ClipboardPort for FakeClipboard {
        fn read_text(&self) -> Result<String, InsertError> {
            let mut w = self.0.lock().unwrap();
            w.calls.push(Call::ReadText);
            match &w.clipboard {
                Content::Text(t) => Ok(t.clone()),
                _ => Err(InsertError::Clipboard("no text".into())),
            }
        }

        fn read_image(&self) -> Result<ClipboardImage, InsertError> {
            let mut w = self.0.lock().unwrap();
            w.calls.push(Call::ReadImage);
            match &w.clipboard {
                Content::Image(i) => Ok(i.clone()),
                _ => Err(InsertError::Clipboard("no image".into())),
            }
        }

        fn write_text(&self, text: &str) -> Result<(), InsertError> {
            let mut w = self.0.lock().unwrap();
            w.calls.push(Call::WriteText(text.into()));
            w.clipboard = Content::Text(text.into());
            Ok(())
        }

        fn write_image(&self, image: &ClipboardImage) -> Result<(), InsertError> {
            let mut w = self.0.lock().unwrap();
            w.calls.push(Call::WriteImage(image.clone()));
            w.clipboard = Content::Image(image.clone());
            Ok(())
        }

        fn clear(&self) -> Result<(), InsertError> {
            let mut w = self.0.lock().unwrap();
            w.calls.push(Call::Clear);
            w.clipboard = Content::Empty;
            Ok(())
        }
    }

    struct FakeKeyboard(Shared);

    impl FakeKeyboard {
        fn result(&self) -> Result<(), InsertError> {
            match self.0.lock().unwrap().keyboard_error.clone() {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }
    }

    impl KeyboardPort for FakeKeyboard {
        fn send_paste(&self) -> Result<(), InsertError> {
            self.0.lock().unwrap().calls.push(Call::SendPaste);
            self.result()
        }

        fn type_text(&self, text: &str) -> Result<(), InsertError> {
            self.0
                .lock()
                .unwrap()
                .calls
                .push(Call::TypeText(text.into()));
            self.result()
        }

        fn modifiers_down(&self) -> bool {
            let mut w = self.0.lock().unwrap();
            w.calls.push(Call::ModifiersDown);
            if w.modifier_polls > 0 {
                w.modifier_polls -= 1;
                true
            } else {
                false
            }
        }

        fn release_all_modifiers(&self) -> Result<(), InsertError> {
            let mut w = self.0.lock().unwrap();
            w.calls.push(Call::ReleaseAllModifiers);
            w.modifier_polls = 0;
            Ok(())
        }
    }

    struct FakeSleeper(Shared);

    impl Sleeper for FakeSleeper {
        fn sleep(&self, duration: Duration) {
            let ms = duration.as_millis() as u64;
            let mut w = self.0.lock().unwrap();
            w.calls.push(Call::Sleep(ms));
            if ms != MODIFIER_POLL_MS {
                if let Some(text) = w.user_copy.take() {
                    w.clipboard = Content::Text(text);
                }
            }
        }
    }

    fn inserter(
        w: &Shared,
        options: InsertionOptions,
    ) -> PasteInserter<FakeClipboard, FakeKeyboard> {
        PasteInserter::with_sleeper(
            FakeClipboard(w.clone()),
            FakeKeyboard(w.clone()),
            options,
            FakeSleeper(w.clone()),
        )
    }

    fn calls(w: &Shared) -> Vec<Call> {
        w.lock().unwrap().calls.clone()
    }

    fn clipboard(w: &Shared) -> Content {
        w.lock().unwrap().clipboard.clone()
    }

    fn image() -> ClipboardImage {
        ClipboardImage {
            width: 1,
            height: 2,
            rgba: vec![1, 2, 3, 4, 5, 6, 7, 8],
        }
    }

    #[test]
    fn paste_sequence_order_and_text_restore() {
        let w = world(Content::Text("old".into()));
        let outcome = inserter(&w, InsertionOptions::default())
            .insert("Hello world.")
            .unwrap();
        assert_eq!(outcome, InsertOutcome::Pasted);
        assert_eq!(
            calls(&w),
            vec![
                Call::ModifiersDown,
                Call::ReadText,
                Call::WriteText("Hello world. ".into()),
                Call::SendPaste,
                Call::Sleep(150),
                Call::ReadText,
                Call::WriteText("old".into()),
            ]
        );
        assert_eq!(clipboard(&w), Content::Text("old".into()));
    }

    #[test]
    fn image_clipboard_is_restored_as_image() {
        let w = world(Content::Image(image()));
        inserter(&w, InsertionOptions::default())
            .insert("hi")
            .unwrap();
        let c = calls(&w);
        assert_eq!(&c[1..3], &[Call::ReadText, Call::ReadImage]);
        assert_eq!(c.last(), Some(&Call::WriteImage(image())));
        assert_eq!(clipboard(&w), Content::Image(image()));
    }

    #[test]
    fn unknown_or_empty_clipboard_is_never_cleared() {
        for content in [Content::Empty, Content::Files] {
            let w = world(content);
            let outcome = inserter(&w, InsertionOptions::default())
                .insert("hi")
                .unwrap();
            assert_eq!(outcome, InsertOutcome::Pasted);
            let c = calls(&w);
            assert!(!c.contains(&Call::Clear));
            assert_eq!(
                c.iter()
                    .filter(|call| matches!(call, Call::WriteText(_)))
                    .count(),
                1
            );
            assert_eq!(clipboard(&w), Content::Text("hi ".into()));
        }
    }

    #[test]
    fn user_copy_during_delay_skips_restore() {
        let w = world(Content::Text("old".into()));
        w.lock().unwrap().user_copy = Some("user copied".into());
        inserter(&w, InsertionOptions::default())
            .insert("hi")
            .unwrap();
        let c = calls(&w);
        assert_eq!(c.last(), Some(&Call::ReadText));
        assert!(!c.contains(&Call::WriteText("old".into())));
        assert_eq!(clipboard(&w), Content::Text("user copied".into()));
    }

    #[test]
    fn restore_disabled_leaves_transcript() {
        let w = world(Content::Text("old".into()));
        let options = InsertionOptions {
            restore_clipboard: false,
            restore_delay_ms: 50,
            ..InsertionOptions::default()
        };
        inserter(&w, options).insert("hi").unwrap();
        assert_eq!(calls(&w).last(), Some(&Call::Sleep(50)));
        assert_eq!(clipboard(&w), Content::Text("hi ".into()));
    }

    #[test]
    fn blocked_paste_is_copied_only() {
        let w = world(Content::Text("old".into()));
        w.lock().unwrap().keyboard_error = Some(InsertError::Blocked);
        let outcome = inserter(&w, InsertionOptions::default())
            .insert("hi")
            .unwrap();
        assert_eq!(
            outcome,
            InsertOutcome::CopiedOnly {
                reason: "target window is elevated or blocked input".into()
            }
        );
        assert_eq!(calls(&w).last(), Some(&Call::SendPaste));
        assert_eq!(clipboard(&w), Content::Text("hi ".into()));
    }

    #[test]
    fn other_keyboard_errors_propagate() {
        let w = world(Content::Empty);
        w.lock().unwrap().keyboard_error = Some(InsertError::Keyboard("boom".into()));
        let err = inserter(&w, InsertionOptions::default())
            .insert("hi")
            .unwrap_err();
        assert_eq!(err, InsertError::Keyboard("boom".into()));
    }

    #[test]
    fn type_method_never_touches_clipboard() {
        let w = world(Content::Text("old".into()));
        let options = InsertionOptions {
            method: InsertionMethod::Type,
            ..InsertionOptions::default()
        };
        let outcome = inserter(&w, options).insert("hi").unwrap();
        assert_eq!(outcome, InsertOutcome::Typed);
        assert_eq!(
            calls(&w),
            vec![Call::ModifiersDown, Call::TypeText("hi ".into())]
        );
        assert_eq!(clipboard(&w), Content::Text("old".into()));
    }

    #[test]
    fn blocked_typing_leaves_text_on_clipboard() {
        let w = world(Content::Text("old".into()));
        w.lock().unwrap().keyboard_error = Some(InsertError::Blocked);
        let options = InsertionOptions {
            method: InsertionMethod::Type,
            ..InsertionOptions::default()
        };
        let outcome = inserter(&w, options).insert("hi").unwrap();
        assert!(matches!(outcome, InsertOutcome::CopiedOnly { .. }));
        assert_eq!(clipboard(&w), Content::Text("hi ".into()));
    }

    #[test]
    fn control_characters_are_stripped() {
        assert_eq!(sanitize("a\0b\u{7}c\r\nd\te\u{1f}"), "abc\nd\te");
        let w = world(Content::Empty);
        let options = InsertionOptions {
            append_trailing_space: false,
            ..InsertionOptions::default()
        };
        inserter(&w, options).insert("he\0llo\u{1b}").unwrap();
        assert!(calls(&w).contains(&Call::WriteText("hello".into())));
    }

    #[test]
    fn trailing_space_not_doubled_and_empty_text_is_noop() {
        let w = world(Content::Empty);
        inserter(&w, InsertionOptions::default())
            .insert("line\n")
            .unwrap();
        assert!(calls(&w).contains(&Call::WriteText("line\n".into())));

        let w = world(Content::Text("old".into()));
        let outcome = inserter(&w, InsertionOptions::default())
            .insert("\0\u{1}")
            .unwrap();
        assert_eq!(outcome, InsertOutcome::Pasted);
        assert!(calls(&w).is_empty());
    }

    #[test]
    fn waits_for_modifiers_to_be_released() {
        let w = world(Content::Empty);
        w.lock().unwrap().modifier_polls = 3;
        inserter(&w, InsertionOptions::default())
            .insert("hi")
            .unwrap();
        let c = calls(&w);
        let expected_prefix = [
            Call::ModifiersDown,
            Call::Sleep(10),
            Call::ModifiersDown,
            Call::Sleep(10),
            Call::ModifiersDown,
            Call::Sleep(10),
            Call::ModifiersDown,
            Call::ReadText,
        ];
        assert_eq!(&c[..expected_prefix.len()], &expected_prefix);
        assert!(!c.contains(&Call::ReleaseAllModifiers));
    }

    #[test]
    fn modifier_timeout_releases_all_modifiers() {
        let w = world(Content::Empty);
        w.lock().unwrap().modifier_polls = usize::MAX;
        inserter(&w, InsertionOptions::default())
            .insert("hi")
            .unwrap();
        let c = calls(&w);
        let release = c
            .iter()
            .position(|call| *call == Call::ReleaseAllModifiers)
            .expect("modifiers released");
        let polls_slept: u64 = c[..release]
            .iter()
            .map(|call| match call {
                Call::Sleep(ms) => *ms,
                _ => 0,
            })
            .sum();
        assert_eq!(polls_slept, MODIFIER_WAIT_MS);
        assert_eq!(c[release + 1], Call::ReadText);
        assert!(c.contains(&Call::SendPaste));
    }

    #[test]
    fn options_serde_matches_settings_schema() {
        let options: InsertionOptions = serde_json::from_str(
            r#"{"method":"type","restoreClipboard":false,"restoreDelayMs":300,"appendTrailingSpace":false}"#,
        )
        .unwrap();
        assert_eq!(options.method, InsertionMethod::Type);
        assert!(!options.restore_clipboard);
        assert_eq!(options.restore_delay_ms, 300);
        assert!(!options.append_trailing_space);
        let defaults: InsertionOptions = serde_json::from_str("{}").unwrap();
        assert_eq!(defaults, InsertionOptions::default());
    }
}
